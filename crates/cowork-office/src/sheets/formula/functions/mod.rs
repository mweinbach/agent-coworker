//! The functions formulas can use, one table per subject.

mod arrays;
mod dates;
mod finance;
mod logic;
mod lookup;
mod math;
mod pivot;
mod stats;
mod text;

use std::collections::HashMap;
use std::sync::OnceLock;

use super::eval::{Env, Operand, Place, Res, Stop, compare, text_to_number, to_number};
use super::parse::Expr;
use crate::sheets::model::{ErrorKind, Value};

type ScalarFn = fn(&Env<'_>, &[Value]) -> Res<Value>;
type OperandFn = fn(&Env<'_>, &[Operand]) -> Res;
type LazyFn = fn(&Env<'_>, &[Expr]) -> Res;

pub enum Kind {
    /// Works on single values and passes errors on. Arrays give an array of results.
    Scalar(ScalarFn),
    /// Like `Scalar`, but looks at errors itself.
    Check(ScalarFn),
    /// Gets areas and arrays whole.
    Operands(OperandFn),
    /// Like `Operands`, and calculates its arguments position by position.
    Arrays(OperandFn),
    /// Like `Operands`, and calculates the arguments picked by the second function position by
    /// position.
    Mixed(OperandFn, fn(usize) -> bool),
    /// Decides which arguments to calculate.
    Lazy(LazyFn),
}

pub struct Function {
    pub name: &'static str,
    pub min: usize,
    pub max: usize,
    pub kind: Kind,
}

const ANY: usize = 255;

const fn new(name: &'static str, min: usize, max: usize, kind: Kind) -> Function {
    Function {
        name,
        min,
        max,
        kind,
    }
}

const fn scalar(name: &'static str, min: usize, max: usize, run: ScalarFn) -> Function {
    new(name, min, max, Kind::Scalar(run))
}

const fn operands(name: &'static str, min: usize, max: usize, run: OperandFn) -> Function {
    new(name, min, max, Kind::Operands(run))
}

pub fn all() -> impl Iterator<Item = &'static Function> {
    [
        arrays::FUNCTIONS,
        dates::FUNCTIONS,
        finance::FUNCTIONS,
        logic::FUNCTIONS,
        lookup::FUNCTIONS,
        math::FUNCTIONS,
        pivot::FUNCTIONS,
        stats::FUNCTIONS,
        text::FUNCTIONS,
    ]
    .into_iter()
    .flatten()
}

pub fn find(name: &str) -> Option<&'static Function> {
    static TABLE: OnceLock<HashMap<&'static str, &'static Function>> = OnceLock::new();
    TABLE
        .get_or_init(|| all().map(|f| (f.name, f)).collect())
        .get(name)
        .copied()
}

/// Whether formulas with this function are calculated here.
pub fn is_supported(name: &str) -> bool {
    find(&name.to_ascii_uppercase()).is_some()
}

/// What files put before the name of a function that came after Excel 2007.
pub fn prefix_of(name: &str) -> Option<&'static str> {
    const NEWER: &str = " ACOT ACOTH AGGREGATE ANCHORARRAY ARABIC ARRAYTOTEXT BASE BETA.DIST BETA.INV \
        BINOM.DIST BINOM.DIST.RANGE BINOM.INV BITAND BITLSHIFT BITOR BITRSHIFT BITXOR BYCOL BYROW \
        CEILING.MATH CEILING.PRECISE CHISQ.DIST CHISQ.DIST.RT CHISQ.INV CHISQ.INV.RT CHISQ.TEST \
        CHOOSECOLS CHOOSEROWS COMBINA CONCAT CONFIDENCE.NORM CONFIDENCE.T COT COTH COVARIANCE.P \
        COVARIANCE.S CSC CSCH DAYS DECIMAL DETECTLANGUAGE DROP ENCODEURL ERF.PRECISE ERFC.PRECISE EXPAND EXPON.DIST F.DIST \
        F.DIST.RT F.INV F.INV.RT F.TEST FILTERXML FLOOR.MATH FLOOR.PRECISE FORECAST.ETS \
        FORECAST.ETS.CONFINT FORECAST.ETS.SEASONALITY FORECAST.ETS.STAT FORECAST.LINEAR FORMULATEXT GAMMA \
        GAMMA.DIST GAMMA.INV GAMMALN.PRECISE GAUSS GROUPBY HSTACK HYPGEOM.DIST IFNA IFS IMAGE IMCOSH IMCOT IMCSC IMCSCH IMSEC IMSECH IMSINH IMTAN \
        ISFORMULA ISOMITTED ISOWEEKNUM LAMBDA LET LOGNORM.DIST LOGNORM.INV MAKEARRAY MAP MAXIFS \
        MINIFS MODE.MULT MODE.SNGL MUNIT NEGBINOM.DIST NORM.DIST NORM.INV NORM.S.DIST NORM.S.INV \
        NUMBERVALUE PDURATION PERCENTOF PERCENTILE.EXC PERCENTILE.INC PERCENTRANK.EXC PERCENTRANK.INC \
        PERMUTATIONA PHI PIVOTBY POISSON.DIST QUARTILE.EXC QUARTILE.INC RANDARRAY RANK.AVG RANK.EQ \
        REDUCE REGEXEXTRACT REGEXREPLACE REGEXTEST RRI SCAN SEC SECH SEQUENCE SHEET SHEETS SINGLE SKEW.P \
        SORTBY STDEV.P STDEV.S SWITCH T.DIST T.DIST.2T T.DIST.RT T.INV T.INV.2T T.TEST TAKE \
        TEXTAFTER TEXTBEFORE TEXTJOIN TEXTSPLIT TOCOL TOROW TRANSLATE TRIMRANGE UNICHAR UNICODE UNIQUE \
        VALUETOTEXT VAR.P VAR.S VSTACK WEBSERVICE WEIBULL.DIST WRAPCOLS WRAPROWS XLOOKUP XMATCH XOR Z.TEST ";
    let name = name.to_ascii_uppercase();
    match name.as_str() {
        "FILTER" | "SORT" => Some("_xlfn._xlws."),
        _ if NEWER.split_whitespace().any(|n| n == name) => Some("_xlfn."),
        _ => None,
    }
}

