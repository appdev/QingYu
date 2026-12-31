//! 画板 as a block and as a file: an Excalidraw scene (`board::*`) inside a
//! document (`<whiteboard type="excalidraw" height="…">` holding the compact
//! scene JSON) or a standalone `.excalidraw` file (the official JSON). Reading
//! goes through `board::restore`, writing through `board::json`; deleted
//! elements are left out, as upstream's export does. See
//! docs/design/whiteboard-excalidraw.md (存储).

use crate::board::export_svg::{SvgExportOpts, export_to_svg};
use crate::board::json::{serialize_as_json, serialize_scene};
use crate::board::restore::{RestoreOpts, load_file, load_scene};
use crate::board::text_measure::{Font, Measure};
use crate::board::types::{Element, FileData};
use std::collections::BTreeMap;

/// The app state that travels with a file (`cleanAppStateForExport`: the
/// `export: true` fields of `APP_STATE_STORAGE_CONF`).
#[derive(Clone, Debug, PartialEq)]
pub struct ExportedAppState {
    pub view_background_color: String,
    pub grid_size: f64,
    pub grid_step: f64,
    pub grid_mode_enabled: bool,
    /// `lockedMultiSelections`: the groups a lock of several elements made
    /// (`actions::lock`), so they unlock as one.
    pub locked_multi_selections: std::collections::BTreeSet<String>,
}

impl Default for ExportedAppState {
    fn default() -> Self {
        ExportedAppState {
            view_background_color: crate::board::consts::COLOR_WHITE.into(),
            grid_size: crate::board::consts::DEFAULT_GRID_SIZE,
            grid_step: crate::board::consts::DEFAULT_GRID_STEP as f64,
            grid_mode_enabled: false,
            locked_multi_selections: Default::default(),
        }
    }
}

/// A new block's height in the page, px.
pub const DEFAULT_HEIGHT: f32 = 360.;
/// What `.excalidraw` files we write say made them (`source`).
pub const FILE_SOURCE: &str = "https://quiet.md";

/// One scene. Documents keep only `elements` and `files`; a `.excalidraw`
/// file also keeps `app` (canvas color, grid). `height` is the block's
/// height in the page (files ignore it).
#[derive(Clone, Debug, PartialEq)]
pub struct Board {
    /// Non-deleted, in z-order (fractional-index order).
    pub elements: Vec<Element>,
    pub files: BTreeMap<String, FileData>,
    pub app: ExportedAppState,
    pub height: f32,
}

impl Default for Board {
    fn default() -> Self { Board { elements: vec![], files: BTreeMap::new(), app: ExportedAppState::default(), height: DEFAULT_HEIGHT } }
}

impl Board {
    fn new(elements: Vec<Element>, files: BTreeMap<String, FileData>, app: ExportedAppState, height: f32) -> Board {
        Board { elements: elements.into_iter().filter(|e| !e.is_deleted).collect(), files, app, height }
    }

    /// The document form (`{"elements":[…],"files":{…}}`); None when it isn't
    /// scene JSON (the element then stays as it came).
    pub fn from_scene(json: &str, height: f32) -> Option<Board> {
        let d = load_scene(json, &RestoreOpts::load()).ok()?;
        Some(Board::new(d.elements, d.files, d.app_state, height))
    }

    pub fn scene_json(&self) -> String { serialize_scene(&self.elements, &self.files, &self.app) }

    /// A `.excalidraw` file.
    pub fn from_file(json: &str) -> anyhow::Result<Board> {
        let d = load_file(json, &RestoreOpts::load()).map_err(anyhow::Error::msg)?;
        Ok(Board::new(d.elements, d.files, d.app_state, DEFAULT_HEIGHT))
    }

    pub fn file_json(&self) -> String { serialize_as_json(&self.elements, &self.app, &self.files, FILE_SOURCE) + "\n" }

    /// `getSceneVersion` plus the count: changes whenever an element does.
    /// Caches (thumbnails, `hash_block`) key on it.
    pub fn version(&self) -> u64 {
        self.elements.iter().fold(self.elements.len() as u64, |n, e| n.wrapping_mul(31).wrapping_add(e.version as u64 ^ e.version_nonce as u64))
    }

    /// What search sees: text elements' original text and frame names.
    pub fn plain_text(&self) -> String {
        let mut out: Vec<&str> = vec![];
        for e in &self.elements {
            if let Some(t) = e.text() && !t.original_text.trim().is_empty() { out.push(&t.original_text); }
            if let Some(n) = e.frame_name().filter(|n| !n.trim().is_empty()) { out.push(n); }
        }
        out.join("\n")
    }

