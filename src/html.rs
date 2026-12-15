//! The app's PDF and print inputs for the shared HTML renderer.
use crate::model::Document;
use crate::themes::{self, Style, html_color};
use fdl_core::vfs::PathExt as _;
use fdl_html::{Appearance, Labels, color::Hsla, theme::LineStyle};
use std::path::PathBuf;

pub struct Options<'a> {
    pub sub_pages: &'a [String],
    pub style: &'a Style,
}

struct PrintStyle<'a>(&'a Style);

impl Appearance for PrintStyle<'_> {
    fn feishu(&self) -> bool { self.0.feishu }
    fn num(&self, key: &str) -> f32 { self.0.num(key) }
    fn color(&self, key: &str) -> Option<Hsla> { self.0.color(key).map(html_color) }
    fn font(&self, key: &str) -> &str { self.0.font(key) }
    fn doc_font(&self, key: &str) -> &str { themes::doc_font_in(self.0, key) }
    fn len(&self, value: f32) -> f32 { themes::doc_len_in(self.0, value) }
    fn flag(&self, key: &str) -> bool { self.0.flag(key) }
    fn line(&self, key: &str) -> LineStyle { self.0.line(key) }
    fn named(&self, kind: &str, name: &str) -> Option<Hsla> { self.0.named(kind, name).map(html_color) }
    fn callout_border(&self, name: &str) -> Option<Hsla> { self.0.callout_border(name).map(html_color) }
    fn syntax(&self, key: &str) -> Hsla { html_color(themes::active().color(key).unwrap_or_else(|| crate::theme::c(0x8d9096))) }
}

fn print_link(src: &str, name: Option<&str>) -> Option<String> {
    match name {
        Some("") => data_uri(src),
        Some(_) => None,
        None => crate::paste::link_ok(src).then(|| src.to_owned()),
    }
}

fn html_lang(lang: crate::settings::Lang) -> &'static str {
    match lang { crate::settings::Lang::Zh => "zh-CN", l => l.code() }
}

pub fn to_html(doc: &Document, opts: &Options) -> String {
    let library = crate::store::Store::active_dir();
    let lang = html_lang(crate::settings::lang());
    crate::theme::light(|| fdl_html::page(doc, &fdl_html::Options {
        sub_pages: opts.sub_pages, style: &PrintStyle(opts.style), base: &PrintStyle(&Style::plain(false)),
        print_assets: Some(fdl_html::PrintAssets {
            table: &|table| fdl_core::table::block_grid(&library, table),
            board: &|board| fdl_core::whiteboard::svg_in(board, &library),
        }),
        link: &print_link,
        labels: Labels {
            image: crate::settings::tr("图片", "Picture"),
            image_unavailable: crate::settings::tr("图片不可用", "Image unavailable"),
            countdown: ["天", "时", "分", "秒"].map(crate::settings::text),
        },
        now_ms: crate::time::now_ms(),
        lang,
    }))
}

