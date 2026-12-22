//! The Decimal of VBA, which CDec makes: a whole number of 96 bits with a point in it.
//!
//! All calculations are exact, and a result that is too long is rounded once, where a half goes to
//! the even neighbor.

use std::cmp::Ordering;
use std::fmt;

use super::fault::{Fault, Res};

/// Digits that can be after the point.
const MAX_SCALE: u32 = 28;
const MAX_DIGITS: u128 = (1 << 96) - 1;
/// Digits of a text that count. The others only decide how the last one is rounded.
const READ_DIGITS: usize = 40;

#[derive(Debug, Clone, Copy)]
pub struct Decimal {
    is_negative: bool,
    digits: u128,
    /// How many of the digits are after the point.
    scale: u32,
}

/// Which way digits go that are left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rounding {
    /// To the nearest number, and from a half to the even one.
    Even,
    /// To the nearest number, and from a half away from zero.
    Away,
    Zero,
    Down,
}

/// A whole number that is long enough for everything between two Decimals and their result. The
/// lowest part comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Wide([u64; 6]);

impl Wide {
    fn new(v: u128) -> Self {
        Self([v as u64, (v >> 64) as u64, 0, 0, 0, 0])
    }

    fn times(mut self, factor: u64) -> Self {
        let mut carry = 0;
        for part in &mut self.0 {
            let v = u128::from(*part) * u128::from(factor) + carry;
            *part = v as u64;
            carry = v >> 64;
        }
        self
    }

    /// With this many zeros after it. The callers never ask for more than there is room for.
    fn shifted(self, zeros: u32) -> Self {
        (0..zeros).fold(self, |v, _| v.times(10))
    }

    fn plus(mut self, other: Self) -> Self {
        let mut carry = 0;
        for (part, more) in self.0.iter_mut().zip(other.0) {
            let v = u128::from(*part) + u128::from(more) + carry;
            *part = v as u64;
            carry = v >> 64;
        }
        self
    }

    /// Without another number, which must not be larger.
    fn minus(mut self, other: Self) -> Self {
        let mut borrow = false;
        for (part, less) in self.0.iter_mut().zip(other.0) {
            let (v, first) = part.overflowing_sub(less);
            let (v, second) = v.overflowing_sub(u64::from(borrow));
            *part = v;
            borrow = first || second;
        }
        self
    }

    /// Takes the last digit off.
    fn take_digit(&mut self) -> u64 {
        let mut rest = 0;
        for part in self.0.iter_mut().rev() {
            let v = u128::from(rest) << 64 | u128::from(*part);
            *part = (v / 10) as u64;
            rest = (v % 10) as u64;
        }
        rest
    }

    /// Divides by a number of up to 96 bits, and tells whether something is left over.
    fn divided(self, by: u128) -> (Self, bool) {
        let mut out = [0; 6];
        let mut rest = 0u128;
        for at in (0..6 * 64).rev() {
            rest = rest << 1 | u128::from(self.0[at / 64] >> (at % 64) & 1);
            if rest >= by {
                rest -= by;
                out[at / 64] |= 1 << (at % 64);
            }
        }
        (Self(out), rest != 0)
    }

    /// The number when it has the size of the digits of a Decimal.
    fn small(self) -> Option<u128> {
        let v = u128::from(self.0[1]) << 64 | u128::from(self.0[0]);
        (self.0[2..].iter().all(|p| *p == 0) && v <= MAX_DIGITS).then_some(v)
    }
}

impl PartialOrd for Wide {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Wide {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.iter().rev().cmp(other.0.iter().rev())
    }
}

impl Decimal {
    pub const ZERO: Self = Self {
        is_negative: false,
        digits: 0,
        scale: 0,
    };

    fn new(is_negative: bool, digits: u128, scale: u32) -> Self {
        Self {
            is_negative: is_negative && digits != 0,
            digits,
            scale,
        }
    }