fn number_at(values: &[Value], index: usize, default: f64) -> Res<f64> {
    match values.get(index) {
        None => Ok(default),
        Some(value) => to_number(value),
    }
}

/// A whole number argument, cut off toward zero.
fn whole_at(values: &[Value], index: usize, default: f64) -> Res<i64> {
    let value = number_at(values, index, default)?.trunc();
    if value.abs() > 1e15 {
        return Err(ErrorKind::Num.into());
    }
    Ok(value as i64)
}

fn is_missing(operands: &[Operand], index: usize) -> bool {
    matches!(operands.get(index), None | Some(Operand::Missing))
}

/// One number from an optional operand.
fn number_of(env: &Env<'_>, args: &[Operand], index: usize, default: f64) -> Res<f64> {
    if is_missing(args, index) {
        return Ok(default);
    }
    to_number(&env.single(&args[index])?)
}

fn places(operand: &Operand) -> Option<&[Place]> {
    match operand {
        Operand::Area(place) => Some(std::slice::from_ref(place)),
        Operand::Union(places) => Some(places),
        _ => None,
    }
}

/// Visits the values of an operand. The flag is true for a value typed right into the formula.
fn visit_values(
    env: &Env<'_>,
    operand: &Operand,
    mut visit: impl FnMut(&Value, bool) -> Res<()>,
) -> Res<()> {
    match operand {
        Operand::Value(value) => visit(value, true),
        Operand::Missing => visit(&Value::Empty, true),
        Operand::Array(array) => {
            env.spend(array.data.len() as u64)?;
            array.data.iter().try_for_each(|v| visit(v, false))
        }
        Operand::Area(_) | Operand::Union(_) => {
            for place in places(operand).unwrap_or_default() {
                env.visit(*place, |_, _, value| visit(value, false))?;
            }
            Ok(())
        }
        Operand::Lambda(_) => Err(ErrorKind::Value.into()),
    }
}

/// Visits numbers the way SUM does: text and true/false in cells do not count.
fn visit_numbers(
    env: &Env<'_>,
    args: &[Operand],
    mut visit: impl FnMut(f64) -> Res<()>,
) -> Res<()> {
    for arg in args {
        visit_values(env, arg, |value, typed| match value {
            Value::Number(v) => visit(*v),
            Value::Error(e) => Err((*e).into()),
            _ if typed => visit(to_number(value)?),
            _ => Ok(()),
        })?;
    }
    Ok(())
}

fn collect_numbers(env: &Env<'_>, args: &[Operand]) -> Res<Vec<f64>> {
    let mut numbers = Vec::new();
    visit_numbers(env, args, |v| {
        numbers.push(v);
        Ok(())
    })?;
    Ok(numbers)
}

/// Pairs of numbers from two operands of the same size, skipping pairs that are not both numbers.
fn collect_pairs(env: &Env<'_>, a: &Operand, b: &Operand) -> Res<Vec<(f64, f64)>> {
    let (a, b) = (env.array(a)?, env.array(b)?);
    if a.data.len() != b.data.len() {
        return Err(ErrorKind::Na.into());
    }
    let mut pairs = Vec::new();
    for (a, b) in a.data.iter().zip(&b.data) {
        match (a, b) {
            (Value::Error(e), _) | (_, Value::Error(e)) => return Err((*e).into()),
            (Value::Number(a), Value::Number(b)) => pairs.push((*a, *b)),
            _ => {}
        }
    }
    Ok(pairs)
}