/// An image source as a data URI: local files, and remote images already
/// downloaded for display. Other remote images stay links.
fn data_uri(src: &str) -> Option<String> {
    use base64::Engine;
    if src.starts_with("data:") {
        let encoded = ["data:image/png;base64,", "data:image/jpeg;base64,", "data:image/jpg;base64,", "data:image/gif;base64,", "data:image/webp;base64,", "data:image/bmp;base64,"]
            .iter().find_map(|prefix| src.strip_prefix(prefix))?;
        return (encoded.len() <= 28 * 1024 * 1024 && base64::engine::general_purpose::STANDARD.decode(encoded).is_ok())
            .then(|| src.to_string());
    }
    let remote = src.starts_with("http://") || src.starts_with("https://");
    let read = |p: PathBuf| crate::store::read_bounded(&p, 20 * 1024 * 1024).ok();
    // In the library, as written; else where the page finds it (#751: another top folder, a picture a
    // .md links outside its vault, a path written on another computer), a picture's bytes alone.
    let (bytes, inside) = if remote {
        (crate::editor::image::cached_remote(src).and_then(read), true)
    } else {
        match crate::store::export_path(src).and_then(read) {
            Some(b) => (Some(b), true),
            None => (crate::store::image_path(src).filter(|p| p.fs_is_file()).and_then(read), false),
        }
    };
    let Some(bytes) = bytes else { return remote.then(|| src.replace('"', "%22")) };
    let svg = |b: &[u8]| { let h = String::from_utf8_lossy(&b[..b.len().min(512)]); let h = h.trim_start_matches('\u{feff}').trim_start(); h.starts_with("<svg") || h.starts_with("<?xml") && h.contains("<svg") };
    let mime = match image::guess_format(&bytes) {
        Ok(f) => f.to_mime_type(),
        Err(_) if svg(&bytes) => "image/svg+xml",
        Err(_) if inside => "image/png",
        Err(_) => return None,
    };
    Some(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::*;
    use fdl_html::CSS;

    fn inline(text: &RichText, style: &Style) -> String { fdl_html::inline(text, &PrintStyle(style), &print_link, false) }
    fn sheet(style: &Style) -> String { fdl_html::sheet(&PrintStyle(style), &PrintStyle(&Style::plain(false))) }


    #[test]
    fn exports_reject_active_data_and_unsafe_links() {
        assert!(data_uri("data:text/html;base64,PHNjcmlwdD4=").is_none());
        assert!(data_uri("data:image/svg+xml;base64,PHN2Zz4=").is_none());
        assert!(data_uri("data:image/png;base64,\" onerror=\"alert(1)").is_none());
        assert!(data_uri("data:image/png;base64,aGVsbG8=").is_some());
        let mut text = RichText::default();
        text.push("click", Marks { link: Some("javascript:alert(1)".into()), ..Default::default() });
        assert_eq!(inline(&text, crate::themes::active()), "click");
    }

    /// #751: a picture the page shows from outside the library (an absolute path) is in the PDF; a
    /// file there that isn't a picture is not.
    #[test]
    fn exports_pictures_from_outside_the_library() {
        let dir = fdl_core::vfs::TestDir::new("html-outside-pic");
        std::fs::create_dir_all(&*dir).unwrap();
        let mut png = vec![];
        image::DynamicImage::new_rgba8(2, 2).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        std::fs::write(dir.join("p.png"), &png).unwrap();
        std::fs::write(dir.join("secret.txt"), b"not a picture").unwrap();
        let uri = data_uri(&dir.join("p.png").to_string_lossy()).unwrap();
        assert!(uri.starts_with("data:image/png;base64,"), "{uri}");
        assert!(data_uri(&dir.join("secret.txt").to_string_lossy()).is_none());
        assert!(data_uri(&dir.join("gone.png").to_string_lossy()).is_none());
    }

    /// No script runs in an export (the page says so), and a cell's 垂直对齐 is one of
    /// the four it can be, never text spliced into the style.
    #[test]
    fn exports_forbid_scripts_and_odd_vertical_align() {
        let cell = |v: &str| TableCell { blocks: vec![Block::new(BlockKind::Text, RichText::plain("x"))], bg: None, valign: Some(v.into()), colspan: 1, rowspan: 1 };
        let table = Table { col_widths: vec![100., 100.], header_rows: 0, header_col: false, caption: None, rows: vec![vec![cell("center"), cell("top\"><img src=x onerror=alert(1)><x \"")]], nowrap: vec![] };
        let doc = Document { title: RichText::plain("T"), blocks: vec![Block::new(BlockKind::Table(table), RichText::default())], ..Default::default() };
        let h = to_html(&doc, &Options { sub_pages: &[], style: crate::themes::active() });
        assert!(h.contains("<meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'none'; object-src 'none'; base-uri 'none'\">"));
        assert!(h.contains("vertical-align:middle;"));
        assert!(!h.contains("onerror") && !h.contains("vertical-align:top"), "{h}");
    }

    #[test]
    fn renders_blocks_and_marks() {
        let mut t = RichText::plain("a ");
        t.push("b", Marks { bold: true, text_color: Some(ColorName("red".into())), ..Default::default() });
        let doc = Document {
            title: RichText::plain("T"),
            blocks: vec![
                Block::new(BlockKind::Text, t),
                Block::new(BlockKind::Ordered { seq: None }, RichText::plain("x")),
                Block::new(BlockKind::Ordered { seq: None }, RichText::plain("y")),
                Block::new(BlockKind::SubPageList, RichText::default()),
                Block::new(BlockKind::Raw { tag: "iframe".into(), xml: "<iframe url=\"https://e.x\"/>".into() }, RichText::default()),
            ],
            ..Default::default()
        };
        let h = to_html(&doc, &Options { sub_pages: &["子页".into()], style: crate::themes::active() });
        assert!(h.contains("a <b><span style=\"color:#cb0424;\">b</span></b>"));
        assert!(h.contains(">2.</span>"));
        assert!(h.contains("📄 子页"));
        assert!(h.contains("href=\"https://e.x\""));
    }

    /// Craft exports as the page always has; another theme fills in its own values, the feishu base drawing its checkbox unfilled.
    #[test]
    fn export_css_follows_the_theme() {
        let literal = |s: &str| { let mut out = String::new(); for (i, part) in s.split('$').enumerate() { out.push_str(if i % 2 == 1 { part.split_once(':').map_or(part, |p| p.1) } else { part }) } out };
        assert_eq!(crate::theme::light(|| sheet(&Style::plain(false))), literal(CSS));
        let (craft, _, _) = themes::parse(fdl_html::theme::BUNDLED[0].1, &[]).unwrap();
        assert_eq!(crate::theme::light(|| sheet(&craft)), literal(CSS));
        assert!(literal(CSS).contains("font: 15px/22px -apple-system, \"SF Pro Text\", \"PingFang SC\", sans-serif;"));
        let (notion, _, _) = themes::parse(fdl_html::theme::BUNDLED[2].1, &[]).unwrap();
        let css = crate::theme::light(|| sheet(&notion));
        assert!(css.contains("body { margin: 0; color: #37352f; font: 16px/24px"), "{css}");
        assert!(css.contains("h1.title { font-size: 40px; line-height: 48px;"));
        assert!(css.contains(".h1 { font-size: 30px; line-height: 39px; font-weight: 600; margin-top: 32px; margin-bottom: 4px; }"));
        assert!(css.contains(".b { margin: 8px 0; min-height: 24px; }"));
        assert!(!css.contains("max-width: 708px") && !css.contains('$'));
        let mut text = RichText::default();
        text.push("red", Marks { text_color: Some(ColorName("red".into())), ..Default::default() });
        assert!(inline(&text, &notion).contains("color:#d44c47;"));
        let feishu = Style::plain(true);
        let css = crate::theme::light(|| sheet(&feishu));
        assert!(css.contains(".box.on { background: transparent;"), "{css}");
        // its title is craft's size but its headings aren't: the title stays above the h1, as in the editor
        assert!(css.contains("h1.title { font-size: 34px;") && css.contains(".h1 { font-size: 26px;"), "{css}");
        assert!(css.contains("hr{height:0;background:none;border-top:1px solid"));
    }

    /// 两端对齐随正文段落导出。
    #[test]
    fn exports_justified_paragraphs() {
        let mut p = Block::new(BlockKind::Text, RichText::plain("x"));
        p.align = Align::Justify;
        let doc = Document { title: RichText::plain("T"), blocks: vec![p], ..Default::default() };
        let h = to_html(&doc, &Options { sub_pages: &[], style: crate::themes::active() });
        assert!(h.contains("<div class=\"b\" dir=\"auto\" style=\"text-align:justify\">x</div>"), "{h}");
    }

    #[test]
    fn a_toc_line_prints_the_headings() {
        let html = |md: &str| to_html(&crate::markdown::parse_file(md, "t", None), &Options { sub_pages: &[], style: crate::themes::active() });
        let h = html("[TOC]\n\n# One\n\n## Two & more\n\ntext\n");
        assert!(!h.contains("[TOC]"), "{h}");
        assert!(h.contains("padding-inline-start:0em\">One</div>") && h.contains("padding-inline-start:1.5em\">Two &amp; more</div>"), "{h}");
        // nothing to list: the line as it is
        assert!(html("[TOC]\n\ntext\n").contains("[TOC]"));
    }

    /// Two `[TOC]` lines list the same headings; one in a code block is the code it is; a heading's markup is never spliced in.
    #[test]
    fn toc_lines_print_safely_wherever_they_stand() {
        let html = |md: &str| to_html(&crate::markdown::parse_file(md, "t", None), &Options { sub_pages: &[], style: crate::themes::active() });
        let h = html("[TOC]\n\n# One\n\n[toc]\n\n```\n[TOC]\n```\n");
        assert_eq!(h.matches("padding-inline-start:0em\">One</div>").count(), 2, "{h}");
        assert_eq!(h.matches("[TOC]").count(), 1, "{h}");
        let h = html("[TOC]\n\n# a \\<img src=x onerror=alert(1)\\>\n");
        assert!(!h.contains("<img src=x"), "{h}");
    }

    #[test]
    fn exports_rtl_direction_and_logical_css() {
        let mut quote = Block::new(BlockKind::Quote, RichText::default());
        quote.children.push(Block::new(BlockKind::Text, RichText::plain("اقتباس عربي")));
        let mut callout = Block::new(BlockKind::Callout { emoji: "💡".into(), bg: None, border: None, text_color: None, md: None }, RichText::default());
        callout.children.push(Block::new(BlockKind::Text, RichText::plain("تنبيه مهم")));
        let mut list = Block::new(BlockKind::Ordered { seq: None }, RichText::plain("عنصر أول"));
        list.children.push(Block::new(BlockKind::Ordered { seq: None }, RichText::plain("عنصر فرعي")));
        let doc = Document {
            title: RichText::plain("ملاحظة عربية"),
            blocks: vec![
                Block::new(BlockKind::Text, RichText::plain("فقرة عربية")),
                quote,
                callout,
                list,
                Block::new(BlockKind::code("Rust"), RichText::plain("// تعليق")),
            ],
            ..Default::default()
        };
        let h = to_html(&doc, &Options { sub_pages: &[], style: crate::themes::active() });
        assert!(h.contains(&format!("<html lang=\"{}\">", html_lang(crate::settings::lang()))));
        assert_eq!(html_lang(crate::settings::Lang::Zh), "zh-CN");
        assert_eq!(html_lang(crate::settings::Lang::Ar), "ar");
        assert!(h.contains("border-inline-start:"));
        assert!(h.contains("padding-inline-start:"));
        assert!(h.contains("margin-inline-end:"));
        assert!(h.contains("text-align: start;"));
        assert!(h.contains("<h1 class=\"title\" dir=\"auto\">ملاحظة عربية</h1>"));
        assert!(h.contains("<div class=\"b\" dir=\"auto\">فقرة عربية</div>"));
        assert!(h.contains("<div class=\"quote\" dir=\"rtl\">"));
        assert!(h.contains("<div class=\"callout\" dir=\"rtl\""));
        assert!(h.contains("<div class=\"li\" dir=\"rtl\">"));
        assert!(h.contains("<pre dir=\"ltr\">"));
    }
}