    /// Leaves out as many digits after the point as it takes. `has_more` says that the number was
    /// a little larger than its digits tell.
    fn fitted(is_negative: bool, digits: Wide, scale: u32, has_more: bool) -> Res<Self> {
        let mut left = digits;
        let mut scale = scale;
        let mut last = 0;
        let mut has_more = has_more;
        loop {
            if scale <= MAX_SCALE
                && let Some(small) = left.small()
            {
                let goes_up = last > 5 || last == 5 && (has_more || small % 2 == 1);
                let rounded = small + u128::from(goes_up);
                if rounded <= MAX_DIGITS {
                    return Ok(Self::new(is_negative, rounded, scale));
                }
            }
            scale = scale.checked_sub(1).ok_or_else(|| Fault::new(6))?;
            has_more |= last != 0;
            last = left.take_digit();
        }
    }

    /// A number in ten-thousandths, as Currency has it.
    pub fn from_currency(v: i64) -> Self {
        Self::new(v < 0, u128::from(v.unsigned_abs()), 4)
    }

    /// A number with a fraction, of which this many digits count.
    pub fn from_double(v: f64, digits: usize) -> Res<Self> {
        let text = format!("{:.*e}", digits.saturating_sub(1), v);
        Self::parse(&text)?.ok_or_else(|| Fault::new(6))
    }

    /// Reads digits with a point and an exponent. Gives nothing when there is something else.
    pub fn parse(text: &str) -> Res<Option<Self>> {
        let (is_negative, text) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text.strip_prefix('+').unwrap_or(text)),
        };
        let (number, exponent) = match text.split_once(['e', 'E']) {
            Some((number, exponent)) => match exponent.parse::<i32>() {
                Ok(exponent) if exponent.abs() < 10_000 => (number, exponent),
                _ => return Ok(None),
            },
            None => (text, 0),
        };
        let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
        let mut all = whole.bytes().chain(fraction.bytes());
        if whole.len() + fraction.len() == 0 || !all.all(|c| c.is_ascii_digit()) {
            return Ok(None);
        }
        let all = whole.bytes().chain(fraction.bytes());
        let mut digits = Wide::new(0);
        let (mut count, mut unread) = (0, 0i64);
        let mut has_more = false;
        for digit in all.map(|c| c - b'0').skip_while(|d| *d == 0) {
            if count == READ_DIGITS {
                unread += 1;
                has_more |= digit != 0;
                continue;
            }
            count += 1;
            digits = digits.times(10).plus(Wide::new(u128::from(digit)));
        }
        if count == 0 {
            return Ok(Some(Self::ZERO));
        }
        let shift = i64::from(exponent) - fraction.len() as i64 + unread;
        if shift > i64::from(MAX_SCALE) {
            return Err(Fault::new(6));
        }
        if shift >= 0 {
            return Self::fitted(is_negative, digits.shifted(shift as u32), 0, has_more).map(Some);
        }
        if -shift > (READ_DIGITS as i64) + i64::from(MAX_SCALE) {
            return Ok(Some(Self::ZERO));
        }
        Self::fitted(is_negative, digits, -shift as u32, has_more).map(Some)
    }

    pub fn is_zero(&self) -> bool {
        self.digits == 0
    }

    pub fn is_negative(&self) -> bool {
        self.is_negative
    }

    pub fn negated(self) -> Self {
        Self::new(!self.is_negative, self.digits, self.scale)
    }

    pub fn abs(self) -> Self {
        Self::new(false, self.digits, self.scale)
    }

    /// The digits of both as if they had the same number of them after the point.
    fn aligned(self, other: Self) -> (Wide, Wide, u32) {
        let scale = self.scale.max(other.scale);
        let shifted = |v: Self| Wide::new(v.digits).shifted(scale - v.scale);
        (shifted(self), shifted(other), scale)
    }

    pub fn plus(self, other: Self) -> Res<Self> {
        let (a, b, scale) = self.aligned(other);
        if self.is_negative == other.is_negative {
            return Self::fitted(self.is_negative, a.plus(b), scale, false);
        }
        if a >= b {
            Self::fitted(self.is_negative, a.minus(b), scale, false)
        } else {
            Self::fitted(other.is_negative, b.minus(a), scale, false)
        }
    }

    pub fn minus(self, other: Self) -> Res<Self> {
        self.plus(other.negated())
    }

    pub fn times(self, other: Self) -> Res<Self> {
        let low = Wide::new(self.digits).times(other.digits as u64);
        let high = Wide::new(self.digits).times((other.digits >> 64) as u64);
        let [a, b, c, d, e, _] = high.0;
        let digits = low.plus(Wide([0, a, b, c, d, e]));
        let is_negative = self.is_negative != other.is_negative;
        Self::fitted(is_negative, digits, self.scale + other.scale, false)
    }

    pub fn over(self, other: Self) -> Res<Self> {
        if other.is_zero() {
            return Err(Fault::new(11));
        }
        // One digit more than there can be decides how the last one is rounded.
        let scale = MAX_SCALE + 1;
        let digits = Wide::new(self.digits).shifted(scale + other.scale - self.scale);
        let (digits, has_more) = digits.divided(other.digits);
        let is_negative = self.is_negative != other.is_negative;
        let mut result = Self::fitted(is_negative, digits, scale, has_more)?;
        // Zeros at the end would take the place of digits in the next calculation.
        while result.scale > 0 && result.digits.is_multiple_of(10) {
            result.digits /= 10;
            result.scale -= 1;
        }
        Ok(result)
    }

    /// The number with this many digits after the point at most.
    pub fn rounded(self, places: u32, rounding: Rounding) -> Self {
        let Some(extra) = self.scale.checked_sub(places).filter(|n| *n > 0) else {
            return self;
        };
        let unit = 10u128.pow(extra);
        let (digits, rest) = (self.digits / unit, self.digits % unit);
        let goes_up = match rounding {
            Rounding::Even => rest > unit / 2 || rest == unit / 2 && digits % 2 == 1,
            Rounding::Away => rest >= unit / 2,
            Rounding::Zero => false,
            Rounding::Down => self.is_negative && rest > 0,
        };
        Self::new(self.is_negative, digits + u128::from(goes_up), places)
    }

    fn signed(self) -> i128 {
        let digits = self.digits as i128;
        if self.is_negative { -digits } else { digits }
    }

    /// The nearest whole number.
    pub fn to_whole(self) -> Res<i64> {
        let v = self.rounded(0, Rounding::Even).signed();
        i64::try_from(v).map_err(|_| Fault::new(6))
    }

    /// The nearest number of ten-thousandths.
    pub fn to_currency(self) -> Res<i64> {
        let v = self.rounded(4, Rounding::Even);
        let digits = v.signed().checked_mul(10i128.pow(4 - v.scale));
        let digits = digits.and_then(|v| i64::try_from(v).ok());
        digits.ok_or_else(|| Fault::new(6))
    }

    pub fn to_double(self) -> f64 {
        // Reading the text rounds once. Dividing would round twice.
        self.to_string().parse().unwrap_or(0.0)
    }

    /// The digits before the point, without zeros at the start, and those after it.
    pub fn parts(&self) -> (String, String) {
        let text = format!("{:0>width$}", self.digits, width = self.scale as usize);
        let (whole, fraction) = text.split_at(text.len() - self.scale as usize);
        (
            whole.trim_start_matches('0').to_owned(),
            fraction.to_owned(),
        )
    }
}