    /// A standalone SVG (Markdown / HTML export): `href` turns an image file
    /// into what its `<image href>` says (None: left out).
    pub fn svg(&self, m: &dyn Measure, href: &dyn Fn(&FileData) -> Option<String>) -> String {
        let opts = SvgExportOpts { background: self.app.view_background_color.clone(), image_href: Some(href), ..Default::default() };
        export_to_svg(&self.elements, &self.files, m, &opts)
    }

    /// The image export dialog's SVG (`exportToSvg` with its options): the
    /// pictures as their data URLs (pass a board `with_inline_files`), the
    /// scene in `<metadata>` when `o.embed_scene` (`exportEmbedScene`).
    pub fn export_svg(&self, m: &dyn Measure, o: &ImageExport) -> String {
        let opts = SvgExportOpts { background: self.app.view_background_color.clone(), paint_background: o.background, dark: o.dark, exporting_frame: o.frame.clone(), scale: o.scale, ..Default::default() };
        let svg = export_to_svg(&self.elements, &self.files, m, &opts);
        if !o.embed_scene { return svg; }
        svg.replacen("<metadata></metadata>", &format!("<metadata>{}</metadata>", crate::board::encode::encode_svg_base64_payload(&self.file_json())), 1)
    }

    /// Board JSON copied from a board (ours or excalidraw.com's
    /// `excalidraw/clipboard`), or a whole `.excalidraw` file, pasted into a
    /// document's body: a board block holding those elements (and the file's
    /// canvas). None for any other text, or JSON without elements.
    pub fn from_clipboard(text: &str) -> Option<Board> {
        use crate::board::consts::{EXPORT_DATA_TYPE_CLIPBOARD, EXPORT_DATA_TYPE_EXCALIDRAW};
        let t = text.trim().trim_start_matches('\u{feff}').trim_start();
        if !t.starts_with('{') { return None; }
        let v: serde_json::Value = serde_json::from_str(t).ok()?;
        let ty = v.get("type").and_then(serde_json::Value::as_str)?;
        if v.get("elements").is_none_or(|e| !e.is_array()) { return None; }
        let opts = RestoreOpts::load();
        let (elements, app) = match ty {
            EXPORT_DATA_TYPE_EXCALIDRAW => (crate::board::restore::restore_elements(v.get("elements"), None, &opts), crate::board::restore::restore_app_state(v.get("appState"), None)),
            EXPORT_DATA_TYPE_CLIPBOARD => (crate::board::restore::restore_elements(v.get("elements"), None, &opts), ExportedAppState::default()),
            // (skeletons, `excalidraw-api/clipboard`, need a text measurer: only a board takes them)
            _ => return None,
        };
        let b = Board::new(elements, crate::board::restore::restore_files(v.get("files")), app, DEFAULT_HEIGHT);
        (!b.elements.is_empty()).then_some(b)
    }

    /// The image files that hold their picture inline (`dataURL`) and have
    /// no library file yet: what a paste or an opened file brings in, to go
    /// into `.assets` (`store_inline_files`).
    pub fn inline_file_ids(&self) -> Vec<String> { self.files.iter().filter(|(_, f)| f.data_url.is_some()).map(|(k, _)| k.clone()).collect() }
}

/// The image export dialog's choices (`appState.export*`, `exportingFrame`).
#[derive(Clone, Debug, PartialEq)]
pub struct ImageExport {
    /// `exportBackground`: the canvas color behind (else transparent).
    pub background: bool,
    /// `exportWithDarkMode`.
    pub dark: bool,
    /// `exportEmbedScene`: the scene inside the picture, so it opens again as elements.
    pub embed_scene: bool,
    /// `exportScale`: 1, 2 or 3.
    pub scale: f64,
    /// The single frame selected, exported on its own (`exportingFrame`).
    pub frame: Option<String>,
}

impl Default for ImageExport {
    fn default() -> Self { ImageExport { background: true, dark: false, embed_scene: false, scale: 1., frame: None } }
}

