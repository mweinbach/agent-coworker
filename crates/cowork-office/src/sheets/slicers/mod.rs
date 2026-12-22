//! Slicers and timelines: boxes on a sheet with buttons that filter pivot tables or a table.
//!
//! [`read`] fills them in from their own parts, once the pivot tables and tables are known. What a
//! box shows is in [`Slicer`]; choosing in it is the work of `edit::slicers`, and drawing it that of
//! `layout::slicer`.

pub mod read;
pub mod write;

use super::numfmt::{date_parts, serial_from_date};

/// Slicers read from one workbook.
pub const MAX_SLICERS: usize = 2_000;
/// Columns of buttons in one slicer, as in Excel.
pub const MAX_COLUMNS: u32 = 20_000;
/// Periods shown on one timeline, which is about 80 years of days.
const MAX_PERIODS: usize = 30_000;
/// The height of a button in points when the file says nothing about it.
pub const ROW_HEIGHT: f32 = 19.0;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Slicer {
    pub name: String,
    pub caption: String,
    pub shows_caption: bool,
    pub style: Option<String>,
    /// The field or column that it filters by.
    pub field: String,
    pub targets: Targets,
    pub face: Face,
    /// The part with its look, and the one with its choices.
    pub part: String,
    pub cache_part: String,
    /// Why nothing can be chosen here, in plain words.
    pub obstacle: Option<String>,
}

