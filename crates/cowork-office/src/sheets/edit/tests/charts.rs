//! Charts that are made from a block of cells, changed, and moved.

use super::*;
use crate::sheets::chart_data::range_of;
use crate::sheets::charts::{Chart, LegendPlace, PlotKind};
use crate::sheets::convert::edit_file;
use crate::sheets::layout::{Metrics, drawing_rect};

const PART: &str = "xl/charts/chart1.xml";
const DRAWING: &str = "xl/drawings/drawing1.xml";

fn with_chart() -> Vec<u8> {
    let bytes = edit(
        &budget(),
        json!([{"op": "add_chart", "sheet": "Budget", "type": "column", "range": "A1:C4", "title": "Costs", "at": "F2", "y_title": "Dollars", "number_format": "0.0"}]),
    )
    .bytes;
    check_package(&bytes);
    bytes
}

fn changed(bytes: &[u8], change: Json) -> Vec<u8> {
    let mut op = json!({"op": "change_chart", "sheet": "Budget", "name": "Chart 1"});
    op.as_object_mut()
        .unwrap()
        .extend(change.as_object().unwrap().clone());
    let bytes = edit(bytes, json!([op])).bytes;
    check_package(&bytes);
    bytes
}

fn chart(bytes: &[u8]) -> Chart {
    let book = read(bytes);
    match &book.sheets[0].drawings[0].kind {
        DrawingKind::Chart(chart) => (**chart).clone(),
        other => panic!("{other:?}"),
    }
}

fn range(bytes: &[u8]) -> Option<String> {
    range_of(&read(bytes), "Budget", &chart(bytes))
}