/// A data URL's bytes and the file extension its type takes in `.assets`
/// (`png`, `jpg`, `gif`, `webp`, `bmp`, `svg`); None for anything else.
pub fn data_url_bytes(url: &str) -> Option<(Vec<u8>, &'static str)> {
    let (head, b64) = inline_parts(url)?;
    let ext = match head.split(';').next()?.trim().to_ascii_lowercase().as_str() {
        "image/png" => "png", "image/jpeg" | "image/jpg" => "jpg", "image/gif" => "gif", "image/webp" => "webp", "image/bmp" | "image/x-ms-bmp" => "bmp",
        "image/svg+xml" => "svg", _ => return None,
    };
    Some((inline_bytes(b64)?, ext))
}

/// Renderers sniff the bytes even for images without a known attachment extension.
pub fn inline_picture_bytes(url: &str) -> Option<Vec<u8>> {
    inline_bytes(inline_parts(url)?.1)
}

fn inline_parts(url: &str) -> Option<(&str, &str)> {
    let (header, data) = url.trim().split_once(',')?;
    let (scheme, meta) = header.split_once(':')?;
    let (mime, encoding) = meta.rsplit_once(';')?;
    (scheme.eq_ignore_ascii_case("data") && encoding.eq_ignore_ascii_case("base64")).then_some((mime, data))
}

fn inline_bytes(data: &str) -> Option<Vec<u8>> {
    use base64::{Engine, engine::general_purpose::{STANDARD, STANDARD_NO_PAD}};
    use std::borrow::Cow;
    // Wrapping can even split a percent escape. Decode the URL once, preserving literal '+'.
    let mut payload = Cow::Borrowed(data);
    if data.bytes().any(|b| b.is_ascii_whitespace()) {
        payload.to_mut().retain(|c| !c.is_ascii_whitespace());
    }
    if payload.contains('%') {
        let mut decoded = crate::paste::percent_decode(&payload);
        decoded.retain(|c| !c.is_ascii_whitespace());
        payload = Cow::Owned(decoded);
    }
    if payload.is_empty() { return None }
    let engine = if payload.ends_with('=') { &STANDARD } else { &STANDARD_NO_PAD };
    engine.decode(payload.as_bytes()).ok()
}

/// A `.excalidraw` file as a document: titled by its file name, holding
/// the one board.
pub fn parse_file(text: &str, title: &str) -> anyhow::Result<crate::model::Document> {
    let bd = if text.trim().is_empty() { Board::default() } else { Board::from_file(text)? };
    Ok(file_doc(bd, title))
}

pub fn file_doc(bd: Board, title: &str) -> crate::model::Document {
    use crate::model::*;
    Document { title: RichText::plain(title), blocks: vec![Block::new(BlockKind::Board(std::sync::Arc::new(bd)), RichText::default())], ..Default::default() }
}

/// The board of a document opened from a `.excalidraw` file (its first
/// top-level one).
pub fn board_of(doc: &crate::model::Document) -> Option<&Board> {
    doc.blocks.iter().find_map(|b| if let crate::model::BlockKind::Board(bd) = &b.kind { Some(&**bd) } else { None })
}

/// `parse_file` reversed: the official JSON.
pub fn write_file(doc: &crate::model::Document) -> String { board_of(doc).cloned().unwrap_or_default().file_json() }

/// Text widths without a font system (export): wide characters one em,
/// others 0.55 em. The app measures with GPUI instead.
pub struct ApproxMeasure;
impl Measure for ApproxMeasure {
    fn line_width(&self, text: &str, font: Font) -> f64 {
        text.chars().map(|c| if unicode_width::UnicodeWidthChar::width(c).unwrap_or(1) >= 2 { 1. } else { 0.55 }).sum::<f64>() * font.size
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FIXTURE: &str = include_str!("../tests/fixtures/board/all-elements.excalidraw");

    #[test]
    fn file_and_scene_forms_round_trip() {
        let b = Board::from_file(FIXTURE).unwrap();
        assert!(!b.elements.is_empty());
        assert_eq!(Board::from_file(&b.file_json()).unwrap(), b);
        let s = Board::from_scene(&b.scene_json(), 300.).unwrap();
        assert_eq!((&s.elements, &s.files, s.height), (&b.elements, &b.files, 300.));
        assert_eq!(s.scene_json(), b.scene_json());
        let text = b.plain_text();
        assert!(text.contains("Hello world") && text.contains("Group A"), "{text}");
        assert!(Board::from_scene("[1]", 1.).is_none() && Board::from_scene("nope", 1.).is_none());
        assert!(b.svg(&ApproxMeasure, &|_| None).starts_with("<svg"));
    }
}
