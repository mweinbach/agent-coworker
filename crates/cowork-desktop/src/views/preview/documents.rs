//! Inline document previews. Only the native file reader opens the selected file.
//! Page changes reuse its checked bytes, even if the path later changes.
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::actions::{Action, NativeAction, ShellAction, StoreEvent};
use crate::state::{AppState, FilePreviewState, PreviewImage};
use crate::theme::ThemeTokens;
use crate::views::base::ghost_button;
use crate::views::chat::{attachments, markdown::markdown_style};
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use rune::{El, Key, Pixels, SurfaceFit, col, el, memo, row, text};
use rune_kit::{ControlSize, Kit, Markdown};

/// Embedded Word images are resolved on the same worker as the checked ZIP.
#[derive(Clone, Debug)]
pub struct WordImages(
    Arc<std::collections::HashMap<String, rune::Image>>,
    Arc<std::collections::HashMap<String, Vec<String>>>,
);

impl WordImages {
    pub(crate) fn new(
        images: std::collections::HashMap<String, rune::Image>,
        anchors: std::collections::HashMap<String, Vec<String>>,
    ) -> Self {
        Self(Arc::new(images), Arc::new(anchors))
    }
    pub(super) fn for_block(&self, id: &str) -> impl Iterator<Item = &rune::Image> {
        self.1
            .get(id)
            .into_iter()
            .flatten()
            .filter_map(|key| self.0.get(key))
    }
}

impl PartialEq for WordImages {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for WordImages {}

/// The PDF stays in memory only while the preview or a page request is active.
#[derive(Clone)]
pub struct PdfPreview {
    data: Arc<Vec<u8>>,
    page: usize,
    count: usize,
    pixels: Pixels,
    magnified: bool,
    page_error: Option<String>,
}

impl std::fmt::Debug for PdfPreview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PdfPreview")
            .field("page", &self.page)
            .field("count", &self.count)
            .field("size", &self.pixels.size())
            .finish_non_exhaustive()
    }
}

impl PartialEq for PdfPreview {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.data, &other.data)
            && self.page == other.page
            && self.magnified == other.magnified
            && self.page_error == other.page_error
    }
}
impl Eq for PdfPreview {}

impl PdfPreview {
    pub(crate) fn new(bytes: Vec<u8>) -> Result<Self, String> {
        std::panic::catch_unwind(move || Self::load_page(Arc::new(bytes), 0, false))
            .unwrap_or_else(|_| Err("This page could not be drawn.".into()))
    }

    fn load_page(data: Arc<Vec<u8>>, page: usize, magnified: bool) -> Result<Self, String> {
        let pdf =
            Pdf::new(data.clone()).map_err(|_| "The file is invalid or password protected.")?;
        let count = pdf.pages().len();
        let selected = pdf.pages().get(page).ok_or("The page is unavailable.")?;
        let (width, height) = selected.render_dimensions();
        if !width.is_finite() || !height.is_finite() || width <= 0. || height <= 0. {
            return Err("The page size is invalid.".into());
        }
        // Limit a single rendered page to 1800 px on its longer side. Never
        // allocate an entire document's worth of bitmaps for a long report.
        let scale = (1800.0 / width.max(height)).min(2.5);
        if width.min(height) * scale < 1. {
            return Err("The page is too narrow to render.".into());
        }
        let raster = hayro::render(
            selected,
            &hayro::RenderCache::new(),
            &Default::default(),
            &Default::default(),
            &hayro::PixmapSettings {
                x_scale: scale,
                y_scale: scale,
                bg_color: WHITE,
            },
        );
        // The opaque white page makes the premultiplied pixels straight RGBA.
        let pixels = Pixels::from_rgba(
            raster.width().into(),
            raster.height().into(),
            raster.data_as_u8_slice().to_vec(),
        );
        Ok(Self {
            data,
            page,
            count,
            pixels,
            magnified,
            page_error: None,
        })
    }
}

