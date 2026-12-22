//! The protection of a project: whether its code may be shown, and the check of a password.
//!
//! A password is only ever compared with what is stored, the way Office does it. Nothing here
//! finds one or takes it off.

use std::fmt::Write as _;

use encoding_rs::Encoding;
use sha1::{Digest as _, Sha1};

use super::listing::Listing;

/// Who a project is closed to, as bits of its protection.
const FOR_USERS: u32 = 1;
const FOR_PROGRAMS: u32 = 2 | 4;

/// Whether the code of a project may be shown and changed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Lock {
    #[default]
    Open,
    /// Only for someone who knows the password.
    Password(Password),
    /// For nobody. There is no password that opens it, or its protection is damaged.
    Sealed,
}

/// What is stored of a password.
#[derive(Clone, PartialEq, Eq)]
pub struct Password {
    stored: Stored,
    encoding: &'static Encoding,
}

#[derive(Clone, PartialEq, Eq)]
enum Stored {
    Hash { key: [u8; 4], hash: [u8; 20] },
    Text(Vec<u8>),
}

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Password")
    }
}

impl Password {
    fn read(data: &[u8], encoding: &'static Encoding) -> Option<Self> {
        let stored = match data {
            [0xff, bits @ .., 0] if bits.len() == 27 => {
                // Bytes that are zero are stored as one, and named in the bits before.
                let zeros = u32::from_le_bytes([bits[0], bits[1], bits[2], 0]);
                let mut bytes = [0; 24];
                for (at, byte) in bytes.iter_mut().enumerate() {
                    let is_zero = zeros >> at & 1 == 0;
                    *byte = if is_zero { 0 } else { bits[3 + at] };
                }
                let (key, hash) = bytes.split_first_chunk()?;
                Stored::Hash {
                    key: *key,
                    hash: hash.try_into().ok()?,
                }
            }
            [text @ .., 0] => Stored::Text(text.to_vec()),
            _ => return None,
        };
        Some(Self { stored, encoding })
    }

    fn is(&self, password: &str) -> bool {
        let (password, _, is_lossy) = self.encoding.encode(password);
        if is_lossy {
            return false;
        }
        match &self.stored {
            Stored::Hash { key, hash } => {
                let own = Sha1::new().chain_update(&password).chain_update(key);
                own.finalize()[..] == hash[..]
            }
            Stored::Text(text) => *text == *password,
        }
    }
}

impl Lock {
    pub fn read(list: &Listing, encoding: &'static Encoding) -> Self {
        let values = ["CMG", "DPB", "GC"].map(|key| list.setting(key));
        // Projects from other programs can have no protection at all.
        if values.iter().all(Option::is_none) {
            return Self::Open;
        }
        let [Some(state), Some(password), Some(shown)] =
            values.map(|value| value.and_then(|v| decrypt(&v)))
        else {
            return Self::Sealed;
        };
        let (Some(state), [0xff]) = (state.first_chunk(), &shown[..]) else {
            return Self::Sealed;
        };
        let state = u32::from_le_bytes(*state);
        if state & FOR_PROGRAMS != 0 {
            return Self::Sealed;
        }
        // One zero is no password. Without the lock, the password only guards the settings.
        if state & FOR_USERS == 0 || password == [0] {
            return Self::Open;
        }
        Password::read(&password, encoding).map_or(Self::Sealed, Self::Password)
    }

    /// Whether the code may be shown to someone who gives this password.
    pub fn opens_with(&self, password: Option<&str>) -> bool {
        match self {
            Self::Open => true,
            Self::Password(own) => password.is_some_and(|p| own.is(p)),
            Self::Sealed => false,
        }
    }

    /// Says why the code stays closed. None when it does not.
    pub fn refusal(&self, password: Option<&str>) -> Option<String> {
        if self.opens_with(password) {
            return None;
        }
        let reason = match (self, password) {
            (Self::Sealed, _) => {
                "The macro code in this file is closed for everyone, and no password opens it here."
            }
            (_, Some(_)) => "That is not the password of the macro code.",
            (_, None) => "The macro code in this file is protected with a password.",
        };
        Some(reason.into())
    }
}

/// Makes a value readable that is scrambled as in [MS-OVBA] 2.4.3.
fn decrypt(text: &str) -> Option<Vec<u8>> {
    // The longest value holds a password of a few hundred letters.
    if text.len() > 4096 || !text.is_ascii() || !text.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok())
        .collect();
    let bytes = bytes?;
    let [seed, version, key, rest @ ..] = &bytes[..] else {
        return None;
    };
    if version ^ seed != 2 {
        return None;
    }
    let mut chain = Chain {
        plain: key ^ seed,
        last: *key,
        before_last: *version,
    };
    let mut plain = rest.iter().map(|byte| {
        let shown = chain.mix(*byte);
        chain.step(*byte, shown);
        shown
    });
    let filler = usize::from((seed & 6) / 2);
    let plain: Vec<u8> = plain.by_ref().skip(filler).collect();
    let (length, data) = plain.split_first_chunk()?;
    let length = u32::from_le_bytes(*length) as usize;
    (data.len() == length).then(|| data.to_vec())
}

/// Scrambles a value. `id` is the identity of the project, in braces.
pub fn encrypt(seed: u8, id: &str, data: &[u8]) -> String {
    let key = id.bytes().fold(0, u8::wrapping_add);
    let mut out = vec![seed, seed ^ 2, seed ^ key];
    let mut chain = Chain {
        plain: key,
        last: out[2],
        before_last: out[1],
    };
    let filler = usize::from((seed & 6) / 2);
    let length = (data.len() as u32).to_le_bytes();
    for byte in vec![7; filler].iter().chain(&length).chain(data) {
        let hidden = chain.mix(*byte);
        chain.step(hidden, *byte);
        out.push(hidden);
    }
    out.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02X}");
        text
    })
}

