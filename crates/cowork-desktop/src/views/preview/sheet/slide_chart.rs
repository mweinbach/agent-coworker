//! A chart of a sheet as the operation that makes the same chart on a slide.

use cowork_office::sheets::charts::{Chart, LegendPlace, PlotKind, Series, Stacking};
use cowork_office::sheets::layout::resolve_chart;
use cowork_office::sheets::model::Workbook;
use serde_json::{Value, json};

/// None for charts that a slide can only show as a picture.
pub(super) fn for_slide(chart: &Chart, book: &Workbook) -> Option<Value> {
    let chart = resolve_chart(chart, book);
    let [plot] = chart.plots.as_slice() else {
        return None;
    };
    if !chart.missing.is_empty() {
        return None;
    }
    let (kind, stacking) = match plot.kind {
        PlotKind::Column(stacking) => ("column", stacking),
        PlotKind::Bar(stacking) => ("bar", stacking),
        PlotKind::Line(stacking) => ("line", stacking),
        PlotKind::Area(stacking) => ("area", stacking),
        PlotKind::Pie(hole) => (if hole > 0.0 { "doughnut" } else { "pie" }, Stacking::None),
        PlotKind::Scatter(_) => ("scatter", Stacking::None),
    };
    let is_scatter = kind == "scatter";
    let series: Vec<Value> = plot
        .series
        .iter()
        .map(|series| one_series(series, is_scatter))
        .collect();
    let first = plot.series.first()?;
    let mut op = json!({
        "op": "add_chart",
        "type": kind,
        "series": series,
        "stacked": match stacking {
            Stacking::None => "none",
            Stacking::Stacked => "stacked",
            Stacking::Percent => "percent",
        },
        "legend": match chart.legend {
            None => "none",
            Some(LegendPlace::Top) => "top",
            Some(LegendPlace::Bottom) => "bottom",
            Some(LegendPlace::Left) => "left",
            Some(LegendPlace::Right) => "right",
        },
        "data_labels": plot.series.iter().any(|s| s.labels),
    });
    if !is_scatter && first.categories.len() == first.values.len() {
        op["categories"] = json!(first.categories);
    }
    let format = match chart.value_axis.format.as_str() {
        "" => &first.format,
        own => own,
    };
    for (name, text) in [
        ("title", &*chart.title),
        ("x_title", &chart.category_axis.title),
        ("y_title", &chart.value_axis.title),
        ("number_format", format),
    ] {
        if !text.trim().is_empty() {
            op[name] = json!(text);
        }
    }
    Some(op)
}

fn one_series(series: &Series, is_scatter: bool) -> Value {
    let mut out = json!({ "values": series.values });
    if !series.name.trim().is_empty() {
        out["name"] = json!(series.name);
    }
    if let Some([r, g, b]) = series.color {
        out["color"] = json!(format!("#{r:02X}{g:02X}{b:02X}"));
    }
    if is_scatter {
        // Points without a place of their own are counted from 1.
        let xs = (0..series.values.len()).map(|i| series.xs.get(i).copied().flatten());
        let xs = xs.enumerate().map(|(i, x)| x.unwrap_or(i as f64 + 1.0));
        out["x"] = json!(xs.collect::<Vec<f64>>());
    }
    out
}
