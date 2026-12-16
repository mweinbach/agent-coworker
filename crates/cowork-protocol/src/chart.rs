//! Interactive visualization data. The desktop only reads this inert payload,
//! never the surrounding markup or scripts of the portable document.
use serde::{Deserialize, Serialize};

pub const DATA_START: &str = r#"<script id="cowork-chart" type="application/json">"#;
pub const DATA_END: &str = "</script>";

pub fn path(id: &str) -> Option<String> {
    super::visualization_path(id).map(|_| format!("visualizations/{id}.html"))
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Line,
    Bar,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Series {
    pub name: String,
    pub values: Vec<f64>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Chart {
    pub title: String,
    pub kind: Kind,
    #[serde(default)]
    pub unit: String,
    pub labels: Vec<String>,
    pub series: Vec<Series>,
    pub target: Option<f64>,
}

impl Chart {
    pub fn validate(&self) -> Result<(), String> {
        let label = |s: &str, n| {
            !s.trim().is_empty() && s.chars().count() <= n && !s.contains(char::is_control)
        };
        if !label(&self.title, 100) || (!self.unit.is_empty() && !label(&self.unit, 16)) {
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

    pub fn data_element(&self) -> String {
        let json = serde_json::to_string(self)
            .expect("serializable chart")
            .replace('&', "\\u0026")
            .replace('<', "\\u003c")
            .replace('>', "\\u003e");
        format!("{DATA_START}{json}{DATA_END}")
    }

    pub fn from_document(bytes: &[u8]) -> Option<Self> {
        let (_, rest) = std::str::from_utf8(bytes).ok()?.split_once(DATA_START)?;
        let (json, _) = rest.split_once(DATA_END)?;
        let chart: Self = serde_json::from_str(json).ok()?;
        chart.validate().ok()?;
        Some(chart)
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
