use cowork_protocol::chart::{Chart, Kind};
use std::fmt::Write;

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn short(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return escape(s);
    }
    format!("{}…", escape(&s.chars().take(max - 1).collect::<String>()))
}

/// A static snapshot for the model and the initial, script-free document frame.
/// Only validated numbers, escaped text and our own drawing instructions enter the SVG.
pub(super) fn render(c: Chart) -> Result<(Vec<u8>, Vec<u8>), String> {
    c.validate()?;
    let colors = [
        "#2563eb", "#0d9488", "#d97706", "#9333ea", "#dc496c", "#64748b",
    ];
    let (lo, hi) = c.bounds();
    let y = |v: f64| 310. - (v - lo) / (hi - lo) * 220.;
    let step = 608. / c.labels.len() as f64;
    let x = |i: usize| 88. + (i as f64 + 0.5) * step;
    let mut svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="1440" height="700" viewBox="0 0 720 350"><rect width="720" height="350" fill="#ffffff"/><g font-family="sans-serif" font-size="12" fill="#475569"><text x="20" y="27" font-weight="bold" font-size="16" fill="#0f172a">{}</text>"##,
        short(&c.title, 54)
    );
    write!(
        svg,
        r#"<text x="696" y="27" text-anchor="end">{}</text>"#,
        escape(&c.unit)
    )
    .unwrap();
    for (j, s) in c.series.iter().enumerate() {
        let left = 20 + j * (680 / c.series.len());
        write!(svg,r#"<rect x="{left}" y="47" width="10" height="10" rx="2" fill="{}"/><text x="{}" y="57">{}</text>"#,colors[j],left+15,short(&s.name,80/c.series.len())).unwrap();
    }
    for i in 0..=4 {
        let v = lo + (hi - lo) * i as f64 / 4.;
        let py = y(v);
        let tick = cowork_protocol::chart::tick(v);
        write!(svg,r##"<path d="M88 {py}H696" stroke="#e2e8f0"/><text x="78" y="{}" text-anchor="end">{tick}</text>"##,py+4.).unwrap();
    }
    for (i, label) in c
        .labels
        .iter()
        .enumerate()
        .step_by(c.labels.len().div_ceil(8))
    {
        write!(
            svg,
            r#"<text x="{}" y="334" text-anchor="middle">{}</text>"#,
            x(i),
            short(label, 8)
        )
        .unwrap();
    }
    let bar = step * 0.72 / c.series.len() as f64;
    for (j, s) in c.series.iter().enumerate() {
        let color = colors[j];
        write!(svg, r#"<g id="series-{j}" fill="{color}">"#).unwrap();
        let mut path = String::new();
        for (i, &v) in s.values.iter().enumerate() {
            let (px, py) = (x(i), y(v));
            if c.kind == Kind::Bar {
                write!(
                    svg,
                    r#"<rect x="{:.3}" y="{:.3}" width="{:.3}" height="{:.3}" rx="2"/>"#,
                    px - step * 0.36 + bar * j as f64,
                    py.min(y(0.)),
                    bar * 0.92,
                    (py - y(0.)).abs()
                )
                .unwrap();
            } else {
                write!(path, "{}{px:.3} {py:.3}", if i == 0 { 'M' } else { 'L' }).unwrap();
                write!(svg, r#"<circle cx="{px:.3}" cy="{py:.3}" r="3"/>"#).unwrap();
            }
        }
        if !path.is_empty() {
            write!(
                svg,
                r#"<path d="{path}" stroke="{color}" stroke-width="2.5" fill="none"/>"#
            )
            .unwrap();
        }
        svg.push_str("</g>");
    }
    if let Some(target) = c.target {
        write!(svg,r##"<path d="M88 {}H696" stroke="#64748b" stroke-width="1.5" stroke-dasharray="5 4"/>"##,y(target)).unwrap();
    }
    svg.push_str("</g></svg>");
    let png = super::render::render(&svg)?;
    let html = format!(
        r#"<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>{}</title>{}<main>{svg}</main>{}"#,
        escape(&c.title),
        c.data_element(),
        include_str!("chart.html")
    );
    Ok((html.into_bytes(), png))
}