impl From<i64> for Decimal {
    fn from(v: i64) -> Self {
        Self::new(v < 0, u128::from(v.unsigned_abs()), 0)
    }
}

impl PartialEq for Decimal {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Decimal {}

impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> Ordering {
        let (a, b, _) = self.aligned(*other);
        match (self.is_negative, other.is_negative) {
            (false, false) => a.cmp(&b),
            (true, true) => b.cmp(&a),
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
        }
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (whole, fraction) = self.parts();
        let fraction = fraction.trim_end_matches('0');
        let sign = if self.is_negative { "-" } else { "" };
        let whole = if whole.is_empty() { "0" } else { &whole };
        let point = if fraction.is_empty() { "" } else { "." };
        write!(f, "{sign}{whole}{point}{fraction}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Decimal {
        Decimal::parse(text).unwrap().unwrap()
    }

    const LARGEST: &str = "79228162514264337593543950335";

    #[test]
    fn text_becomes_a_number_and_text_again() {
        for (text, back) in [
            ("0", "0"),
            ("-0.0", "0"),
            ("1.10", "1.1"),
            ("-.5", "-0.5"),
            ("12.", "12"),
            ("1.5e3", "1500"),
            ("25E-4", "0.0025"),
            (LARGEST, LARGEST),
            ("0.00000000000000000000000000005", "0"),
            (
                "0.00000000000000000000000000015",
                "0.0000000000000000000000000002",
            ),
            (
                "0.12345678901234567890123456785",
                "0.1234567890123456789012345678",
            ),
            (
                "79228162514264337593543950334.5",
                "79228162514264337593543950334",
            ),
            (
                "7.9228162514264337593543950336",
                "7.922816251426433759354395034",
            ),
        ] {
            assert_eq!(read(text).to_string(), back, "{text}");
        }
        for bad in ["", ".", "-", "1a", "1e", "--1", "1.2.3", "é"] {
            assert_eq!(Decimal::parse(bad).unwrap(), None, "{bad}");
        }
        for large in ["79228162514264337593543950336", "1e29", "1e9999"] {
            assert_eq!(Decimal::parse(large).unwrap_err().number, 6, "{large}");
        }
        assert_eq!(read(&"0".repeat(100_000)), Decimal::ZERO);
        assert_eq!(read(&format!("1.{}", "0".repeat(100_000))).to_string(), "1");
    }

    #[test]
    fn calculations_are_exact() {
        let plus = |a, b| read(a).plus(read(b)).map(|v| v.to_string());
        let times = |a, b| read(a).times(read(b)).map(|v| v.to_string());
        let over = |a, b| read(a).over(read(b)).map(|v| v.to_string());
        assert_eq!(plus("0.1", "0.2").unwrap(), "0.3");
        assert_eq!(plus("-5", "2.5").unwrap(), "-2.5");
        assert_eq!(plus("2.5", "-2.5").unwrap(), "0");
        assert_eq!(
            plus(
                "9999999999999999999999999999",
                "0.0000000000000000000000000001"
            )
            .unwrap(),
            "9999999999999999999999999999"
        );
        assert_eq!(plus(LARGEST, "1").unwrap_err().number, 6);
        assert_eq!(
            times("-12345678901234", "98765432109876").unwrap(),
            (-12_345_678_901_234i128 * 98_765_432_109_876).to_string()
        );
        assert_eq!(times("0.0000000000000000001", "0.0000000001").unwrap(), "0");
        assert_eq!(
            times(LARGEST, "0.1").unwrap(),
            "7922816251426433759354395033.5"
        );
        assert_eq!(times(LARGEST, "-2").unwrap_err().number, 6);
        assert_eq!(over("1", "3").unwrap(), "0.3333333333333333333333333333");
        assert_eq!(over("2", "3").unwrap(), "0.6666666666666666666666666667");
        assert_eq!(over("-1", "4").unwrap(), "-0.25");
        assert_eq!(over(LARGEST, "0.1").unwrap_err().number, 6);
        assert_eq!(over("1", "0").unwrap_err().number, 11);
        assert_eq!(over("1", "79228162514264337593543950335").unwrap(), "0");
    }

    #[test]
    fn numbers_are_rounded_and_compared() {
        let rounded = |text, places, how| read(text).rounded(places, how).to_string();
        assert_eq!(rounded("2.5", 0, Rounding::Even), "2");
        assert_eq!(rounded("3.5", 0, Rounding::Even), "4");
        assert_eq!(rounded("2.5", 0, Rounding::Away), "3");
        assert_eq!(rounded("-2.1", 0, Rounding::Down), "-3");
        assert_eq!(rounded("-2.9", 0, Rounding::Zero), "-2");
        assert_eq!(rounded("1.2345", 3, Rounding::Even), "1.234");
        assert!(read("1.10") == read("1.1") && read("-2") < read("-1.5"));
        assert!(
            read("-1") < Decimal::ZERO && read(LARGEST) > read("0.0000000000000000000000000001")
        );
        assert_eq!(read("-12.34565").to_currency().unwrap(), -123_456);
        assert_eq!(read("9223372036854775807").to_whole().unwrap(), i64::MAX);
        assert_eq!(
            read("9223372036854775808").to_whole().unwrap_err().number,
            6
        );
        assert_eq!(
            Decimal::from_double(0.1 + 0.2, 15).unwrap().to_string(),
            "0.3"
        );
        assert_eq!(Decimal::from_double(1e29, 15).unwrap_err().number, 6);
        assert_eq!(Decimal::from_double(f64::NAN, 15).unwrap_err().number, 6);
        assert_eq!(read("0.1").to_double(), 0.1);
    }
}
