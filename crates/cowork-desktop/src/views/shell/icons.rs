//! Static Lucide-aligned 16x16 vector icons used across the desktop shell.

use rune::Icon;

pub static PLUS: Icon = Icon {
    name: "cowork-plus",
    view: 16.0,
    body: r#"<path d="M8 3.25V12.75M3.25 8H12.75" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

pub static SEARCH: Icon = Icon {
    name: "cowork-search",
    view: 16.0,
    body: r#"<circle cx="7" cy="7" r="4.25" stroke="currentColor" stroke-width="1.3" fill="none"/><path d="M10.2 10.2L13.5 13.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#,
};

pub static FOLDER: Icon = Icon {
    name: "cowork-folder",
    view: 16.0,
    body: r#"<path d="M2 4.5C2 3.67 2.67 3 3.5 3H6.4L7.7 4.5H12.5C13.33 4.5 14 5.17 14 6V11.5C14 12.33 13.33 13 12.5 13H3.5C2.67 13 2 12.33 2 11.5V4.5Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/>"#,
};

/// Minimal macOS Finder mark (rounded square split down the center with a smiling face).
pub static FINDER: Icon = Icon {
    name: "cowork-finder",
    view: 16.0,
    body: r#"<rect x="2" y="2.25" width="12" height="11.5" rx="2.4" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M8.6 2.35C7.9 4.9 7.6 7.05 7.55 8.55H9.1C9.0 10.25 8.65 11.95 8.15 13.65" stroke="currentColor" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M5.15 5.45V6.65M10.85 5.45V6.65" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/><path d="M4.85 10.15C6.25 11.45 9.75 11.45 11.15 10.15" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" fill="none"/>"#,
};

/// Minimal Windows File Explorer mark (folder silhouette with lower clasp clip).
pub static WINDOWS_EXPLORER: Icon = Icon {
    name: "cowork-windows-explorer",
    view: 16.0,
    body: r#"<path d="M2 4.5C2 3.67 2.67 3 3.5 3H6.25L7.6 4.5H12.5C13.33 4.5 14 5.17 14 6V11.5C14 12.33 13.33 13 12.5 13H3.5C2.67 13 2 12.33 2 11.5V4.5Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><path d="M2.2 6.8H13.8" stroke="currentColor" stroke-width="1.15"/><path d="M5.6 9.1H10.4V12.8H5.6Z" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/>"#,
};

pub static FOLDER_PLUS: Icon = Icon {
    name: "cowork-folder-plus",
    view: 16.0,
    body: r#"<path d="M2 4.5C2 3.67 2.67 3 3.5 3H6.4L7.7 4.5H12.5C13.33 4.5 14 5.17 14 6V11.5C14 12.33 13.33 13 12.5 13H3.5C2.67 13 2 12.33 2 11.5V4.5Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><path d="M8 7.25V10.75M6.25 9H9.75" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};

pub static MESSAGE: Icon = Icon {
    name: "cowork-message",
    view: 16.0,
    body: r#"<path d="M3 4.2C3 3.54 3.54 3 4.2 3H11.8C12.46 3 13 3.54 13 4.2V9.8C13 10.46 12.46 11 11.8 11H6.2L3.5 13.2V11H4.2C3.54 11 3 10.46 3 9.8V4.2Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/>"#,
};

pub static CHECK_SQUARE: Icon = Icon {
    name: "cowork-check-square",
    view: 16.0,
    body: r#"<rect x="2.5" y="2.5" width="11" height="11" rx="2" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M5.5 8.1L7.3 9.9L10.7 6.1" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static SETTINGS: Icon = Icon {
    name: "cowork-settings",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="2.2" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M8 2.2V3.6M8 12.4V13.8M2.2 8H3.6M12.4 8H13.8M3.9 3.9L4.9 4.9M11.1 11.1L12.1 12.1M12.1 3.9L11.1 4.9M4.9 11.1L3.9 12.1" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};

pub static PLUGINS: Icon = Icon {
    name: "cowork-plugins",
    view: 16.0,
    body: r#"<path d="M6 2.5V5.5M10 2.5V5.5M4.5 5.5H11.5V8.2C11.5 10.1 9.9 11.5 8 11.5C6.1 11.5 4.5 10.1 4.5 8.2V5.5ZM8 11.5V13.75" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ARROW_LEFT: Icon = Icon {
    name: "cowork-arrow-left",
    view: 16.0,
    body: r#"<path d="M9.75 4L5.75 8L9.75 12" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ARROW_RIGHT: Icon = Icon {
    name: "cowork-arrow-right",
    view: 16.0,
    body: r#"<path d="M6.25 4L10.25 8L6.25 12" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static REFRESH: Icon = Icon {
    name: "cowork-refresh",
    view: 16.0,
    body: r#"<path d="M12.8 6.4A5 5 0 1 0 12.3 10.7M12.8 3.2V6.4H9.6" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ALERT_TRIANGLE: Icon = Icon {
    name: "cowork-alert-triangle",
    view: 16.0,
    body: r#"<path d="M8 2.6L13.7 12.8H2.3L8 2.6Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><path d="M8 6.3V9.1M8 11.1H8.01" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#,
};

pub static INFO: Icon = Icon {
    name: "cowork-info",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M8 7.3V11M8 5.1H8.01" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#,
};

pub static CHECK_CIRCLE: Icon = Icon {
    name: "cowork-check-circle",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M5.6 8.1L7.2 9.7L10.6 6.2" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static PIN: Icon = Icon {
    name: "cowork-pin",
    view: 16.0,
    body: r#"<path d="M5.5 3H10.5L9.8 7L12 9.2H4L6.2 7L5.5 3ZM8 9.2V13.5" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" stroke-linecap="round" fill="none"/>"#,
};

pub static EXTERNAL_LINK: Icon = Icon {
    name: "cowork-external-link",
    view: 16.0,
    body: r#"<path d="M9.5 3H13V6.5M13 3L7.5 8.5M11.5 9.2V12.2C11.5 12.64 11.14 13 10.7 13H3.8C3.36 13 3 12.64 3 12.2V5.3C3 4.86 3.36 4.5 3.8 4.5H6.8" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static SPARKLES: Icon = Icon {
    name: "cowork-sparkles",
    view: 16.0,
    body: r#"<path d="M8 2.2L9.2 6L13 7.2L9.2 8.4L8 12.2L6.8 8.4L3 7.2L6.8 6L8 2.2ZM12.5 11L13 12.4L14.4 12.9L13 13.4L12.5 14.8L12 13.4L10.6 12.9L12 12.4L12.5 11Z" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/>"#,
};

pub static STOP_CIRCLE: Icon = Icon {
    name: "cowork-stop-circle",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-width="1.2" fill="none"/><rect x="6" y="6" width="4" height="4" rx="0.6" fill="currentColor"/>"#,
};

pub static FILE_TEXT: Icon = Icon {
    name: "cowork-file-text",
    view: 16.0,
    body: r#"<path d="M4 2.5H9.5L12.5 5.5V13.5H4V2.5Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><path d="M9.5 2.5V5.5H12.5M6 8.2H10.5M6 10.6H9.2" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};

pub static TERMINAL: Icon = Icon {
    name: "cowork-terminal",
    view: 16.0,
    body: r#"<rect x="2.2" y="3" width="11.6" height="10" rx="1.8" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M4.8 6.3L6.8 8.2L4.8 10.1M8.2 10.1H11" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static CLOCK: Icon = Icon {
    name: "cowork-clock",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M8 5V8.2L10.3 9.5" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static POPOUT: Icon = Icon {
    name: "cowork-popout",
    view: 16.0,
    body: r#"<rect x="2.5" y="4.5" width="9" height="9" rx="1.6" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M7.5 8.5L13.2 2.8M10 2.5H13.5V6" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static CHEVRON_RIGHT: Icon = Icon {
    name: "cowork-chevron-right",
    view: 16.0,
    body: r#"<path d="M6.5 5L9.5 8L6.5 11" stroke="currentColor" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static MORE_HORIZONTAL: Icon = Icon {
    name: "cowork-more-horizontal",
    view: 16.0,
    body: r#"<circle cx="3.5" cy="8" r="1.1" fill="currentColor"/><circle cx="8" cy="8" r="1.1" fill="currentColor"/><circle cx="12.5" cy="8" r="1.1" fill="currentColor"/>"#,
};

pub static ARCHIVE: Icon = Icon {
    name: "cowork-archive",
    view: 16.0,
    body: r#"<rect x="2.25" y="3" width="11.5" height="3" rx="0.8" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M3.25 6.25V12.5C3.25 13.05 3.7 13.5 4.25 13.5H11.75C12.3 13.5 12.75 13.05 12.75 12.5V6.25M6.25 8.75H9.75" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static TRASH: Icon = Icon {
    name: "cowork-trash",
    view: 16.0,
    body: r#"<path d="M3.25 4.5H12.75M6 4.5V3.25H10V4.5M4.25 4.5L4.75 13.25H11.25L11.75 4.5M6.75 7V11.25M9.25 7V11.25" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static MAIL: Icon = Icon {
    name: "cowork-mail",
    view: 16.0,
    body: r#"<rect x="2.25" y="3.25" width="11.5" height="9.5" rx="1.5" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M2.75 4.25L8 8.4L13.25 4.25" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static FOLDER_INPUT: Icon = Icon {
    name: "cowork-folder-input",
    view: 16.0,
    body: r#"<path d="M2 5.25C2 4.43 2.67 3.75 3.5 3.75H6.4L7.7 5.25H12.5C13.33 5.25 14 5.92 14 6.75V10.5" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><path d="M8 8.25V13.25M5.75 10.75L8 13.25L10.25 10.75" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static PENCIL: Icon = Icon {
    name: "cowork-pencil",
    view: 16.0,
    body: r#"<path d="M10.8 2.8L13.2 5.2L5.6 12.8L2.6 13.4L3.2 10.4L10.8 2.8Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/>"#,
};

pub static ZOOM_IN: Icon = Icon {
    name: "cowork-zoom-in",
    view: 16.0,
    body: r#"<circle cx="7" cy="7" r="4.5" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M10.3 10.3L13.5 13.5M7 5V9M5 7H9" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};

pub static ZOOM_OUT: Icon = Icon {
    name: "cowork-zoom-out",
    view: 16.0,
    body: r#"<circle cx="7" cy="7" r="4.5" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M10.3 10.3L13.5 13.5M5 7H9" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};

/// Generic blank folded-corner file icon.
pub static FILE_GENERIC: Icon = Icon {
    name: "cowork-file-generic",
    view: 16.0,
    body: r#"<path d="M9.5 2H4.25C3.56 2 3 2.56 3 3.25V12.75C3 13.44 3.56 14 4.25 14H11.75C12.44 14 13 13.44 13 12.75V5.5L9.5 2Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><path d="M9.5 2V5.5H13" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/>"#,
};

/// Raster image file (PNG, JPG, WebP, GIF, etc.): framed landscape with sun dot.
pub static FILE_IMAGE: Icon = Icon {
    name: "cowork-file-image",
    view: 16.0,
    body: r#"<rect x="2.25" y="2.75" width="11.5" height="10.5" rx="1.8" stroke="currentColor" stroke-width="1.2" fill="none"/><circle cx="5.75" cy="6.1" r="1.05" fill="currentColor"/><path d="M2.6 11.4L5.9 8.2L8.4 10.6L10.3 8.9L13.4 11.8" stroke="currentColor" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Vector / SVG file: bezier curve with anchor control nodes.
pub static FILE_SVG: Icon = Icon {
    name: "cowork-file-svg",
    view: 16.0,
    body: r#"<path d="M4.2 11.8C4.2 7.2 7.2 4.2 11.8 4.2" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" fill="none"/><path d="M4.2 4.2L9.5 4.2M4.2 4.2L4.2 9.5" stroke="currentColor" stroke-width="1.05" stroke-linecap="round" opacity="0.55"/><rect x="2.5" y="10.5" width="2.8" height="2.8" rx="0.6" stroke="currentColor" stroke-width="1.15" fill="none"/><rect x="10.7" y="2.7" width="2.8" height="2.8" rx="0.6" stroke="currentColor" stroke-width="1.15" fill="none"/><circle cx="4.2" cy="4.2" r="1.1" fill="currentColor"/><path d="M11.6 10.1L13.2 13.2L10.1 11.6L11.6 10.1Z" stroke="currentColor" stroke-width="1.1" stroke-linejoin="round" fill="none"/>"#,
};

/// PDF document: folded page with a filled horizontal ribbon stripe.
pub static FILE_PDF: Icon = Icon {
    name: "cowork-file-pdf",
    view: 16.0,
    body: r#"<path d="M9.5 2H4.25C3.56 2 3 2.56 3 3.25V12.75C3 13.44 3.56 14 4.25 14H11.75C12.44 14 13 13.44 13 12.75V5.5L9.5 2Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><path d="M9.5 2V5.5H13" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/><rect x="4.6" y="7.8" width="6.8" height="3.2" rx="0.8" fill="currentColor" opacity="0.18"/><path d="M5.6 10.4V8.4H6.5C6.95 8.4 7.2 8.65 7.2 9.05C7.2 9.45 6.95 9.7 6.5 9.7H5.6M8.3 10.4V8.4H9.0C9.55 8.4 9.95 8.8 9.95 9.4C9.95 10.0 9.55 10.4 9.0 10.4H8.3" stroke="currentColor" stroke-width="0.95" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Word / rich text document: folded page with a crisp W emblem.
pub static FILE_DOC: Icon = Icon {
    name: "cowork-file-doc",
    view: 16.0,
    body: r#"<path d="M9.5 2H4.25C3.56 2 3 2.56 3 3.25V12.75C3 13.44 3.56 14 4.25 14H11.75C12.44 14 13 13.44 13 12.75V5.5L9.5 2Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><path d="M9.5 2V5.5H13" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/><path d="M5.3 7.7L6.35 11.4L7.95 8.4L9.55 11.4L10.6 7.7" stroke="currentColor" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Spreadsheet / tabular file: folded page with a compact table grid.
pub static FILE_SPREADSHEET: Icon = Icon {
    name: "cowork-file-spreadsheet",
    view: 16.0,
    body: r#"<path d="M9.5 2H4.25C3.56 2 3 2.56 3 3.25V12.75C3 13.44 3.56 14 4.25 14H11.75C12.44 14 13 13.44 13 12.75V5.5L9.5 2Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><path d="M9.5 2V5.5H13" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/><rect x="5.1" y="7.5" width="5.8" height="4.2" rx="0.5" stroke="currentColor" stroke-width="1.05" fill="none"/><path d="M5.2 9.6H10.8M8 7.6V11.6" stroke="currentColor" stroke-width="1.0"/>"#,
};

/// Presentation / slide deck file: projection screen on a stand.
pub static FILE_PRESENTATION: Icon = Icon {
    name: "cowork-file-presentation",
    view: 16.0,
    body: r#"<rect x="2.25" y="3" width="11.5" height="7.5" rx="1.4" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M8 10.5V13.25M5.5 13.25H10.5" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/><path d="M5.2 7.8V6.4M8 7.8V5.2M10.8 7.8V6.9" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/>"#,
};

/// Source code file: folded page with angle brackets.
pub static FILE_CODE: Icon = Icon {
    name: "cowork-file-code",
    view: 16.0,
    body: r#"<path d="M9.5 2H4.25C3.56 2 3 2.56 3 3.25V12.75C3 13.44 3.56 14 4.25 14H11.75C12.44 14 13 13.44 13 12.75V5.5L9.5 2Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><path d="M9.5 2V5.5H13" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/><path d="M6.8 8.0L5.1 9.6L6.8 11.2M9.2 8.0L10.9 9.6L9.2 11.2" stroke="currentColor" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Structured data / config file (JSON, YAML, TOML, XML): folded page with curly braces.
pub static FILE_JSON: Icon = Icon {
    name: "cowork-file-json",
    view: 16.0,
    body: r#"<path d="M9.5 2H4.25C3.56 2 3 2.56 3 3.25V12.75C3 13.44 3.56 14 4.25 14H11.75C12.44 14 13 13.44 13 12.75V5.5L9.5 2Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><path d="M9.5 2V5.5H13" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/><path d="M6.6 7.7C5.9 7.7 5.8 8.2 5.8 8.6C5.8 9.0 5.5 9.4 5.1 9.5C5.5 9.6 5.8 10.0 5.8 10.4C5.8 10.8 5.9 11.3 6.6 11.3M9.4 7.7C10.1 7.7 10.2 8.2 10.2 8.6C10.2 9.0 10.5 9.4 10.9 9.5C10.5 9.6 10.2 10.0 10.2 10.4C10.2 10.8 10.1 11.3 9.4 11.3" stroke="currentColor" stroke-width="1.1" stroke-linecap="round" fill="none"/>"#,
};

/// Markdown document: folded page with a crisp M glyph.
pub static FILE_MARKDOWN: Icon = Icon {
    name: "cowork-file-markdown",
    view: 16.0,
    body: r#"<path d="M9.5 2H4.25C3.56 2 3 2.56 3 3.25V12.75C3 13.44 3.56 14 4.25 14H11.75C12.44 14 13 13.44 13 12.75V5.5L9.5 2Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><path d="M9.5 2V5.5H13" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/><path d="M5.4 11.1V7.9L7.0 9.8L8.6 7.9V11.1M10.4 7.9V10.9M9.6 10.1L10.4 10.9L11.2 10.1" stroke="currentColor" stroke-width="1.05" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Compressed archive (ZIP, TAR, GZ, 7Z, etc.): folded page with zipper strip.
pub static FILE_ARCHIVE: Icon = Icon {
    name: "cowork-file-archive",
    view: 16.0,
    body: r#"<path d="M9.5 2H4.25C3.56 2 3 2.56 3 3.25V12.75C3 13.44 3.56 14 4.25 14H11.75C12.44 14 13 13.44 13 12.75V5.5L9.5 2Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><path d="M9.5 2V5.5H13" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/><path d="M6.8 5.2H7.9M6.1 6.9H7.2M6.8 8.6H7.9" stroke="currentColor" stroke-width="1.15" stroke-linecap="round"/><rect x="5.9" y="10.0" width="2.2" height="2.2" rx="0.5" stroke="currentColor" stroke-width="1.05" fill="none"/>"#,
};

/// Audio file: folded page with a musical note.
pub static FILE_AUDIO: Icon = Icon {
    name: "cowork-file-audio",
    view: 16.0,
    body: r#"<path d="M9.5 2H4.25C3.56 2 3 2.56 3 3.25V12.75C3 13.44 3.56 14 4.25 14H11.75C12.44 14 13 13.44 13 12.75V5.5L9.5 2Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><path d="M9.5 2V5.5H13" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/><path d="M7.6 10.6V7.5L10.3 6.9V9.9" stroke="currentColor" stroke-width="1.1" stroke-linecap="round" stroke-linejoin="round" fill="none"/><circle cx="6.7" cy="10.8" r="0.95" fill="currentColor"/><circle cx="9.4" cy="10.1" r="0.95" fill="currentColor"/>"#,
};

/// Video file: folded page with a play triangle.
pub static FILE_VIDEO: Icon = Icon {
    name: "cowork-file-video",
    view: 16.0,
    body: r#"<path d="M9.5 2H4.25C3.56 2 3 2.56 3 3.25V12.75C3 13.44 3.56 14 4.25 14H11.75C12.44 14 13 13.44 13 12.75V5.5L9.5 2Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><path d="M9.5 2V5.5H13" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/><path d="M6.6 7.5L10.2 9.6L6.6 11.7V7.5Z" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/>"#,
};

/// Database file (SQLite, DB): stacked cylinder.
pub static FILE_DATABASE: Icon = Icon {
    name: "cowork-file-database",
    view: 16.0,
    body: r#"<ellipse cx="8" cy="4.25" rx="4.75" ry="1.75" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M3.25 4.25V11.75C3.25 12.72 5.38 13.5 8 13.5C10.62 13.5 12.75 12.72 12.75 11.75V4.25" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M3.25 8C3.25 8.97 5.38 9.75 8 9.75C10.62 9.75 12.75 8.97 12.75 8" stroke="currentColor" stroke-width="1.15" fill="none"/>"#,
};

/// Semantic theme color slot for a file-type icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileIconTone {
    Muted,
    Accent,
    Info,
    Success,
    Warning,
    Danger,
}

impl FileIconTone {
    pub fn color(self, t: &crate::theme::ThemeTokens) -> rune::Color {
        match self {
            Self::Muted => t.text_muted,
            Self::Accent => t.accent,
            Self::Info => t.info,
            Self::Success => t.success,
            Self::Warning => t.warning,
            Self::Danger => t.danger,
        }
    }
}

/// Returns the best matching 16x16 icon and semantic tone for a file path or filename.
pub fn file_type_icon(path: &str) -> (&'static Icon, FileIconTone) {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "ico" | "heic"
        | "heif" | "avif" => (&FILE_IMAGE, FileIconTone::Accent),
        "svg" | "ai" | "eps" | "fig" => (&FILE_SVG, FileIconTone::Accent),
        "pdf" => (&FILE_PDF, FileIconTone::Danger),
        "doc" | "dot" | "docx" | "docm" | "dotx" | "dotm" | "rtf" | "odt" | "pages" => {
            (&FILE_DOC, FileIconTone::Info)
        }
        "xls" | "xla" | "xlt" | "xlsx" | "xlsm" | "xltx" | "xltm" | "xlam" | "xlsb" | "csv"
        | "tsv" | "ods" | "numbers" | "parquet" => (&FILE_SPREADSHEET, FileIconTone::Success),
        "ppt" | "pps" | "pot" | "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" | "key"
        | "odp" => (&FILE_PRESENTATION, FileIconTone::Warning),
        "md" | "markdown" | "mdx" => (&FILE_MARKDOWN, FileIconTone::Info),
        "txt" | "log" => (&FILE_TEXT, FileIconTone::Muted),
        "json" | "jsonc" | "jsonl" | "yaml" | "yml" | "toml" | "xml" | "ini" | "env" | "lock" => {
            (&FILE_JSON, FileIconTone::Warning)
        }
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "pyi" | "go" | "java"
        | "kt" | "kts" | "swift" | "c" | "cc" | "cpp" | "cxx" | "h" | "hpp" | "cs" | "rb"
        | "php" | "sh" | "bash" | "zsh" | "fish" | "sql" | "html" | "htm" | "css" | "scss"
        | "sass" | "less" | "vue" | "svelte" | "zig" | "lua" | "r" | "scala" | "dart" | "ex"
        | "exs" | "erl" | "hs" | "ml" | "clj" | "proto" | "graphql" | "gql" | "tf" | "nix"
        | "dockerfile" => (&FILE_CODE, FileIconTone::Info),
        "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" | "dmg" | "zst" => {
            (&FILE_ARCHIVE, FileIconTone::Warning)
        }
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "opus" | "aiff" | "aif" => {
            (&FILE_AUDIO, FileIconTone::Info)
        }
        "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" | "wmv" | "flv" => {
            (&FILE_VIDEO, FileIconTone::Accent)
        }
        "db" | "sqlite" | "sqlite3" | "duckdb" => (&FILE_DATABASE, FileIconTone::Info),
        _ => match name.to_ascii_lowercase().as_str() {
            "dockerfile" | "makefile" | "justfile" | "cmakelists.txt" => {
                (&FILE_CODE, FileIconTone::Info)
            }
            ".gitignore" | ".env" | ".env.local" | ".editorconfig" => {
                (&FILE_JSON, FileIconTone::Muted)
            }
            _ => (&FILE_GENERIC, FileIconTone::Muted),
        },
    }
}
