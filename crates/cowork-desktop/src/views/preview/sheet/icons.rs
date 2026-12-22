//! Toolbar icons, in the line style of the rest of the app.

use rune::Icon;

macro_rules! line_icon {
    ($name:ident, $id:expr, $body:expr) => {
        pub(super) static $name: Icon = Icon {
            name: $id,
            view: 24.0,
            body: concat!(
                r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
                $body,
                "</g>",
            ),
        };
    };
}

line_icon!(
    UNDO,
    "sheet-undo",
    r#"<path d="M9 14 4 9l5-5"/><path d="M4 9h10.5a5.5 5.5 0 0 1 0 11H11"/>"#
);
line_icon!(
    REDO,
    "sheet-redo",
    r#"<path d="m15 14 5-5-5-5"/><path d="M20 9H9.5a5.5 5.5 0 0 0 0 11H13"/>"#
);
line_icon!(
    UNDERLINE,
    "sheet-underline",
    r#"<path d="M6 4v6a6 6 0 0 0 12 0V4"/><path d="M4 20h16"/>"#
);
line_icon!(
    TEXT_COLOR,
    "sheet-text-color",
    r#"<path d="M4 21h16"/><path d="m6 16 6-13 6 13"/><path d="M8 12h8"/>"#
);
line_icon!(
    FILL,
    "sheet-fill",
    r#"<path d="m19 11-8-8-8.6 8.6a2 2 0 0 0 0 2.8l5.2 5.2c.8.8 2 .8 2.8 0L19 11Z"/><path d="m5 2 5 5"/><path d="M2 13h15"/><path d="M22 20a2 2 0 1 1-4 0c0-1.6 1.7-2.4 2-4 .3 1.6 2 2.4 2 4Z"/>"#
);
line_icon!(
    ALIGN_LEFT,
    "sheet-align-left",
    r#"<path d="M21 6H3"/><path d="M15 12H3"/><path d="M17 18H3"/>"#
);
line_icon!(
    ALIGN_CENTER,
    "sheet-align-center",
    r#"<path d="M21 6H3"/><path d="M17 12H7"/><path d="M19 18H5"/>"#
);
line_icon!(
    ALIGN_RIGHT,
    "sheet-align-right",
    r#"<path d="M21 6H3"/><path d="M21 12H9"/><path d="M21 18H7"/>"#
);
line_icon!(
    WRAP,
    "sheet-wrap",
    r#"<path d="M3 6h18"/><path d="M3 12h15a3 3 0 1 1 0 6h-4"/><path d="m16 16-2 2 2 2"/><path d="M3 18h7"/>"#
);
line_icon!(
    MERGE,
    "sheet-merge",
    r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M3 9h18"/><path d="M3 15h18"/><path d="M12 3v6"/><path d="M12 15v6"/>"#
);
line_icon!(
    BORDERS,
    "sheet-borders",
    r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M3 12h18"/><path d="M12 3v18"/>"#
);
line_icon!(
    FEWER_DECIMALS,
    "sheet-fewer-decimals",
    r#"<path d="M3 11h.01"/><rect x="6" y="3" width="5" height="8" rx="2.5"/><path d="m13 21-3-3 3-3"/><path d="M20 18H10"/>"#
);
line_icon!(
    MORE_DECIMALS,
    "sheet-more-decimals",
    r#"<path d="M3 11h.01"/><rect x="6" y="3" width="5" height="8" rx="2.5"/><rect x="15" y="3" width="5" height="8" rx="2.5"/><path d="m17 21 3-3-3-3"/><path d="M20 18H10"/>"#
);
line_icon!(
    CHART,
    "sheet-chart",
    r#"<path d="M3 3v16a2 2 0 0 0 2 2h16"/><path d="M8 17v-5"/><path d="M13 17V7"/><path d="M18 17v-8"/>"#
);
line_icon!(
    PIVOT,
    "sheet-pivot",
    r#"<path d="M3 5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/><path d="M3 9h18"/><path d="M9 3v18"/><path d="m14 15 3-3v6"/>"#
);
line_icon!(
    CLOSE,
    "sheet-close",
    r#"<path d="M18 6 6 18"/><path d="m6 6 12 12"/>"#
);
line_icon!(SUM, "sheet-sum", r#"<path d="M18 7V4H6l6 8-6 8h12v-3"/>"#);
line_icon!(
    MACRO,
    "sheet-macro",
    r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="m9 8 6 4-6 4Z"/>"#
);
line_icon!(
    LOOK,
    "sheet-look",
    r#"<path d="M4 21v-7"/><path d="M4 10V3"/><path d="M12 21v-9"/><path d="M12 8V3"/><path d="M20 21v-5"/><path d="M20 12V3"/><path d="M1 14h6"/><path d="M9 8h6"/><path d="M17 16h6"/>"#
);
line_icon!(
    SEVERAL,
    "sheet-several",
    r#"<path d="m3 17 2 2 4-4"/><path d="m3 7 2 2 4-4"/><path d="M13 6h8"/><path d="M13 12h8"/><path d="M13 18h8"/>"#
);
line_icon!(
    LABELS,
    "sheet-labels",
    r#"<path d="M6 21v-9"/><path d="M12 21v-6"/><path d="M18 21V11"/><path d="M4 7h4"/><path d="M10 10h4"/><path d="M16 6h4"/>"#
);