/// What the next byte depends on.
struct Chain {
    plain: u8,
    last: u8,
    before_last: u8,
}

impl Chain {
    /// Scrambles a byte, or the other way round.
    fn mix(&self, byte: u8) -> u8 {
        byte ^ self.before_last.wrapping_add(self.plain)
    }

    fn step(&mut self, hidden: u8, plain: u8) {
        (self.before_last, self.last, self.plain) = (self.last, hidden, plain);
    }
}

/// The lines that say how a project is protected. Every project has them.
pub fn protection(id: &str, state: u32, password: Option<&str>, shown: bool) -> String {
    let password = password.map_or(vec![0], |password| {
        let key = [0x11, 0, 0x33, 0x44];
        let hash = Sha1::new()
            .chain_update(encoding_rs::WINDOWS_1252.encode(password).0)
            .chain_update(key);
        let mut zeros = 0_u32;
        let mut stored = Vec::new();
        for (at, byte) in key.into_iter().chain(hash.finalize()).enumerate() {
            zeros |= u32::from(byte != 0) << at;
            stored.push(byte.max(1));
        }
        [&[0xff][..], &zeros.to_le_bytes()[..3], &stored, &[0]].concat()
    });
    format!(
        "CMG=\"{}\"\r\nDPB=\"{}\"\r\nGC=\"{}\"\r\n",
        encrypt(0x07, id, &state.to_le_bytes()),
        encrypt(0x0E, id, &password),
        encrypt(0x15, id, &[if shown { 0xff } else { 0 }]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "{917DED54-440B-4FD1-A5C1-74ACF261E600}";

    fn lock(text: &str) -> Lock {
        let encoding = encoding_rs::WINDOWS_1252;
        Lock::read(&Listing::read(text.as_bytes(), encoding), encoding)
    }

    /// The example of the specification.
    #[test]
    fn values_are_scrambled_as_office_does() {
        for (text, data) in [
            ("0705D8E3D8EDDBF1DBF1DBF1DBF1", &[0, 0, 0, 0][..]),
            ("0E0CD1ECDFF4E7F5E7F5E7", &[0]),
            ("1517CAF1D6F9D7F9D706", &[0xff]),
        ] {
            assert_eq!(decrypt(text).as_deref(), Some(data));
            let seed = u8::from_str_radix(&text[..2], 16).unwrap();
            // The filler is random, so only the meaning is the same.
            assert_eq!(decrypt(&encrypt(seed, ID, data)).as_deref(), Some(data));
        }
        for seed in 0..=255 {
            let data: Vec<u8> = (0..seed).collect();
            assert_eq!(decrypt(&encrypt(seed, ID, &data)), Some(data));
        }
        assert_eq!(lock(&protection(ID, 0, None, true)), Lock::Open);
    }

    #[test]
    fn only_the_right_password_opens_a_project() {
        let closed = lock(&protection(ID, 1, Some("Größe 7"), true));
        assert!(matches!(closed, Lock::Password(_)));
        assert!(closed.opens_with(Some("Größe 7")));
        for wrong in [
            None,
            Some(""),
            Some("größe 7"),
            Some("Größe 7 "),
            Some("日本"),
        ] {
            assert!(!closed.opens_with(wrong), "{wrong:?}");
            assert!(closed.refusal(wrong).is_some());
        }
        assert!(!format!("{closed:?}").contains("17"));
        // Older versions store the password itself.
        let text = protection(ID, 1, None, true);
        let password = encrypt(0x0E, ID, b"open me\0");
        let old = encrypt(0x0E, ID, &[0]);
        let plain = lock(&text.replace(&old, &password));
        assert!(plain.opens_with(Some("open me")) && !plain.opens_with(Some("open")));
        // Without the lock, a password guards the settings only.
        assert_eq!(lock(&protection(ID, 0, Some("a"), true)), Lock::Open);
    }

    #[test]
    fn a_project_without_a_way_to_check_stays_closed() {
        let good = protection(ID, 1, Some("a"), true);
        let mut bad = vec![
            protection(ID, 1, Some("a"), false),
            protection(ID, 2, None, true),
            protection(ID, 4, Some("a"), true),
            good.replace("DPB=", "DPx="),
        ];
        for line in good.lines() {
            bad.push(good.replace(line, ""));
            bad.push(good.replace(line, &line[..line.len() - 3]));
            bad.push(good.replace(line, &format!("{}=\"é\"", line.split('=').next().unwrap())));
        }
        for text in bad {
            let lock = lock(&text);
            assert!(
                !lock.opens_with(None) && !lock.opens_with(Some("")),
                "{text}"
            );
        }
        assert_eq!(lock("Name=\"VBAProject\""), Lock::Open);
    }

    #[test]
    fn damaged_protection_is_read_without_panics() {
        let good = protection(ID, 1, Some("a"), true);
        let mut seed = 99_u32;
        for _ in 0..4_000 {
            let mut bytes = good.clone().into_bytes();
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let at = (seed >> 8) as usize % bytes.len();
            bytes[at] = b"0123456789ABCDEF\"=\r"[(seed >> 3) as usize % 19];
            let text = String::from_utf8(bytes).unwrap();
            let _ = lock(&text).opens_with(Some("b"));
        }
    }
}