fn request_page(s: &mut AppState, delta: isize) {
    if s.active_file_preview_request_id.is_some() {
        return;
    }
    let Some(mut preview) = s.active_file_preview.clone() else {
        return;
    };
    let Some(PreviewImage::Pdf(pdf)) = preview.image.as_ref() else {
        return;
    };
    let page = pdf.page.saturating_add_signed(delta);
    if page >= pdf.count || page == pdf.page {
        return;
    }
    let request_id = format!("pdf-{}", uuid::Uuid::new_v4());
    let tx = s.services.event_tx.clone();
    let wake = s.services.poll_waker.clone();
    s.active_file_preview_request_id = Some(request_id.clone());
    // A page transition uses the existing preview request ID check. A late
    // completion can never overwrite a newer file or reopen a closed preview.
    let worker = std::thread::Builder::new()
        .name("cowork-pdf-page".into())
        .spawn(move || {
            let Some(PreviewImage::Pdf(pdf)) = preview.image.as_mut() else {
                return;
            };
            let data = pdf.data.clone();
            let zoom = pdf.magnified;
            match std::panic::catch_unwind(move || PdfPreview::load_page(data, page, zoom)) {
                Ok(Ok(next)) => *pdf = next,
                Ok(Err(message)) => pdf.page_error = Some(message),
                Err(_) => pdf.page_error = Some("This page could not be drawn.".into()),
            }
            let event = StoreEvent::FilePreviewLoaded {
                request_id,
                workspace_id: preview.workspace_id.clone(),
                path: preview.path.clone(),
                result: Ok(preview),
            };
            if tx.send(event).is_ok()
                && let Some(wake) = wake
            {
                wake();
            }
        });
    if worker.is_err() {
        s.active_file_preview_request_id = None;
        if let Some(preview) = s.active_file_preview.as_mut() {
            preview.error = Some("Could not start the PDF reader.".into());
        }
    }
}

pub(crate) fn pdf_view(s: &AppState, pdf: &PdfPreview, k: &Kit, t: &ThemeTokens) -> El {
    let loading = s.active_file_preview_request_id.is_some();
    let status = if loading {
        "Loading…".into()
    } else {
        format!("{} / {}", pdf.page + 1, pdf.count)
    };
    let controls = row()
        .w_full()
        .center_y()
        .gap(6.)
        .px(8.)
        .py(6.)
        .child(
            ghost_button("Previous")
                .control_size(ControlSize::Small)
                .disabled(loading || pdf.page == 0)
                .on_press(|s: &mut AppState| request_page(s, -1))
                .build(k)
                .key("pdf-previous"),
        )
        .child(text(status).font(t.caption).color(t.text_muted))
        .child(
            ghost_button("Next")
                .control_size(ControlSize::Small)
                .disabled(loading || pdf.page + 1 == pdf.count)
                .on_press(|s: &mut AppState| request_page(s, 1))
                .build(k)
                .key("pdf-next"),
        )
        .child(el().grow(1.))
        .child(
            ghost_button(if pdf.magnified { "Fit page" } else { "Zoom in" })
                .control_size(ControlSize::Small)
                .disabled(loading)
                .on_press(|s: &mut AppState| {
                    if let Some(PreviewImage::Pdf(pdf)) = s
                        .active_file_preview
                        .as_mut()
                        .and_then(|p| p.image.as_mut())
                    {
                        pdf.magnified = !pdf.magnified;
                    }
                })
                .build(k)
                .key("pdf-zoom"),
        );
    let page = el()
        .key("pdf-page")
        .role("image")
        .label(format!("PDF page {} of {}", pdf.page + 1, pdf.count))
        .pixels_fit(&pdf.pixels, SurfaceFit::Fit);
    let stage = el()
        .key(format!("pdf-view-{}-{}", pdf.page, pdf.magnified))
        .w_full()
        .grow(1.)
        .min_w(0.)
        .min_h(0.)
        .shrink()
        .focusable(true)
        .on_key(|s: &mut AppState, e, _| {
            let step = match e.key {
                Key::Left | Key::PageUp => -1,
                Key::Right | Key::PageDown => 1,
                _ => return false,
            };
            request_page(s, step);
            true
        });
    let stage = if pdf.magnified {
        let (w, h) = pdf.pixels.size();
        // Zoom relative to the pane so even a small PDF grows visibly.
        stage
            .scroll_xy()
            .items_start()
            .child(page.w_frac(1.6).aspect_ratio(w as f32 / h as f32))
    } else {
        stage.child(page.w_full().h_full())
    };
    let mut pane = col()
        .key("pdf-preview")
        .w_full()
        .h_full()
        .min_h(0.)
        .min_w(0.)
        .padding(8.)
        .child(controls);
    if let Some(error) = &pdf.page_error {
        pane = pane.child(text(error).font(t.caption).color(t.danger).wrap());
    }
    pane.child(stage)
}