/// Compares text with a pattern where `*` is any text, `?` is one character, and `~` takes the next
/// character as it is. Case does not matter.
#[derive(Debug, Clone)]
pub struct Pattern {
    parts: Vec<PatternPart>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum PatternPart {
    Any,
    One,
    Char(char),
}

impl Pattern {
    pub fn new(pattern: &str) -> Self {
        let mut parts = Vec::new();
        let lower = pattern.to_lowercase();
        let mut chars = lower.chars().peekable();
        while let Some(c) = chars.next() {
            parts.push(match c {
                '*' => PatternPart::Any,
                '?' => PatternPart::One,
                '~' if matches!(chars.peek(), Some('*' | '?' | '~')) => {
                    PatternPart::Char(chars.next().unwrap_or('~'))
                }
                c => PatternPart::Char(c),
            });
        }
        Self { parts }
    }

    fn has_wildcards(&self) -> bool {
        self.parts
            .iter()
            .any(|p| !matches!(p, PatternPart::Char(_)))
    }

    pub fn matches(&self, text: &str) -> bool {
        let text: Vec<char> = text.to_lowercase().chars().collect();
        self.match_length(&text, true).is_some()
    }

    /// How many characters at the start match, or all of them when `whole` is set.
    pub fn match_length(&self, text: &[char], whole: bool) -> Option<usize> {
        let (mut t, mut p) = (0, 0);
        let mut retry: Option<(usize, usize)> = None;
        loop {
            if p == self.parts.len() && (!whole || t == text.len()) {
                return Some(t);
            }
            let step = match self.parts.get(p) {
                Some(PatternPart::Any) => {
                    retry = Some((t, p));
                    p += 1;
                    continue;
                }
                Some(PatternPart::One) => t < text.len(),
                Some(PatternPart::Char(c)) => text.get(t) == Some(c),
                None => false,
            };
            if step {
                t += 1;
                p += 1;
            } else if let Some((from, any)) = retry.filter(|r| r.0 < text.len()) {
                retry = Some((from + 1, any));
                t = from + 1;
                p = any + 1;
            } else {
                return None;
            }
        }
    }
}

/// A condition such as `">=10"`, `"a*"`, or a plain value, as COUNTIF and its relatives read it.
pub struct Criteria {
    test: Test,
    value: Value,
    pattern: Option<Pattern>,
}

#[derive(Clone, Copy, PartialEq)]
enum Test {
    Equal,
    /// An equals sign with nothing after it, which only finds cells without content.
    Blank,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

impl Criteria {
    pub fn new(value: &Value) -> Self {
        let Value::Text(text) = value else {
            let value = match value {
                Value::Empty => Value::Number(0.0),
                other => other.clone(),
            };
            return Self {
                test: Test::Equal,
                value,
                pattern: None,
            };
        };
        let (test, rest) = [
            ("<=", Test::LessOrEqual),
            (">=", Test::GreaterOrEqual),
            ("<>", Test::NotEqual),
            ("<", Test::Less),
            (">", Test::Greater),
            ("=", Test::Equal),
        ]
        .into_iter()
        .find_map(|(sign, test)| Some((test, text.strip_prefix(sign)?)))
        .unwrap_or((Test::Equal, text));
        let test = if test == Test::Equal && rest.is_empty() && !text.is_empty() {
            Test::Blank
        } else {
            test
        };
        let value = if let Some(number) = text_to_number(rest) {
            Value::Number(number)
        } else if rest.eq_ignore_ascii_case("true") || rest.eq_ignore_ascii_case("false") {
            Value::Bool(rest.eq_ignore_ascii_case("true"))
        } else if let Some(error) = ErrorKind::parse(rest) {
            Value::Error(error)
        } else {
            Value::text(rest)
        };
        let pattern = matches!(value, Value::Text(_)).then(|| Pattern::new(rest));
        Self {
            test,
            value,
            pattern,
        }
    }

    /// Whether it looks for text, and not for a number, a logical value, or an error.
    pub fn is_text(&self) -> bool {
        self.pattern.is_some()
    }

    fn equals(&self, value: &Value) -> bool {
        match (&self.value, value) {
            (Value::Number(_), Value::Number(_)) | (Value::Bool(_), Value::Bool(_)) => {
                compare(&self.value, value).is_eq()
            }
            (Value::Number(wanted), Value::Text(text)) => text_to_number(text) == Some(*wanted),
            (Value::Text(wanted), Value::Empty) => wanted.is_empty(),
            (Value::Text(_), Value::Text(text)) => {
                self.pattern.as_ref().is_some_and(|p| p.matches(text))
            }
            (Value::Error(a), Value::Error(b)) => a == b,
            _ => false,
        }
    }