#[test]
fn a_block_of_cells_becomes_a_chart() {
    let bytes = with_chart();
    let own = chart(&bytes);
    let series = &own.plots[0].series;
    assert_eq!(series.len(), 2);
    assert_eq!(
        (series[0].name.as_str(), series[1].name.as_str()),
        ("Qty", "Price")
    );
    assert_eq!(series[0].categories, ["Desk", "Chair", "Lamp"]);
    assert_eq!(series[1].values, [Some(100.5), Some(50.0), Some(20.0)]);
    assert_eq!(range(&bytes).unwrap(), "A1:C4");

    // Parts of a block, from another sheet, and a formula's text of the same call.
    let bytes = edit(
        &budget(),
        json!([
            {"op": "set", "range": "Budget!D1", "value": "=\"To\"&\"tal\""},
            {"op": "add_chart", "sheet": "Notes", "type": "bar", "range": "Budget!A1:A4, D1:D4"}
        ]),
    )
    .bytes;
    let book = read(&bytes);
    let DrawingKind::Chart(own) = &book.sheets[1].drawings[0].kind else {
        panic!("no chart");
    };
    assert_eq!(own.plots[0].series[0].name, "Total");
    assert_eq!(
        range_of(&book, "Notes", own).unwrap(),
        "Budget!A1:A4, D1:D4"
    );

    for (range, expected) in [
        ("Budget!A1:A2, Notes!A1:A2", "on one sheet"),
        ("Budget!A1:A2, C1:C4", "same rows or the same columns"),
        ("Budget!J1:K4", "no values"),
    ] {
        let op = json!([{"op": "add_chart", "sheet": "Budget", "type": "line", "range": range}]);
        let error = try_edit(&budget(), op).err().unwrap();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn another_type_keeps_the_data_and_what_the_types_share() {
    let bytes = with_part(&with_chart(), PART, |xml| {
        xml.replacen(
            r#"<a:schemeClr val="accent2"/>"#,
            r#"<a:srgbClr val="123456"/>"#,
            1,
        )
        .replacen(
            "<c:majorTickMark val=\"none\"/>",
            "<c:majorTickMark val=\"cross\"/>",
            2,
        )
        .replace(
            "</c:chartSpace>",
            r#"<c:extLst><c:ext uri="{keep}"/></c:extLst></c:chartSpace>"#,
        )
    });
    for (kind, name) in [
        ("line", "lineChart"),
        ("area", "areaChart"),
        ("bar", "barChart"),
        ("pie", "pieChart"),
        ("scatter", "scatterChart"),
    ] {
        let new = changed(&bytes, json!({"type": kind}));
        let xml = text(&new, PART);
        assert!(xml.contains(&format!("<c:{name}>")), "{xml}");
        assert!(xml.contains(r#"<c:ext uri="{keep}"/>"#), "{xml}");
        let own = chart(&new);
        assert_eq!(
            (own.plots.len(), own.title.as_str()),
            (1, "Costs"),
            "{kind}"
        );
        let series = &own.plots[0].series;
        assert_eq!(series.len(), 2, "{kind}");
        assert_eq!(series[1].values_ref.as_deref(), Some("Budget!$C$2:$C$4"));
        assert_eq!(series[1].name_ref.as_deref(), Some("Budget!$C$1"));
        if kind != "pie" {
            assert_eq!(own.value_axis.title, "Dollars", "{kind}");
            assert_eq!(own.value_axis.format, "0.0", "{kind}");
            assert_eq!(series[1].color, Some([0x12, 0x34, 0x56]), "{kind}");
        }
        let has_own_axes = xml.contains(r#"<c:majorTickMark val="cross"/>"#);
        assert_eq!(has_own_axes, matches!(kind, "line" | "area"), "{kind}");
        let back = chart(&changed(&new, json!({"type": "column"})));
        assert!(matches!(back.plots[0].kind, PlotKind::Column(_)));
        assert_eq!(back.plots[0].series.len(), 2, "{kind}");
    }
    let error = try_edit(
        &bytes,
        json!([{"op": "change_chart", "sheet": "Budget", "name": "Chart 1", "type": "radar"}]),
    );
    assert!(error.err().unwrap().contains("no chart type"));
}

#[test]
fn other_data_goes_into_the_same_chart() {
    let bytes = with_part(&with_chart(), PART, |xml| {
        xml.replacen(
            r#"<a:schemeClr val="accent1"/>"#,
            r#"<a:srgbClr val="ABCDEF"/>"#,
            1,
        )
    });
    let more = changed(&bytes, json!({"range": "A1:D4"}));
    let own = chart(&more);
    let names: Vec<_> = own.plots[0]
        .series
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(names, ["Qty", "Price", "Total"]);
    assert_eq!(own.plots[0].series[0].color, Some([0xAB, 0xCD, 0xEF]));
    assert_eq!(range(&more).unwrap(), "A1:D4");
    let less = changed(
        &more,
        json!({"range": "=Budget!$A$1:$A$3,Budget!$D$1:$D$3"}),
    );
    let own = chart(&less);
    assert_eq!(own.plots[0].series.len(), 1);
    assert_eq!(own.plots[0].series[0].values, [Some(201.0), Some(200.0)]);
    assert_eq!(own.plots[0].series[0].color, Some([0xAB, 0xCD, 0xEF]));
    assert_eq!(range(&less).unwrap(), "A1:A3, D1:D3");
}

#[test]
fn a_title_changes_without_its_look() {
    let bytes = with_part(&with_chart(), PART, |xml| {
        xml.replacen("sz=\"1400\"", "sz=\"2200\"", 1)
    });
    let renamed = changed(&bytes, json!({"title": "A <new> title"}));
    let xml = text(&renamed, PART);
    assert_eq!(chart(&renamed).title, "A <new> title");
    assert!(xml.contains("sz=\"2200\""), "{xml}");
    let bare = changed(&renamed, json!({"title": null}));
    assert_eq!(chart(&bare).title, "");
    assert!(text(&bare, PART).contains(r#"<c:autoTitleDeleted val="1"/>"#));
    assert_eq!(
        chart(&changed(&bare, json!({"title": "Again"}))).title,
        "Again"
    );
}

#[test]
fn a_chart_with_several_types_takes_a_new_one_only_as_a_whole() {
    let bytes = with_part(&with_chart(), PART, |xml| {
        let start = xml.find("<c:barChart>").unwrap();
        let end = xml.find("</c:barChart>").unwrap() + "</c:barChart>".len();
        let line = xml[start..end].replace("barChart", "lineChart");
        format!("{}{line}{}", &xml[..end], &xml[end..])
    });
    let op = |change: Json| {
        let mut op = json!({"op": "change_chart", "sheet": "Budget", "name": "Chart 1"});
        op.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        json!([op])
    };
    let error = try_edit(&bytes, op(json!({"range": "A1:B4"})))
        .err()
        .unwrap();
    assert!(error.contains("several types"), "{error}");
    let new = edit(&bytes, op(json!({"range": "A1:B4", "type": "line"}))).bytes;
    assert_eq!(chart(&new).plots.len(), 1);
    assert_eq!(
        chart(&edit(&bytes, op(json!({"title": "Both"}))).bytes)
            .plots
            .len(),
        2
    );
}

fn rect(bytes: &[u8], index: usize) -> [i64; 4] {
    let book = read(bytes);
    let sheet = &book.sheets[0];
    let metrics = Metrics::new(&book, sheet);
    let (x, y, w, h) = drawing_rect(&metrics, &sheet.drawings[index].anchor);
    [x, y, w, h].map(|v| v.round() as i64)
}

fn placed(bytes: &[u8], place: Json) -> Vec<u8> {
    let mut op = json!({"op": "place_drawing", "sheet": "Budget", "name": "Chart 1"});
    op.as_object_mut()
        .unwrap()
        .extend(place.as_object().unwrap().clone());
    edit(bytes, json!([op])).bytes
}

#[test]
fn drawings_move_and_change_their_size_whatever_holds_them() {
    let one = with_chart();
    let two = with_part(&one, DRAWING, |xml| {
        let start = xml.find("<xdr:ext ").unwrap();
        let end = start + xml[start..].find("/>").unwrap() + 2;
        let to = "<xdr:to><xdr:col>10</xdr:col><xdr:colOff>12700</xdr:colOff><xdr:row>15</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to>";
        format!("{}{to}{}", &xml[..start], &xml[end..]).replace("oneCellAnchor", "twoCellAnchor")
    });
    let fixed = with_part(&one, DRAWING, |xml| {
        let start = xml.find("<xdr:from>").unwrap();
        let end = xml.find("</xdr:from>").unwrap() + "</xdr:from>".len();
        format!(
            "{}<xdr:pos x=\"127000\" y=\"127000\"/>{}",
            &xml[..start],
            &xml[end..]
        )
        .replace("oneCellAnchor", "absoluteAnchor")
    });
    for bytes in [one, two, fixed] {
        let before = rect(&bytes, 0);
        let moved = placed(&bytes, json!({"at": "C5", "dx": 10, "dy": 4.5}));
        let now = rect(&moved, 0);
        assert_eq!(now[2..], before[2..]);
        let book = read(&moved);
        let metrics = Metrics::new(&book, &book.sheets[0]);
        let place = (metrics.x(2) + 10.0, metrics.y(4) + 4.5);
        assert_eq!(now[..2], [place.0.round() as i64, place.1.round() as i64]);
        let sized = placed(&moved, json!({"width": 300, "height": 200}));
        assert_eq!(rect(&sized, 0), [now[0], now[1], 300, 200]);
        let old = text(&bytes, DRAWING);
        let new = text(&sized, DRAWING);
        let tail = |xml: &str| xml[xml.find("<xdr:graphicFrame").unwrap()..].to_owned();
        assert_eq!(tail(&old), tail(&new));
    }
}

#[test]
fn drawings_of_the_same_name_are_told_apart() {
    let bytes = with_part(
        &edit(
            &with_chart(),
            json!([{"op": "add_chart", "sheet": "Budget", "type": "pie", "range": "A1:B4", "at": "F30"}]),
        )
        .bytes,
        DRAWING,
        |xml| xml.replace("Chart 2", "Chart 1"),
    );
    let first = rect(&bytes, 0);
    let bytes = placed(&bytes, json!({"nth": 2, "at": "A1"}));
    assert_eq!(
        (rect(&bytes, 0), rect(&bytes, 1)[..2].to_vec()),
        (first, vec![0, 0])
    );
    let error = try_edit(
        &bytes,
        json!([{"op": "delete_drawing", "sheet": "Budget", "name": "Chart 1", "nth": 3}]),
    );
    assert!(error.err().unwrap().contains("has 2 of the name"));
    let bytes = edit(
        &bytes,
        json!([{"op": "delete_drawing", "sheet": "Budget", "name": "Chart 1", "nth": 2}]),
    )
    .bytes;
    check_package(&bytes);
    assert_eq!(rect(&bytes, 0), first);
    assert_eq!(read(&bytes).sheets[0].drawings.len(), 1);
}

#[test]
fn the_look_of_a_chart_changes_and_the_rest_stays() {
    let bytes = with_part(&with_chart(), PART, |xml| {
        xml.replacen("<c:gapWidth", "<c:gapWidth o=\"1\"", 1)
            .replacen(
                "<c:legendPos val=\"b\"/>",
                "<c:legendPos val=\"b\"/><c:layout><c:manualLayout/></c:layout>",
                1,
            )
    });
    let new = changed(
        &bytes,
        json!({"legend": "right", "x_title": "Item", "y_title": "Cost", "labels": true, "number_format": "#,##0", "colors": [null, "#FF8000"]}),
    );
    let own = chart(&new);
    assert_eq!(own.legend, Some(LegendPlace::Right));
    assert_eq!(
        (
            own.category_axis.title.as_str(),
            own.value_axis.title.as_str()
        ),
        ("Item", "Cost")
    );
    assert_eq!(own.value_axis.format, "#,##0");
    assert_eq!(own.title, "Costs");
    let [first, second] = own.plots[0].series.as_slice() else {
        panic!("series");
    };
    assert!(first.labels && second.labels);
    assert_eq!(first.color, chart(&bytes).plots[0].series[0].color);
    assert_eq!(second.color, Some([255, 128, 0]));
    let xml = text(&new, PART);
    assert!(
        xml.contains("<c:gapWidth o=\"1\"") && !xml.contains("manualLayout"),
        "{xml}"
    );
    // The upright title of the value axis is still upright.
    assert_eq!(xml.matches("rot=\"-5400000\"").count(), 1);

    let plain = changed(
        &new,
        json!({"legend": "none", "x_title": null, "y_title": null, "labels": false, "number_format": null}),
    );
    let own = chart(&plain);
    assert_eq!(
        (
            own.legend,
            own.category_axis.title.as_str(),
            own.value_axis.title.as_str()
        ),
        (None, "", "")
    );
    assert!(!own.plots[0].series[0].labels);
    assert_eq!(own.value_axis.format, "");
    assert_eq!(own.plots[0].series[1].color, Some([255, 128, 0]));

    // The settings have to fit the chart.
    for (change, expected) in [
        (
            json!({"colors": ["#FF0000", null, "#00FF00"]}),
            "more colors",
        ),
        (json!({"colors": ["red-ish"]}), "not a color"),
        (json!({"legend": "above"}), "none, top"),
        (json!({"type": "pie", "x_title": "Item"}), "no axes"),
        (json!({}), "Say what to change"),
    ] {
        let mut op = json!({"op": "change_chart", "sheet": "Budget", "name": "Chart 1"});
        op.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let error = try_edit(&bytes, json!([op])).err().unwrap();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn every_type_takes_colors_and_labels() {
    for kind in ["column", "bar", "line", "area", "scatter"] {
        let bytes = changed(
            &with_chart(),
            json!({"type": kind, "x_title": "Across", "y_title": "Up"}),
        );
        let own = chart(&changed(
            &bytes,
            json!({"colors": ["#112233"], "labels": true}),
        ));
        let first = &own.plots[0].series[0];
        assert_eq!(
            (first.color, first.labels),
            (Some([17, 34, 51]), true),
            "{kind}"
        );
        assert_eq!(
            (
                own.category_axis.title.as_str(),
                own.value_axis.title.as_str()
            ),
            ("Across", "Up"),
            "{kind}"
        );
        // Both titles come along to another type.
        let own = chart(&changed(&bytes, json!({"type": "bar"})));
        assert_eq!(
            (
                own.category_axis.title.as_str(),
                own.value_axis.title.as_str()
            ),
            ("Across", "Up"),
            "{kind}"
        );
    }
    for kind in ["pie", "doughnut"] {
        let bytes = changed(&with_chart(), json!({"type": kind, "range": "A1:B4"}));
        let bytes = with_part(&bytes, PART, |xml| {
            let (start, end) = (xml.find("<c:dPt>").unwrap(), xml.rfind("</c:dPt>").unwrap());
            format!("{}{}", &xml[..start], &xml[end + "</c:dPt>".len()..])
        });
        let new = changed(
            &bytes,
            json!({"colors": [null, null, "#112233"], "labels": true}),
        );
        let new = changed(&new, json!({"colors": ["#445566"]}));
        let own = chart(&new);
        let first = &own.plots[0].series[0];
        assert_eq!(
            first.point_colors,
            [(0, [68, 85, 102]), (2, [17, 34, 51])],
            "{kind}"
        );
        assert!(first.percent_labels, "{kind}");
    }
}

fn formatted(bytes: &[u8], changes: Json) -> Vec<u8> {
    let ops = changes.as_array().unwrap().iter().map(|change| {
        let mut op = json!({"op": "format_chart", "sheet": "Budget", "name": "Chart 1"});
        op.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        op
    });
    let bytes = edit(bytes, ops.collect()).bytes;
    check_package(&bytes);
    bytes
}

#[test]
fn each_part_of_a_chart_takes_its_own_look() {
    let bytes = formatted(
        &with_chart(),
        json!([
            {"part": "y_axis", "min": 1, "max": 100, "log": 10, "tick_labels": "none", "crosses": "min"},
            {"part": "x_axis", "reversed": true, "rotation": 45, "font": {"size": 8, "bold": true}},
            {"part": "y_gridlines", "line": "#00B050", "line_width": 1.5, "dash": "dash"},
            {"part": "series", "series": 2, "type": "line", "axis": "second", "smooth": true, "marker": "diamond"},
            {"part": "series", "add": true, "text": "Goal", "values": [5, 6, 7]},
            {"part": "labels", "series": 1, "show": ["value"], "position": "outside_end"},
            {"part": "trendline", "series": 1, "add": true, "type": "moving_average", "period": 2},
            {"part": "group", "series": 1, "gap": 40, "overlap": 10},
            {"part": "chart", "style": 12, "blanks": "span", "hidden_cells": true},
        ]),
    );
    let own = chart(&bytes);
    let axis = &own.value_axis;
    assert_eq!(
        (axis.min, axis.max, axis.log),
        (Some(1.0), Some(100.0), Some(10.0))
    );
    assert!(axis.bare && axis.gridlines && own.category_axis.reversed);
    let shown: Vec<_> = own
        .plots
        .iter()
        .map(|p| (p.series.len(), p.secondary))
        .collect();
    assert_eq!(shown, [(2, false), (1, true)]);
    assert_eq!(
        (own.plots[0].gap, own.plots[0].series[0].labels),
        (40.0, true)
    );
    assert_eq!(own.plots[0].series[1].name, "Goal");
    assert!(own.plots[1].series[0].smooth);
    assert_eq!(own.missing, ["trendlines"]);
    // Taken back, nothing of it is left.
    let bytes = formatted(
        &bytes,
        json!([
            {"part": "y_axis", "min": null, "max": null, "log": null, "gridlines": false},
            {"part": "trendline", "series": 1, "delete": true},
            {"part": "labels", "series": 1, "delete": true},
            {"part": "series", "series": 3, "delete": true},
        ]),
    );
    let own = chart(&bytes);
    let axis = &own.value_axis;
    assert_eq!(
        (axis.min, axis.max, axis.log, axis.gridlines),
        (None, None, None, false)
    );
    assert!(own.missing.is_empty() && !own.plots[0].series[0].labels);
    assert_eq!(own.plots.iter().map(|p| p.series.len()).sum::<usize>(), 2);
}

#[test]
fn settings_that_a_part_does_not_have_are_refused() {
    for (change, message) in [
        (
            json!({"part": "title", "min": 3}),
            "does not have all of these",
        ),
        (json!({"part": "roof"}), "has no part \"roof\""),
        (json!({"part": "series", "series": 9}), "not a number 9"),
        (
            json!({"part": "second_y_axis", "min": 0}),
            "does not have this axis",
        ),
        (
            json!({"part": "labels", "series": 1, "position": "left"}),
            "cannot be there",
        ),
        (
            json!({"part": "chart", "blanks": "hole"}),
            "gap, zero, or span",
        ),
    ] {
        let mut op = json!({"op": "format_chart", "sheet": "Budget", "name": "Chart 1"});
        op.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let ops = parse_ops(&json!([op])).unwrap();
        let error = edit_file(&with_chart(), "a.xlsx", "a.xlsx", &ops, None);
        let error = error.err().unwrap_or_default();
        assert!(error.contains(message), "{change}: {error}");
    }
}