/// Use Rune's language table and cached, size-limited lexers in both the
/// read-only preview and Canvas editor. Preserve source text byte for byte.
pub(crate) fn source_spans(path: &str, source: &str, k: &Kit) -> Option<Vec<rune::Span>> {
    use rune_kit::syntax::{Highlighter, SyntaxTheme, lang_for_path};
    let lang = lang_for_path(path).or_else(|| lang_for_path(&path.to_ascii_lowercase()))?;
    let highlights = Highlighter::builtin().highlight(Some(lang), source);
    Some(SyntaxTheme::from_kit(k).spans(&highlights, 0))
}

pub(crate) fn source_view(path: &str, source: &str, k: &Kit, t: &ThemeTokens) -> Option<El> {
    use std::fmt::Write as _;
    const MAX_LINES: usize = 10_000;
    let end = source
        .match_indices('\n')
        .nth(MAX_LINES - 1)
        .map_or(source.len(), |(i, _)| i);
    let code = &source[..end];
    let spans = source_spans(path, code, k)?;
    let count = code.bytes().filter(|&b| b == b'\n').count() + 1;
    let width = count.to_string().len();
    let mut numbers = String::with_capacity((width + 1) * count);
    for line in 1..=count {
        if line > 1 {
            numbers.push('\n');
        }
        let _ = write!(numbers, "{line:width$}");
    }
    let mut pane = col().key("file-preview-code").w_full().min_w(0.);
    if end + 1 < source.len() {
        pane = pane.child(
            text("Showing the first 10,000 lines. Open the full file in the default app.")
                .font(t.caption)
                .color(t.warning)
                .wrap(),
        );
    }
    Some(
        pane.child(
            row()
                .w_full()
                .min_w(0.)
                .items_start()
                .gap(14.)
                .child(
                    text(numbers)
                        .key("file-preview-lines")
                        .font(t.code)
                        .color(t.text_faint)
                        .a11y_hidden(),
                )
                .child(
                    col().grow(1.).min_w(0.).scroll_x().child(
                        rune::rich(code.to_string(), spans)
                            .font(t.code)
                            .color(t.text_base)
                            .selectable(true),
                    ),
                ),
        ),
    )
}

// Resolve Markdown references relative to the document, then let the shared
// workspace resolver check the target (including symlinks) before opening it.
fn document_reference<'a>(origin: Option<&url::Url>, href: &'a str) -> std::borrow::Cow<'a, str> {
    if !href.starts_with("data:")
        && !href.starts_with('#')
        && let Some(target) = origin.and_then(|doc| doc.join(href).ok())
        && target.scheme() == "file"
    {
        return std::borrow::Cow::Owned(target.into());
    }
    std::borrow::Cow::Borrowed(href)
}

