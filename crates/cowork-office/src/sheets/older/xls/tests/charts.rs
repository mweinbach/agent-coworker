use super::super::convert;
use super::build::*;
use super::{sheet, table, usual_formats};
use crate::sheets::older::tests::{count, find, part_of};
use crate::sheets::xml::Element;

/// A way to draw series, the element that it becomes, and whether its series have lines.
fn kinds() -> Vec<(Vec<Vec<u8>>, &'static str)> {
    let view = data()
        .u16(&[20, 15, 30, 100, 100, 150, 0x0014])
        .record(0x103A);
    let split = data()
        .u8(&[2, 0])
        .u16(&[0, 2, 0, 75, 100])
        .f64(&[0.0])
        .u16(&[0])
        .record(0x1061);
    let line = |id: u16| {
        let look = data().u32(&[0]).u16(&[0, 0, 0, 8]).record(0x1007);
        [data().u16(&[id]).record(0x101C), look].concat()
    };
    let bar = |flags: u16| data().u16(&[0xFF9C, 50, flags]).record(0x1017);
    vec![
        (vec![bar(3)], "barChart"),
        (vec![bar(0), view.clone()], "bar3DChart"),
        (vec![data().u16(&[1]).record(0x1018), line(1)], "lineChart"),
        (
            vec![data().u16(&[0]).record(0x1018), view.clone()],
            "line3DChart",
        ),
        (vec![data().u16(&[45, 0, 2]).record(0x1019)], "pieChart"),
        (
            vec![data().u16(&[0, 0, 0]).record(0x1019), view.clone()],
            "pie3DChart",
        ),
        (
            vec![data().u16(&[0, 60, 0]).record(0x1019)],
            "doughnutChart",
        ),
        (vec![split], "ofPieChart"),
        (vec![data().u16(&[2]).record(0x101A)], "areaChart"),
        (
            vec![data().u16(&[0]).record(0x101A), view.clone()],
            "area3DChart",
        ),
        (
            vec![data().u16(&[100, 1, 0]).record(0x101B)],
            "scatterChart",
        ),
        (vec![data().u16(&[100, 1, 1]).record(0x101B)], "bubbleChart"),
        (vec![data().u16(&[0, 0]).record(0x103E)], "radarChart"),
        (vec![data().u16(&[1]).record(0x103F)], "surfaceChart"),
        (
            vec![data().u16(&[1]).record(0x103F), view],
            "surface3DChart",
        ),
    ]
}

/// The first line of a trend, and a bar for errors above the values.
fn additions() -> Vec<Vec<u8>> {
    let own = |more: Vec<u8>| {
        let head = data().u16(&[1, 1, 0, 0, 1, 0]).record(0x1003);
        let parent = data().u16(&[1]).record(0x104A);
        part(head, &[source(1, None), parent, more])
    };
    let trend = data()
        .u8(&[0, 1])
        .f64(&[f64::NAN])
        .u8(&[1, 1])
        .f64(&[2.0, 0.0])
        .record(0x104B);
    let error = data()
        .u8(&[3, 1, 1, 1])
        .f64(&[5.0])
        .u16(&[1])
        .record(0x105B);
    vec![own(trend), own(error)]
}

fn chart_of(kind: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    let mut inner = vec![
        series("Weight", 1, (1, 3), &[]),
        series("Again", 1, (1, 3), &[]),
    ];
    inner.extend(additions());
    inner.push(axes(kind));
    let values: Vec<_> = (0..3)
        .map(|i| number(i, 0, 0, f64::from(i) + 1.0))
        .collect();
    chart(&inner, &values)
}

pub fn every_kind() -> Vec<u8> {
    let mut sheets = vec![sheet(table())];
    for (kind, name) in kinds() {
        sheets.push(SheetPart {
            name,
            kind: 2,
            records: chart_of(kind),
        });
    }
    workbook(0x600, &usual_formats(), &super::own_links(), &sheets)
}

fn chart_number(file: &[u8], number: usize) -> Element {
    part_of(file, &format!("xl/charts/chart{number}.xml"))
}

#[test]
fn every_kind_of_chart_has_its_element() {
    let new = convert(&every_kind(), true).unwrap();
    assert_eq!(new.notes, Vec::<String>::new());
    for (i, (_, name)) in kinds().iter().enumerate() {
        let chart = chart_number(&new.bytes, i + 1);
        let group = find(&chart, &format!("c:{name}"));
        assert_eq!(count(&group, "c:ser"), 2, "{name}");
        let axes = group.all("axId").count();
        let known = ["catAx", "valAx", "serAx", "dateAx"]
            .iter()
            .map(|n| count(&chart, &format!("c:{n}")))
            .sum::<usize>();
        assert_eq!(axes, known, "{name}");
        assert_eq!(
            known == 0,
            name.contains("ie") || name.contains("dough"),
            "{name}"
        );
    }
}

#[test]
fn series_keep_their_values_trends_and_errors() {
    let new = convert(&every_kind(), true).unwrap();
    let chart = chart_number(&new.bytes, 1);
    let first = find(&chart, "c:ser");
    let value = |name: &str| find(&first, name).attr("val").map(|v| v.to_string());
    assert_eq!(value("c:trendlineType").as_deref(), Some("linear"));
    assert_eq!(value("c:forward").as_deref(), Some("2"));
    assert_eq!(value("c:errBarType").as_deref(), Some("plus"));
    assert_eq!(value("c:errValType").as_deref(), Some("percentage"));
    let values = first.child("val").unwrap();
    assert_eq!(find(values, "c:f").text(), "Data!$B$2:$B$4");
    assert_eq!(count(values, "c:pt"), 3);
    // The bars lie on their side, one on the other.
    let group = find(&chart, "c:barChart");
    let of_group = |name: &str| group.child(name).unwrap().attr("val").unwrap().to_string();
    assert_eq!(of_group("barDir"), "bar");
    assert_eq!(of_group("grouping"), "stacked");
    assert_eq!(of_group("overlap"), "100");
}
