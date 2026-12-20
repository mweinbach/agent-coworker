//! Native interactive chart specification shared between inline GenUI blocks and clients.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Line,
    #[default]
    Bar,
    #[serde(
        rename = "horizontal",
        alias = "hbar",
        alias = "horizontalBar",
        alias = "horizontal_bar",
        alias = "horizontal-bar"
    )]
    HorizontalBar,
    Area,
    #[serde(
        rename = "stacked",
        alias = "stackedBar",
        alias = "stacked_bar",
        alias = "stacked-bar"
    )]
    Stacked,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Series {
    pub name: String,
    pub values: Vec<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Chart {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default)]
    pub unit: String,
    pub labels: Vec<String>,
    pub series: Vec<Series>,
    #[serde(default)]
    pub target: Option<f64>,
}

impl Chart {
    pub fn validate(&self) -> Result<(), String> {
        let label = |s: &str, n| {
            !s.trim().is_empty() && s.chars().count() <= n && !s.contains(char::is_control)
        };
        if (!self.title.is_empty() && !label(&self.title, 100))
            || (!self.unit.is_empty() && !label(&self.unit, 16))
        {
            return Err(
                "Use a chart title of 1–100 characters and an optional unit of up to 16 characters"
                    .into(),
            );
        }
        if !(1..=100).contains(&self.labels.len()) || self.labels.iter().any(|s| !label(s, 40)) {
            return Err("Provide 1–100 nonempty labels of up to 40 characters".into());
        }
        if !(1..=6).contains(&self.series.len())
            || self
                .series
                .iter()
                .any(|s| !label(&s.name, 32) || s.values.len() != self.labels.len())
        {
            return Err("Provide 1–6 named series (up to 32 characters each), each with one value per label".into());
        }
        if self.values().any(|v| !v.is_finite() || v.abs() > 1e12) {
            return Err("Use finite values and target within ±1 trillion".into());
        }
        Ok(())
    }

    fn values(&self) -> impl Iterator<Item = f64> + '_ {
        self.series
            .iter()
            .flat_map(|s| s.values.iter().copied())
            .chain(self.target)
    }

    // Keep a stable zero baseline and scale while comparing subsets.
    pub fn bounds(&self) -> (f64, f64) {
        let (lo, hi) = self
            .values()
            .fold((0f64, 0f64), |(lo, hi), v| (lo.min(v), hi.max(v)));
        if lo == hi {
            return (0., 1.);
        }
        // Pick the smallest readable interval that covers both sides of zero
        // with four divisions. A 39-order peak should land just under 40.
        let magnitude = 10f64.powf(((hi - lo) / 4.).log10().floor().max(-300.));
        for factor in [
            1., 1.25, 1.5, 2., 2.5, 3., 4., 5., 6., 7.5, 8., 10., 12.5, 15., 20.,
        ] {
            let step = magnitude * factor;
            let below = (-lo / step).ceil();
            let above = (hi / step).ceil();
            if below + above <= 4. {
                let split = if hi == 0. { 4. } else { below };
                return (-split * step, (4. - split) * step);
            }
        }
        (lo, hi)
    }
}

pub fn tick(v: f64) -> String {
    if v == 0. {
        return "0".into();
    }
    if v.abs() < 0.001 || v.abs() >= 1e9 {
        return format!("{v:.2e}");
    }
    let (scale, unit) = if v.abs() >= 1e6 {
        (1e6, "M")
    } else if v.abs() >= 1e3 {
        (1e3, "k")
    } else {
        (1., "")
    };
    let digits = if v.abs() < 1. { 5 } else { 2 };
    let formatted = format!("{:.*}", digits, v / scale);
    format!(
        "{}{unit}",
        formatted.trim_end_matches('0').trim_end_matches('.')
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chart_allows_omitted_title_and_horizontal_bar_aliases() {
        for alias in [
            "horizontal",
            "hbar",
            "horizontalBar",
            "horizontal_bar",
            "horizontal-bar",
        ] {
            let raw = format!(
                r#"{{"kind":"{alias}","labels":["A","B"],"series":[{{"name":"S","values":[1,2]}}]}}"#
            );
            let chart: Chart = serde_json::from_str(&raw).expect(alias);
            assert_eq!(chart.title, "");
            assert_eq!(chart.kind, Kind::HorizontalBar);
            assert!(chart.validate().is_ok(), "{alias}: {:?}", chart.validate());
        }
        let whitespace_title: Chart = serde_json::from_str(
            r#"{"title":"   ","labels":["A"],"series":[{"name":"S","values":[1]}]}"#,
        )
        .unwrap();
        assert!(whitespace_title.validate().is_err());

        for (raw_kind, expected) in [
            ("area", Kind::Area),
            ("stacked", Kind::Stacked),
            ("stackedBar", Kind::Stacked),
            ("stacked_bar", Kind::Stacked),
            ("stacked-bar", Kind::Stacked),
        ] {
            let raw = format!(
                r#"{{"kind":"{raw_kind}","labels":["A","B"],"series":[{{"name":"S","values":[1,2]}}]}}"#
            );
            let chart: Chart = serde_json::from_str(&raw).expect(raw_kind);
            assert_eq!(chart.kind, expected);
            assert!(chart.validate().is_ok());
        }
    }
}