/// What a slicer filters.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Targets {
    #[default]
    None,
    Pivots(Vec<PivotName>),
    /// The name of a table.
    Table(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct PivotName {
    pub sheet: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Face {
    Buttons(Buttons),
    Timeline(Timeline),
}

impl Default for Face {
    fn default() -> Self {
        Self::Buttons(Buttons::default())
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Buttons {
    pub columns: u32,
    /// In points.
    pub row_height: f32,
    /// In the order in which they are shown.
    pub items: Vec<Choice>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub text: String,
    pub chosen: bool,
    /// Whether other filters leave no data for it.
    pub empty: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Level {
    Years,
    Quarters,
    #[default]
    Months,
    Days,
}

impl Level {
    /// As the file counts them, with their names in operations.
    pub const NAMES: [(Self, &'static str); 4] = [
        (Self::Years, "years"),
        (Self::Quarters, "quarters"),
        (Self::Months, "months"),
        (Self::Days, "days"),
    ];

    pub fn name(self) -> &'static str {
        let own = Self::NAMES.iter().find(|n| n.0 == self);
        own.map_or("months", |n| n.1)
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::NAMES.iter().find(|n| n.1 == name).map(|n| n.0)
    }

    /// The number of this level in the file.
    pub fn number(self) -> usize {
        Self::NAMES.iter().position(|n| n.0 == self).unwrap_or(2)
    }
}

/// Days are the numbers that the workbook uses for them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Timeline {
    pub level: Level,
    /// The first and the last chosen day. None is all of them.
    pub chosen: Option<(f64, f64)>,
    pub first: f64,
    /// The day after the last one.
    pub end: f64,
    /// The day at the left edge.
    pub scroll: f64,
    pub date1904: bool,
}

/// One tile of a timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct Period {
    pub first: f64,
    pub last: f64,
    pub text: String,
    /// The year or month it is the first one of.
    pub above: Option<String>,
}

pub const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn month_name(month: u32) -> &'static str {
    MONTHS[(month.clamp(1, 12) - 1) as usize]
}

impl Timeline {
    /// The first day of the period that a day is in.
    fn start_of(&self, day: f64) -> Option<f64> {
        let d = date_parts(day, self.date1904, 0)?;
        let (month, of_month) = match self.level {
            Level::Years => (1, 1),
            Level::Quarters => ((d.month - 1) / 3 * 3 + 1, 1),
            Level::Months => (d.month, 1),
            Level::Days => return Some(day.floor()),
        };
        Some(serial_from_date(d.year, month, of_month, self.date1904))
    }

    /// The first day of the period after the one that starts on this day.
    fn next(&self, start: f64) -> Option<f64> {
        let months = match self.level {
            Level::Years => 12,
            Level::Quarters => 3,
            Level::Months => 1,
            Level::Days => return Some(start + 1.0),
        };
        let d = date_parts(start, self.date1904, 0)?;
        let month = d.month - 1 + months;
        let year = d.year + i64::from(month / 12);
        Some(serial_from_date(year, month % 12 + 1, 1, self.date1904))
    }

    /// The tiles from the first to the last day with data.
    pub fn periods(&self) -> Vec<Period> {
        let mut all: Vec<Period> = Vec::new();
        let mut above = String::new();
        let mut start = self.start_of(self.first);
        while let Some(first) = start.filter(|s| *s < self.end && all.len() < MAX_PERIODS) {
            let Some(d) = date_parts(first.max(1.0), self.date1904, 0) else {
                break;
            };
            let next = self.next(first).filter(|n| *n > first);
            let Some(next) = next else { break };
            let (text, group) = match self.level {
                Level::Years => (d.year.to_string(), String::new()),
                Level::Quarters => (format!("Q{}", d.month.div_ceil(3)), d.year.to_string()),
                Level::Months => (month_name(d.month).to_uppercase(), d.year.to_string()),
                Level::Days => (
                    d.day.to_string(),
                    format!("{} {}", month_name(d.month).to_uppercase(), d.year),
                ),
            };
            all.push(Period {
                first,
                last: next - 1.0,
                text,
                above: (group != above).then(|| group.clone()),
            });
            above = group;
            start = Some(next);
        }
        all
    }

    pub fn is_chosen(&self, period: &Period) -> bool {
        self.chosen
            .is_none_or(|(first, last)| period.last >= first && period.first <= last)
    }

    /// The chosen days in words, such as `Jan - Mar 2024`.
    pub fn words(&self) -> String {
        let Some((first, last)) = self.chosen else {
            return "All periods".into();
        };
        let parts = |day: f64| date_parts(day.max(1.0), self.date1904, 0);
        let (Some(a), Some(b)) = (parts(first), parts(last)) else {
            return "All periods".into();
        };
        let short = |d: &super::numfmt::DateParts| match self.level {
            Level::Years => String::new(),
            Level::Quarters => format!("Q{} ", d.month.div_ceil(3)),
            Level::Months => format!("{} ", month_name(d.month)),
            Level::Days => format!("{} {} ", month_name(d.month), d.day),
        };
        let (from, to) = (short(&a), short(&b));
        match (a.year == b.year, from == to) {
            (true, true) => format!("{from}{}", a.year),
            (true, false) => format!("{from}- {to}{}", b.year),
            _ => format!("{from}{} - {to}{}", a.year, b.year),
        }
    }
}

impl Slicer {
    /// One whose settings are not known yet.
    pub fn named(name: String) -> Self {
        Self {
            caption: name.clone(),
            name,
            shows_caption: true,
            obstacle: Some("The file is missing what this slicer filters.".into()),
            ..Self::default()
        }
    }

    pub fn is_timeline(&self) -> bool {
        matches!(self.face, Face::Timeline(_))
    }

    pub fn kind_name(&self) -> &'static str {
        if self.is_timeline() {
            "Timeline"
        } else {
            "Slicer"
        }
    }

    /// Whether it leaves anything out at the moment.
    pub fn is_filtering(&self) -> bool {
        match &self.face {
            Face::Buttons(b) => b.items.iter().any(|i| !i.chosen),
            Face::Timeline(t) => t.chosen.is_some(),
        }
    }

    /// What it filters and what is chosen, in one line.
    pub fn describe(&self) -> String {
        let targets = match &self.targets {
            Targets::None => "nothing".into(),
            Targets::Table(name) => format!("the table {name}"),
            Targets::Pivots(list) => {
                let names: Vec<&str> = list.iter().take(20).map(|p| p.name.as_str()).collect();
                names.join(", ")
            }
        };
        const MOST: usize = 40;
        let chosen = match &self.face {
            Face::Timeline(t) => t.words(),
            Face::Buttons(_) if !self.is_filtering() => "everything".into(),
            Face::Buttons(b) => {
                let chosen = b.items.iter().filter(|i| i.chosen);
                let count = chosen.clone().count();
                let names: Vec<&str> = chosen.take(MOST).map(|i| i.text.as_str()).collect();
                let more = match count.saturating_sub(MOST) {
                    0 => String::new(),
                    more => format!(" and {more} more"),
                };
                format!("{}{more}", names.join(", "))
            }
        };
        let mut text = format!(
            "{} \"{}\" of {targets} by {}, showing {chosen}",
            self.kind_name().to_lowercase(),
            self.name,
            self.field
        );
        if let Some(reason) = &self.obstacle {
            text.push_str(&format!(" (nothing can be chosen: {reason})"));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(year: i64, month: u32, day: u32) -> f64 {
        serial_from_date(year, month, day, false)
    }

    #[test]
    fn timelines_are_cut_into_periods() {
        let mut line = Timeline {
            first: day(2023, 11, 5),
            end: day(2024, 3, 1),
            ..Timeline::default()
        };
        let texts = |line: &Timeline| -> Vec<(String, Option<String>)> {
            let periods = line.periods().into_iter();
            periods.map(|p| (p.text, p.above)).collect()
        };
        let year = |y: &str| Some(y.to_owned());
        assert_eq!(
            texts(&line),
            [
                ("NOV".into(), year("2023")),
                ("DEC".into(), None),
                ("JAN".into(), year("2024")),
                ("FEB".into(), None),
            ]
        );
        assert_eq!(line.periods()[3].last, day(2024, 2, 29));
        line.level = Level::Quarters;
        assert_eq!(line.periods().len(), 2);
        assert_eq!(line.periods()[0].first, day(2023, 10, 1));
        line.level = Level::Years;
        assert_eq!(texts(&line)[1].0, "2024");
        line.level = Level::Days;
        assert_eq!(line.periods().len(), 117);
        assert_eq!(texts(&line)[26].1.as_deref(), Some("DEC 2023"));
        // Ends that make no sense give nothing, and very long ones are cut.
        line.end = 0.0;
        assert!(line.periods().is_empty());
        (line.first, line.end) = (0.0, 2_900_000.0);
        assert_eq!(line.periods().len(), MAX_PERIODS);
        (line.first, line.end) = (-5.0, f64::MAX);
        assert!(line.periods().is_empty());
    }

    #[test]
    fn chosen_periods_have_words() {
        let mut line = Timeline::default();
        assert_eq!(line.words(), "All periods");
        line.chosen = Some((day(2024, 1, 1), day(2024, 3, 31)));
        assert_eq!(line.words(), "Jan - Mar 2024");
        line.level = Level::Quarters;
        assert_eq!(line.words(), "Q1 2024");
        line.level = Level::Days;
        assert_eq!(line.words(), "Jan 1 - Mar 31 2024");
        line.chosen = Some((day(2023, 1, 1), day(2024, 12, 31)));
        line.level = Level::Years;
        assert_eq!(line.words(), "2023 - 2024");
    }
}
