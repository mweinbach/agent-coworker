//! Changing how a chart looks by hand.

use cowork_office::sheets::charts::LegendPlace;

use super::*;

const LOOK: &str = "sheet-chart-look";

fn charted(kind: &str) -> Rt {
    let mut rt = plan();
    edit(
        &mut rt,
        json!({"op": "add_chart", "sheet": "Data", "type": kind, "range": "A1:C4", "at": "E2", "width": 200, "height": 120}),
    );
    press_on(&mut rt, "sheet-drawing-0-0");
    press_on(&mut rt, LOOK);
    settle(&mut rt);
    rt
}

fn undone(rt: &mut Rt) {
    rt.update(|s, _| undo(s));
    settle(rt);
}

#[test]
fn a_chart_gets_axis_titles_labels_and_a_legend() {
    let mut rt = charted("column");
    let before = chart(&rt);
    write_over(&mut rt, "sheet-chart-x-title", "Month");
    write_over(&mut rt, "sheet-chart-y-title", "Cost");
    let own = chart(&rt);
    assert_eq!(own.category_axis.title, "Month");
    assert_eq!(own.value_axis.title, "Cost");
    assert!(
        rt.presented("sheet-chart-y-title").is_some(),
        "the settings stay open"
    );

    press_on(&mut rt, "sheet-chart-labels");
    settle(&mut rt);
    assert!(chart(&rt).plots[0].series.iter().all(|s| s.labels));
    press_on(&mut rt, "sheet-chart-labels");
    settle(&mut rt);
    assert!(chart(&rt).plots[0].series.iter().all(|s| !s.labels));

    press_on(&mut rt, chart_card::LEGEND);
    assert_eq!(sheet(&rt).menu, Some(Menu::ChartLegend));
    rt.update(|s, _| drawings::set(s, "legend", json!("left")));
    settle(&mut rt);
    assert_eq!(chart(&rt).legend, Some(LegendPlace::Left));
    // Each change is one step back.
    for _ in 0..5 {
        undone(&mut rt);
    }
    assert_eq!(chart(&rt), before);
}

#[test]
fn an_empty_axis_title_goes_away() {
    let mut rt = charted("bar");
    write_over(&mut rt, "sheet-chart-x-title", "Month");
    press_on(&mut rt, "sheet-chart-x-title");
    key(&mut rt, Key::Command('a'), CMD);
    key(&mut rt, Key::Backspace, NONE);
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(chart(&rt).category_axis.title, "");
}

#[test]
fn series_and_slices_get_colors_by_hand() {
    let mut rt = charted("line");
    press_on(&mut rt, &chart_card::color_key(1));
    assert_eq!(sheet(&rt).menu, Some(Menu::ChartColor(1)));
    rt.update(|s, _| chart_card::set_color(s, 1, "#C00000"));
    settle(&mut rt);
    let series = &chart(&rt).plots[0].series;
    assert_eq!(series[1].color, Some([0xC0, 0, 0]));
    assert_ne!(series[0].color, series[1].color);

    let mut rt = charted("pie");
    assert!(
        rt.presented("sheet-chart-x-title").is_none(),
        "slices have no axes"
    );
    assert!(rt.presented(&chart_card::color_key(2)).is_some());
    rt.update(|s, _| chart_card::set_color(s, 2, "#00B050"));
    settle(&mut rt);
    let series = &chart(&rt).plots[0].series[0];
    assert!(
        series.point_colors.contains(&(2, [0, 0xB0, 0x50])),
        "{:?}",
        series.point_colors
    );
}
