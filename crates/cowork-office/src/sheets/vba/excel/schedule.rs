//! Application.OnTime and Application.OnKey: macros that start later, or with a key.
//!
//! Both work only while a person has macros turned on for the workbook, and end with that.

use super::super::convert::to_date;
use super::super::dates;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::Excel;

/// More than these are refused.
const MAX_TIMERS: usize = 100;
const MAX_KEYS: usize = 300;
/// Times that differ by less than this are the same, half a second as a part of a day.
const SAME_TIME: f64 = 0.5 / 86_400.0;

/// A macro that starts at a time of its own.
#[derive(Debug, Clone, PartialEq)]
struct Timer {
    at: f64,
    /// It is left out when it could not start until then.
    latest: Option<f64>,
    name: String,
}

#[derive(Debug, Default)]
pub struct Schedule {
    timers: Vec<Timer>,
    /// Keys in the way that `Key` reads them, and the macros for them. No macro takes the key
    /// away without doing anything.
    keys: Vec<(Key, String)>,
}

/// A key with the keys that are held, such as `^+a` or `{F5}` in a macro.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    /// Control, or Command on a Mac.
    pub control: bool,
    pub shift: bool,
    pub alt: bool,
    /// One character in lower case, or the name of a key in upper case, such as F5 or ENTER.
    pub name: String,
}

impl Key {
    /// Reads a key as Application.OnKey writes it.
    pub fn parse(text: &str) -> Option<Self> {
        let mut key = Self {
            control: false,
            shift: false,
            alt: false,
            name: String::new(),
        };
        let mut rest = text;
        loop {
            let mut left = rest.chars();
            let first = left.next()?;
            // The last character is the key itself.
            if left.as_str().is_empty() {
                key.name = match first {
                    '~' => "ENTER".into(),
                    letter => letter.to_lowercase().collect(),
                };
                return Some(key);
            }
            match first {
                '^' | '*' => key.control = true,
                '+' => key.shift = true,
                '%' => key.alt = true,
                '{' => {
                    let name = left.as_str().strip_suffix('}')?;
                    key.name = if name.chars().count() == 1 {
                        name.to_lowercase()
                    } else {
                        match &*name.to_uppercase() {
                            "RETURN" => "ENTER",
                            "BS" | "BKSP" => "BACKSPACE",
                            "DEL" => "DELETE",
                            "ESCAPE" => "ESC",
                            "INS" => "INSERT",
                            known => known,
                        }
                        .to_owned()
                    };
                    return Some(key);
                }
                _ => return None,
            }
            rest = left.as_str();
        }
    }
}

impl Excel<'_> {
    /// The keys that macros took over.
    pub fn keys(&self) -> Vec<Key> {
        self.schedule.keys.iter().map(|k| k.0.clone()).collect()
    }

    /// Seconds until the next macro should start.
    pub fn next_timer(&self) -> Option<f64> {
        let times = self.schedule.timers.iter().map(|t| t.at);
        let first = times.min_by(f64::total_cmp)?;
        Some(((first - dates::now()) * 86_400.0).max(0.0))
    }
}

impl Machine<'_> {
    fn can_schedule(&mut self, what: &str) -> Res<()> {
        if self.excel.events.is_some() {
            return Ok(());
        }
        self.refuse(&format!(
            "{what} before macros are turned on for the workbook"
        ))
    }

    pub(super) fn on_time(&mut self, args: &Args) -> Res {
        self.can_schedule("start later (Application.OnTime)")?;
        let [at, name, latest, is_on] =
            args.bind(["earliesttime", "procedure", "latesttime", "schedule"])?;
        let now = dates::now();
        let time = |value: Value| -> Res<f64> {
            let time = to_date(&value)?;
            // A time without a day is the next one.
            Ok(match time {
                time if time >= 1.0 => time,
                time if now.floor() + time < now - SAME_TIME => now.floor() + 1.0 + time,
                time => now.floor() + time,
            })
        };
        let at = time(self.plain(at)?)?;
        let latest = match latest {
            Value::Missing => None,
            latest => Some(time(self.plain(latest)?)?),
        };
        let name = self.text(&name)?;
        let timers = &self.excel.schedule.timers;
        let known = timers
            .iter()
            .position(|t| (t.at - at).abs() < SAME_TIME && t.name.eq_ignore_ascii_case(&name));
        let is_full = timers.len() >= MAX_TIMERS;
        if !self.truth(&is_on, true)? {
            let known = known
                .ok_or_else(|| Fault::excel(format!("\"{name}\" is not planned for this time.")))?;
            self.excel.schedule.timers.remove(known);
            return Ok(Value::Empty);
        }
        if is_full {
            return Err(Fault::excel("Too many macros are planned for later."));
        }
        self.excel.schedule.timers.push(Timer { at, latest, name });
        Ok(Value::Empty)
    }

    pub(super) fn on_key(&mut self, args: &Args) -> Res {
        self.can_schedule("take over keys (Application.OnKey)")?;
        let [key, name] = args.bind(["key", "procedure"])?;
        let key = self.text(&key)?;
        let key = Key::parse(&key)
            .ok_or_else(|| Fault::excel(format!("\"{key}\" is not a key for OnKey.")))?;
        let keys = &mut self.excel.schedule.keys;
        keys.retain(|k| k.0 != key);
        if keys.len() >= MAX_KEYS {
            return Err(Fault::excel("Too many keys were taken over."));
        }
        // Without a macro the key does again what it does in the app.
        if !name.is_missing() {
            let name = self.text(&name)?;
            self.excel.schedule.keys.push((key, name));
        }
        Ok(Value::Empty)
    }

    /// Runs the macros whose time has come.
    pub fn run_timers(&mut self) -> Res<()> {
        let now = dates::now() + SAME_TIME;
        let mut due = Vec::new();
        self.excel.schedule.timers.retain(|timer| {
            let is_due = timer.at <= now;
            if is_due {
                due.push(timer.clone());
            }
            !is_due
        });
        due.sort_by(|a, b| a.at.total_cmp(&b.at));
        for timer in due {
            if timer.latest.is_none_or(|latest| now <= latest + SAME_TIME) {
                self.run_named(&timer.name, Vec::new())?;
            }
        }
        Ok(())
    }

    /// Runs the macro of a key.
    pub fn run_key(&mut self, key: &Key) -> Res<()> {
        let mut keys = self.excel.schedule.keys.iter();
        let name = keys.find(|k| k.0 == *key).map(|k| k.1.clone());
        if let Some(name) = name.filter(|n| !n.is_empty()) {
            self.run_named(&name, Vec::new())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_read_as_macros_write_them() {
        let shown = |text: &str| {
            Key::parse(text).map(|k| {
                let held = [(k.control, "c"), (k.shift, "s"), (k.alt, "a")];
                let held: String = held.iter().filter(|h| h.0).map(|h| h.1).collect();
                format!("{held}:{}", k.name)
            })
        };
        let cases = [
            ("^+a", Some("cs:a")),
            ("^A", Some("c:a")),
            ("{F5}", Some(":F5")),
            ("+{del}", Some("s:DELETE")),
            ("%{F11}", Some("a:F11")),
            ("~", Some(":ENTER")),
            ("{ENTER}", Some(":ENTER")),
            ("{+}", Some(":+")),
            ("^", Some(":^")),
            ("ab", None),
            ("{F5", None),
            ("", None),
        ];
        for (text, expected) in cases {
            assert_eq!(shown(text).as_deref(), expected, "{text}");
        }
    }
}