    pub fn matches(&self, value: &Value) -> bool {
        let ordered = |test: fn(std::cmp::Ordering) -> bool| {
            std::mem::discriminant(&self.value) == std::mem::discriminant(value)
                && test(compare(value, &self.value))
        };
        match self.test {
            Test::Equal => self.equals(value),
            Test::Blank => value.is_empty(),
            Test::NotEqual => !self.equals(value),
            Test::Less => ordered(std::cmp::Ordering::is_lt),
            Test::LessOrEqual => ordered(std::cmp::Ordering::is_le),
            Test::Greater => ordered(std::cmp::Ordering::is_gt),
            Test::GreaterOrEqual => ordered(std::cmp::Ordering::is_ge),
        }
    }
}

/// The positions, relative to each area, where every condition holds. The number counts further
/// matches in the empty space past the last stored cell, also past those of `values`.
fn matching(
    env: &Env<'_>,
    tests: &[(Place, Criteria)],
    values: Option<Place>,
) -> Res<(Vec<(u32, u32)>, u64)> {
    let (first, _) = &tests[0];
    let shape = |p: &Place| (p.area.rows(), p.area.cols());
    if tests.iter().any(|(p, _)| shape(p) != shape(first)) {
        return Err(ErrorKind::Value.into());
    }
    // Without a condition that needs content, empty cells can match as well.
    let needs_content = tests.iter().position(|(_, c)| !c.matches(&Value::Empty));
    let mut found: Vec<(u32, u32)> = Vec::new();
    let mut rest = 0;
    if let Some(at) = needs_content {
        let (place, criteria) = &tests[at];
        env.visit(*place, |row, col, value| {
            if criteria.matches(value) {
                found.push((row - place.area.top, col - place.area.left));
            }
            Ok(())
        })?;
    } else {
        let mut rows = 0;
        let mut cols = 0;
        for place in tests.iter().map(|t| t.0).chain(values) {
            if let Some(sheet) = env.book().sheets.get(place.sheet)
                && let Some(used) = sheet.stored_area().and_then(|a| a.intersect(place.area))
            {
                rows = rows.max(used.bottom - place.area.top + 1);
                cols = cols.max(used.right - place.area.left + 1);
            }
        }
        let seen = u64::from(rows) * u64::from(cols);
        env.spend(seen)?;
        rest = first.area.cells() - seen;
        found = (0..rows)
            .flat_map(|r| (0..cols).map(move |c| (r, c)))
            .collect();
    }
    for (i, (place, criteria)) in tests.iter().enumerate() {
        if needs_content == Some(i) {
            continue;
        }
        let mut failed = None;
        found.retain(|(r, c)| {
            if failed.is_some() {
                return false;
            }
            match env.cell(place.sheet, place.area.top + r, place.area.left + c) {
                Ok(value) => criteria.matches(&value),
                Err(stop) => {
                    failed = Some(stop);
                    false
                }
            }
        });
        if let Some(stop) = failed {
            return Err(stop);
        }
    }
    Ok((found, rest))
}

/// An operand that has to be an area.
fn area_arg(operand: &Operand) -> Res<Place> {
    match operand {
        Operand::Area(place) => Ok(*place),
        Operand::Value(Value::Error(e)) => Err((*e).into()),
        _ => Err(Stop::Unsupported(
            "a condition on something other than cells".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_match_like_excel_wildcards() {
        for (pattern, text, expected) in [
            ("a*c", "ABBC", true),
            ("a?c", "abc", true),
            ("a?c", "ac", false),
            ("*b*b", "abcb", true),
            ("what~?", "what?", true),
            ("what~?", "whats", false),
            ("", "", true),
            ("*", "", true),
        ] {
            assert_eq!(
                Pattern::new(pattern).matches(text),
                expected,
                "{pattern} {text}"
            );
        }
    }

    #[test]
    fn criteria_compare_by_type() {
        let test =
            |criteria: &str, value: Value| Criteria::new(&Value::text(criteria)).matches(&value);
        assert!(test(">5", Value::Number(6.0)));
        assert!(!test(">5", Value::text("6")));
        assert!(test("5", Value::text("5")));
        assert!(test("<>5", Value::Empty));
        assert!(test("=", Value::Empty) && !test("=", Value::text("")));
        assert!(test("", Value::text("")) && test("", Value::Empty));
        assert!(test("<>", Value::text("x")) && !test("<>", Value::Empty));
        assert!(test("true", Value::Bool(true)));
        assert!(test("b*", Value::text("Banana")));
    }
}