pub(crate) fn text_view(
    s: &AppState,
    preview: &FilePreviewState,
    content: &str,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    // Keep parsing and syntax highlighting bounded even for a large log or a
    // one-line production bundle. The default app always gets the full file.
    const MAX_BYTES: usize = 512 * 1024;
    let end = content.floor_char_boundary(content.len().min(MAX_BYTES));
    let src = &content[..end];
    let workspace = s
        .workspaces
        .iter()
        .find(|w| w.id == preview.workspace_id)
        .map(|w| w.path.as_str());
    let mut hash = DefaultHasher::new();
    (
        src,
        workspace,
        content.len(),
        &preview.path,
        &preview.workspace_id,
        preview.is_markdown,
        t.dark,
        s.ui_scale.to_bits(),
        s.desktop_settings.accent_palette,
        s.effective_high_contrast(),
        s.route().active_thread_id.is_some(),
    )
        .hash(&mut hash);
    let word = match &preview.image {
        Some(PreviewImage::Word(pictures)) => {
            for (uri, image) in pictures.0.iter() {
                (uri, image.id()).hash(&mut hash);
            }
            Some(pictures.clone())
        }
        _ => None,
    };
    let cache = if preview.is_markdown && word.is_none() && src.contains("![") {
        attachments::image_decode_generation().hash(&mut hash);
        attachments::shared_waker_image_cache(s.services.waker.as_ref())
    } else {
        None
    };
    memo("file-preview-text", hash.finish(), || {
        let rendered = if preview.is_markdown {
            let workspace_id = preview.workspace_id.clone();
            let root = workspace.map(str::to_owned);
            let image_root = root.clone();
            let origin = url::Url::from_file_path(&preview.path).ok();
            let image_origin = origin.clone();
            // Rune only holds ready images. Keep pending handles attached to
            // this document so the weak decode cache can finish in the background.
            let pending = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let decoding = pending.clone();
            let can_zoom = s.route().active_thread_id.is_some();
            let doc = Markdown::new(src.to_string())
                .style(markdown_style(k, t, false, None))
                .tasks_read_only()
                .scroll_wide(true)
                .selectable(true)
                .missing_image(rune_kit::MissingImage::AltText)
                .images(move |uri| {
                    let image = match &word {
                        Some(pictures) => pictures.0.get(uri).cloned(),
                        None => attachments::decode_image_from_uri(
                            &document_reference(image_origin.as_ref(), uri),
                            image_root.as_deref(),
                            cache.as_deref(),
                        ),
                    }?;
                    if image.size().is_none() {
                        decoding.borrow_mut().push(image.clone());
                    }
                    Some(image)
                })
                .image_frame(move |el, frame| {
                    let el = el.image_menu(rune::ImageMenu::new(frame.image));
                    if can_zoom {
                        attachments::expandable_document_image(el, frame.image, frame.alt)
                    } else {
                        el.cursor(rune::Cursor::Default)
                    }
                })
                .on_link_tx(move |s: &mut AppState, url, _| {
                    if url.starts_with('#') {
                        return;
                    }
                    if let Some(path) = attachments::resolve_safe_local_path(
                        &document_reference(origin.as_ref(), url),
                        root.as_deref(),
                    ) {
                        s.dispatch(Action::Native(NativeAction::LoadFilePreview {
                            workspace_id: workspace_id.clone(),
                            path: path.to_string_lossy().into_owned(),
                        }));
                    } else if url.starts_with("https://") || url.starts_with("http://") {
                        s.dispatch(Action::Shell(ShellAction::RequestExternalUrl(url.into())));
                    }
                })
                .build(k)
                .key("file-preview-markdown")
                .w_full()
                .min_w(0.);
            if pending.borrow().is_empty() {
                doc
            } else {
                doc.data(pending.take())
            }
        } else {
            source_view(&preview.path, src, k, t).unwrap_or_else(|| {
                text(src)
                    .font(t.code)
                    .color(t.text_base)
                    .wrap()
                    .selectable(true)
                    .w_full()
            })
        };
        let mut body = col().w_full().min_w(0.).child(rendered);
        if end < content.len() {
            body = body.child(
                text("Preview truncated. Open in the default app to read the full file.")
                    .font(t.caption)
                    .color(t.warning)
                    .wrap(),
            );
        }
        body
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, Instant};

    use base64::Engine as _;
    use rune::{Cx, Env, Runtime};

    use super::super::tests::{build_stored_zip, encode_png_slide_data_url};
    use super::*;
    use crate::native::file_preview_read::{DEFAULT_PREVIEW_MAX_BYTES, load_file_preview_state};

    fn read_file(name: &str, bytes: &[u8], limit: usize) -> FilePreviewState {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        fs::write(&path, bytes).unwrap();
        load_file_preview_state(&[dir.path().to_owned()], "ws", &path, limit).unwrap()
        // The directory is removed here. Subsequent page requests and images
        // must continue working exclusively from the authorized read.
    }

    fn render(s: &AppState, cx: &mut Cx<AppState>) -> El {
        let (k, t) = crate::theme::build_kit(cx.system_dark(), false, false);
        crate::views::shell::banners::build_inline_file_preview(
            s,
            s.active_file_preview.as_ref().unwrap(),
            &k,
            &t,
            true,
        )
    }

    fn runtime(preview: FilePreviewState) -> Runtime<AppState> {
        let mut state = AppState {
            scene_mode: true,
            active_file_preview: Some(preview),
            ..Default::default()
        };
        state.sync_preview_ui();
        let mut rt = Runtime::new(state, render, (620., 480.), Env::new(false, 1.));
        rt.frame(0.);
        rt
    }

    fn rect(rt: &Runtime<AppState>, key: &str) -> [f32; 4] {
        let r = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .rect;
        assert!(r[2] > 0. && r[3] > 0., "empty {key}: {r:?}");
        r
    }

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let [x, y, w, h] = rect(rt, key);
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        rt.frame(1. / 60.);
    }

    #[test]
    fn docx_renders_headings_tables_and_embedded_pictures() {
        let doc =
            br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
             xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
             xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><w:body>
          <w:p><w:pPr><w:pStyle w:val="Title"/></w:pPr><w:r><w:t>Budget</w:t></w:r></w:p>
          <w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Profit</w:t></w:r>
              <w:del><w:r><w:t>removed</w:t></w:r></w:del></w:p>
          <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Amount</w:t></w:r></w:p></w:tc></w:tr>
                 <w:tr><w:tc><w:p><w:r><w:t>123</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
          <w:p><w:r><w:drawing><a:blip r:embed="rId1"/></w:drawing></w:r></w:p>
          <w:p><w:r><w:drawing><a:blip r:embed="rId2"/></w:drawing></w:r></w:p>
          <w:sectPr><w:headerReference r:id="rHead"/><w:footerReference r:id="rFoot"/></w:sectPr>
        </w:body></w:document>"#;
        let rels = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
          <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image1.png"/>
          <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image1.png" TargetMode="External"/>
          <Relationship Id="rHead" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header2.xml"/>
          <Relationship Id="rFoot" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>
        </Relationships>"#;
        let url = encode_png_slide_data_url(64, 64, [35, 120, 200]);
        let png = base64::engine::general_purpose::STANDARD
            .decode(url.split_once(',').unwrap().1)
            .unwrap();
        let bytes = build_stored_zip(&[
            ("word/document.xml", doc),
            ("word/_rels/document.xml.rels", rels),
            ("word/media/image1.png", &png),
            (
                "word/header2.xml",
                b"<hdr><p><r><t>Finance</t></r></p></hdr>",
            ),
            (
                "word/footer1.xml",
                b"<ftr><p><r><t>Confidential</t></r></p></ftr>",
            ),
        ]);
        let preview = read_file("budget.docx", &bytes, DEFAULT_PREVIEW_MAX_BYTES);
        assert_eq!(preview.error, None);
        let content = preview.content.as_deref().unwrap();
        assert!(content.starts_with("Finance") && content.contains("# Budget"));
        assert!(content.trim().ends_with("Confidential"));
        assert!(content.contains("**Profit**") && !content.contains("removed"));
        assert!(content.contains("| Amount |\n| --- |\n| 123 |"));
        let Some(PreviewImage::Word(images)) = &preview.image else {
            panic!("missing Word media")
        };
        assert_eq!(images.0.len(), 1);
        assert_eq!(images.0["word-image-0"].size(), Some([64, 64]));
        let rt = runtime(preview);
        rect(&rt, "file-preview-markdown");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.label.as_deref() == Some("Embedded picture")
                    && e.rect[2] == 64.
                    && e.rect[3] == 64.),
            "Word image should be drawn at its intrinsic size"
        );
        let capped = read_file("budget.docx", &bytes, 20);
        assert!(capped.truncated && capped.error.is_some() && capped.image.is_none());
    }

    fn two_page_pdf() -> Vec<u8> {
        let mut data = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        let page = |content| {
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 80] /Resources << >> /Contents {content} 0 R >>"
            )
        };
        let fill = |color: &str| {
            let stream = format!("{color} rg 0 0 100 80 re f\n");
            format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len())
        };
        for object in [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string(),
            page(5),
            page(6),
            fill("1 0 0"),
            fill("0 1 0"),
        ] {
            offsets.push(data.len());
            data.push_str(&format!("{} 0 obj\n{object}\nendobj\n", offsets.len()));
        }
        let xref = data.len();
        data.push_str("xref\n0 7\n0000000000 65535 f \n");
        for offset in offsets {
            data.push_str(&format!("{offset:010} 00000 n \n"));
        }
        data.push_str(&format!(
            "trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        ));
        data.into_bytes()
    }

    fn page(rt: &Runtime<AppState>) -> &PdfPreview {
        let Some(PreviewImage::Pdf(pdf)) = &rt.state.active_file_preview.as_ref().unwrap().image
        else {
            panic!("missing PDF page")
        };
        pdf
    }

    #[test]
    fn pdf_navigation_uses_the_open_snapshot_and_zooms() {
        let bytes = two_page_pdf();
        let mut rt = runtime(read_file("report.pdf", &bytes, DEFAULT_PREVIEW_MAX_BYTES));
        let fitted = rect(&rt, "pdf-page");
        assert_eq!((page(&rt).page, page(&rt).count), (0, 2));
        assert_eq!(&page(&rt).pixels.rgba()[..4], &[255, 0, 0, 255]);
        click(&mut rt, "pdf-zoom");
        assert!(page(&rt).magnified);
        assert!(
            rect(&rt, "pdf-page")[2] > fitted[2],
            "zoom must enlarge the page"
        );
        click(&mut rt, "pdf-next");
        assert!(rt.state.active_file_preview_request_id.is_some());
        let start = Instant::now();
        while rt.state.active_file_preview_request_id.is_some() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "page worker did not respond"
            );
            if let Ok(event) = rt.state.services.event_rx.try_recv() {
                rt.state.apply_store_event(event);
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert_eq!(page(&rt).page, 1);
        assert!(page(&rt).magnified);
        assert_eq!(&page(&rt).pixels.rgba()[..4], &[0, 255, 0, 255]);
    }

    #[test]
    fn invalid_or_incomplete_documents_do_not_start_the_viewer() {
        for name in ["report.pdf", "notes.docx"] {
            let invalid = read_file(name, b"invalid", 4096);
            assert!(invalid.error.is_some() && invalid.image.is_none());
        }
        let capped = read_file("report.pdf", &two_page_pdf(), 8);
        assert!(capped.truncated && capped.error.is_some() && capped.image.is_none());
        let xml = br#"<!DOCTYPE document [<!ENTITY label "invalid">]><document><body><p><r><t>&label;</t></r></p></body></document>"#;
        let zip = build_stored_zip(&[("word/document.xml", xml)]);
        assert!(
            read_file("bad.docx", &zip, DEFAULT_PREVIEW_MAX_BYTES)
                .error
                .is_some()
        );
    }

    #[test]
    fn markdown_references_use_document_location_and_workspace_boundary() {
        let ws = tempfile::tempdir().unwrap();
        let root = ws.path().to_str();
        let origin = url::Url::from_file_path(ws.path().join("docs/guide.md")).unwrap();
        let image = ws.path().join("sales chart.png");
        fs::write(&image, b"data").unwrap();
        let resolve = |href| {
            attachments::resolve_safe_local_path(&document_reference(Some(&origin), href), root)
        };
        assert_eq!(
            resolve("../sales%20chart.png"),
            Some(cowork_config::canonicalize_sync(&image))
        );
        assert!(resolve("../../outside.png").is_none());
        assert!(resolve("https://example.org/chart.png").is_none());
    }

    #[test]
    fn markdown_and_code_choose_distinct_read_only_views() {
        let md = read_file(
            "notes.markdown",
            b"# Notes\n\n[link](https://example.org)",
            4096,
        );
        rect(&runtime(md), "file-preview-markdown");
        let source = "fn example() {\n    let s = \"~~~~\";\n}\n";
        let (k, _) = crate::theme::build_kit(false, false, false);
        assert!(!source_spans("demo.rs", source, &k).unwrap().is_empty());
        let file = read_file("demo.rs", source.as_bytes(), 4096);
        let rt = runtime(file);
        rect(&rt, "file-preview-code");
        rect(&rt, "file-preview-lines");
    }
}
