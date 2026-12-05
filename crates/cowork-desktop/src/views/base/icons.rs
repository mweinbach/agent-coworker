//! The few line glyphs base primitives draw themselves (the kit's `k.glyph` covers check,
//! chevron down, search, close and clear).

use rune::Icon;

/// A right-pointing chevron: trailing mark of a row that opens a submenu or a page.
pub static CHEVRON_RIGHT: Icon = Icon {
    name: "cowork-base-chevron-right",
    view: 16.0,
    body: r#"<path d="M6.5 4.5L10 8L6.5 11.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// A down-pointing chevron, drawn a little lighter than the kit's for inline disclosures.
pub static CHEVRON_DOWN: Icon = Icon {
    name: "cowork-base-chevron-down",
    view: 16.0,
    body: r#"<path d="M4.5 6.5L8 10L11.5 6.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// A plain check mark: trailing mark of the selected menu row.
pub static CHECK: Icon = Icon {
    name: "cowork-base-check",
    view: 16.0,
    body: r#"<path d="M3.5 8.5L6.5 11.5L12.5 4.5" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// An arrow leaving a box: trailing mark of a row that opens a browser page.
pub static EXTERNAL_LINK: Icon = Icon {
    name: "cowork-base-external-link",
    view: 16.0,
    body: r#"<path d="M9.5 3H13V6.5M13 3L7.5 8.5M11.5 9.2V12.2C11.5 12.64 11.14 13 10.7 13H3.8C3.36 13 3 12.64 3 12.2V5.3C3 4.86 3.36 4.5 3.8 4.5H6.8" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// A magnifier: leading glyph of search fields.
pub static SEARCH: Icon = Icon {
    name: "cowork-base-search",
    view: 16.0,
    body: r#"<circle cx="7" cy="7" r="4.5" stroke="currentColor" stroke-width="1.3" fill="none"/><path d="M10.4 10.4L13.5 13.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#,
};

/// A warning triangle: the default glyph of a `Warning` / `Danger` [`Banner`](super::Banner).
pub static ALERT_TRIANGLE: Icon = Icon {
    name: "cowork-base-alert-triangle",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3Z"/><path d="M12 9v4"/><path d="M12 17h.01"/></g>"#,
};

/// A check in a circle: the default glyph of a `Success` [`Banner`](super::Banner).
pub static CHECK_CIRCLE: Icon = Icon {
    name: "cowork-base-check-circle",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M22 11.08V12a10 10 0 1 1-5.93-9.14"/><path d="m9 11 3 3L22 4"/></g>"#,
};

/// An info mark in a circle: the default glyph of a `Neutral` / `Info` / `Accent`
/// [`Banner`](super::Banner).
pub static INFO: Icon = Icon {
    name: "cowork-base-info",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/></g>"#,
};
