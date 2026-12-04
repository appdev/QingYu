//! 画廊卡片的「迷你页」：从正文开头抽出若干块（标题、段落、列表、待办、引用、代码），
//! 只认行首语法和常见行内标记，不做完整的 Markdown 解析。
//! 前端 `src/document-text.ts` 的 `cardPreview` 是同一套规则，两边共用
//! `tests/fixtures/card-preview.json` 做对照，改一边要同步另一边。

use super::search::markdown_body;
use super::DiskLibrary;
use regex::Regex;
use serde::Serialize;
use std::sync::OnceLock;

/// 卡片和列表摘要只看正文开头这么多字节，几十 MB 的笔记也不会整篇扫描。
pub(crate) const PREVIEW_SCAN_BYTES: usize = 32 * 1024;
const MAX_BLOCKS: usize = 14;
const MAX_BLOCK_CHARS: usize = 120;
const MAX_CODE_LINES: usize = 4;
const MAX_IMAGES: usize = 3;
/// 前几块里出现的图片才当封面，太靠后的图在缩略图里本来也看不到。
const IMAGE_BLOCKS: usize = 3;
/// 单次请求最多取这么多篇，前端按可见行分批要。
pub(crate) const MAX_PREVIEW_IDS: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PreviewKind {
    Heading,
    Paragraph,
    Bullet,
    Ordered,
    Task,
    Quote,
    Code,
    Rule,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &u8) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PreviewSpan {
    pub text: String,
    #[serde(skip_serializing_if = "is_false")]
    pub strong: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub em: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub strike: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub code: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub link: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PreviewBlock {
    pub kind: PreviewKind,
    #[serde(skip_serializing_if = "is_zero")]
    pub depth: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub spans: Vec<PreviewSpan>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct NotePreview {
    pub blocks: Vec<PreviewBlock>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CardPreview {
    pub id: String,
    pub updated_at: f64,
    #[serde(flatten)]
    pub preview: NotePreview,
}

/// 截到不超过 `limit` 字节，并退到完整字符的边界上。
pub(crate) fn bounded(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).unwrap())
}

fn fence_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    re(&RE, r"^\s*(`{3,}|~{3,})")
}
fn math_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    re(&RE, r"^\s*\$\$\s*$")
}
fn skip_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // 表格分隔行和 setext 标题的下划线，卡片里不显示。
    re(
        &RE,
        r"^[ \t]*(?:=+|\|?(?:[ \t]*:?-+:?[ \t]*\|)+(?:[ \t]*:?-+:?[ \t]*)?)[ \t]*$",
    )
}
fn rule_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    re(
        &RE,
        r"^\s*(?:(?:-[ \t]*){3,}|(?:\*[ \t]*){3,}|(?:_[ \t]*){3,})$",
    )
}
fn heading_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    re(&RE, r"^[ \t]{0,3}(#{1,6})[ \t]+(.*)$")
}
fn task_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    re(&RE, r"^([ \t]*)[-*+][ \t]+\[([ xX])\](?:[ \t]+(.*))?$")
}
fn bullet_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    re(&RE, r"^([ \t]*)[-*+][ \t]+(.*)$")
}
fn ordered_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    re(&RE, r"^([ \t]*)([0-9]{1,9})[.)][ \t]+(.*)$")
}
fn quote_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    re(&RE, r"^[ \t]*(?:>[ \t]?)+(.*)$")
}
fn table_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    re(&RE, r"^[ \t]*\|(.*)\|[ \t]*$")
}
fn inline_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    re(
        &RE,
        r"(!?)\[\[([^\[\]\r\n]+)\]\]|(!?)\[((?:\\.|[^\]\\])*)\]\(\s*(<[^>]+>|[^\s)]*)[^)]*\)|<img\b[^>]*?\bsrc\s*=\s*[\x22']([^\x22']+)[\x22'][^>]*>|<[^>]+>",
    )
}
fn image_ext_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    re(
        &RE,
        r"(?i)\.(?:png|jpe?g|gif|webp|heic|heif|avif|bmp|tiff?)(?:[?#]|$)",
    )
}
fn escape_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    re(&RE, r"\\([!-/:-@\[-`{-~])")
}

fn is_local_image(target: &str) -> bool {
    let t = target.trim();
    if t.is_empty() || t.starts_with('#') || t.starts_with("//") {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    let remote = [
        "http://",
        "https://",
        "data:",
        "mailto:",
        "blob:",
        "javascript:",
    ]
    .iter()
    .any(|scheme| lower.starts_with(scheme));
    !remote && image_ext_re().is_match(t)
}

/// 缩进宽度按制表符 4 格计，每 2 格算一层，最多 3 层。
fn depth_of(indent: &str) -> u8 {
    let width: usize = indent.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
    (width / 2).min(3) as u8
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Style {
    strong: bool,
    em: bool,
    strike: bool,
    code: bool,
    link: bool,
}

struct SpanBuilder {
    spans: Vec<PreviewSpan>,
    chars: usize,
}

impl SpanBuilder {
    fn new() -> Self {
        Self {
            spans: Vec::new(),
            chars: 0,
        }
    }

    fn full(&self) -> bool {
        self.chars >= MAX_BLOCK_CHARS
    }

    fn push(&mut self, c: char, style: Style) {
        if self.full() {
            return;
        }
        self.chars += 1;
        if let Some(last) = self.spans.last_mut() {
            let same = last.strong == style.strong
                && last.em == style.em
                && last.strike == style.strike
                && last.code == style.code
                && last.link == style.link;
            if same {
                last.text.push(c);
                return;
            }
        }
        self.spans.push(PreviewSpan {
            text: c.to_string(),
            strong: style.strong,
            em: style.em,
            strike: style.strike,
            code: style.code,
            link: style.link,
        });
    }

    fn push_str(&mut self, text: &str, style: Style) {
        for c in text.chars() {
            self.push(c, style);
        }
    }

    /// 合并空白、去掉首尾空白后的片段；全是空白就返回空。
    fn finish(self) -> Vec<PreviewSpan> {
        let mut spans: Vec<PreviewSpan> = Vec::new();
        let mut last_space = true;
        for span in self.spans {
            let mut text = String::new();
            for c in span.text.chars() {
                let space = c.is_whitespace() && !span.code;
                if space {
                    if !last_space {
                        text.push(' ');
                    }
                } else {
                    text.push(c);
                }
                last_space = space;
            }
            if !text.is_empty() {
                spans.push(PreviewSpan { text, ..span });
            }
        }
        if let Some(last) = spans.last_mut() {
            let trimmed = last.text.trim_end_matches(' ').len();
            last.text.truncate(trimmed);
            if last.text.is_empty() {
                spans.pop();
            }
        }
        spans
    }
}

fn word_char(c: Option<char>) -> bool {
    c.is_some_and(char::is_alphanumeric)
}

/// 处理强调、删除线、行内代码和转义；`*` `_` `~` 只在能配对的位置生效。
fn emphasis(text: &str, style: &mut Style, out: &mut SpanBuilder) {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() && !out.full() {
        let c = chars[i];
        let prev = i.checked_sub(1).map(|p| chars[p]);
        if c == '\\' && i + 1 < chars.len() && chars[i + 1].is_ascii_punctuation() {
            out.push(chars[i + 1], *style);
            i += 2;
            continue;
        }
        if c == '`' {
            let run = chars[i..].iter().take_while(|&&x| x == '`').count();
            let close = (i + run..chars.len()).find(|&j| {
                chars[j..].iter().take_while(|&&x| x == '`').count() == run
                    && (j == 0 || chars[j - 1] != '`')
            });
            if let Some(end) = close {
                let inner: String = chars[i + run..end].iter().collect();
                let code = Style {
                    code: true,
                    ..*style
                };
                out.push_str(inner.trim(), code);
                i = end + run;
            } else {
                for _ in 0..run {
                    out.push('`', *style);
                }
                i += run;
            }
            continue;
        }
        if matches!(c, '*' | '_' | '~') {
            let run = chars[i..].iter().take_while(|&&x| x == c).count();
            let before = prev;
            let after = chars.get(i + run).copied();
            let opens = after.is_some_and(|a| !a.is_whitespace());
            let closes = before.is_some_and(|b| !b.is_whitespace());
            // 词中间的下划线（snake_case）不算强调。
            let intraword = c == '_' && word_char(before) && word_char(after);
            let mut used = 0;
            if !intraword {
                if c == '~' && run >= 2 && ((style.strike && closes) || (!style.strike && opens)) {
                    style.strike = !style.strike;
                    used = 2;
                } else if c != '~'
                    && run >= 2
                    && ((style.strong && closes) || (!style.strong && opens))
                {
                    style.strong = !style.strong;
                    used = 2;
                } else if c != '~' && run == 1 && ((style.em && closes) || (!style.em && opens)) {
                    style.em = !style.em;
                    used = 1;
                }
            }
            if used == 0 {
                for _ in 0..run {
                    out.push(c, *style);
                }
                i += run;
            } else {
                i += used;
            }
            continue;
        }
        out.push(c, *style);
        i += 1;
    }
}

fn unescape(text: &str) -> String {
    escape_re().replace_all(text, "$1").into_owned()
}

/// 一行的行内内容转成带样式的片段，顺便收集本地图片。
fn inline_spans(text: &str, images: &mut Vec<String>) -> Vec<PreviewSpan> {
    let mut out = SpanBuilder::new();
    let mut style = Style::default();
    let mut cursor = 0;
    for caps in inline_re().captures_iter(text) {
        let whole = caps.get(0).unwrap();
        emphasis(&text[cursor..whole.start()], &mut style, &mut out);
        cursor = whole.end();
        if let Some(inside) = caps.get(2) {
            // [[目标|别名]]；![[...]] 是嵌入，不当文字显示，是本地图片就收作封面候选。
            let inside = inside.as_str();
            if caps.get(1).is_some_and(|m| !m.as_str().is_empty()) {
                let target = inside.split('|').next().unwrap_or_default().trim();
                if is_local_image(target) && images.len() < MAX_IMAGES {
                    images.push(target.to_string());
                }
                continue;
            }
            let mut parts = inside.splitn(2, '|');
            let target = parts.next().unwrap_or_default();
            let alias = parts.next().map(str::trim).filter(|a| !a.is_empty());
            let label = alias.unwrap_or_else(|| {
                let last = target.rsplit('/').next().unwrap_or(target).trim();
                if last.is_empty() {
                    target
                } else {
                    last
                }
            });
            out.push_str(
                label,
                Style {
                    link: true,
                    ..style
                },
            );
        } else if let Some(label) = caps.get(4) {
            if caps.get(3).is_some_and(|m| !m.as_str().is_empty()) {
                let target = caps.get(5).map_or("", |m| m.as_str());
                let target = target.trim_start_matches('<').trim_end_matches('>');
                if is_local_image(target) && images.len() < MAX_IMAGES {
                    images.push(target.to_string());
                }
                continue;
            }
            out.push_str(
                &unescape(label.as_str()),
                Style {
                    link: true,
                    ..style
                },
            );
        } else if let Some(src) = caps.get(6) {
            if is_local_image(src.as_str()) && images.len() < MAX_IMAGES {
                images.push(src.as_str().to_string());
            }
        }
    }
    emphasis(&text[cursor..], &mut style, &mut out);
    out.finish()
}

fn text_block(
    kind: PreviewKind,
    depth: u8,
    text: &str,
    images: &mut Vec<String>,
) -> Option<PreviewBlock> {
    let spans = inline_spans(text, images);
    (!spans.is_empty()).then_some(PreviewBlock {
        kind,
        depth,
        level: None,
        checked: None,
        spans,
    })
}

/// 从笔记正文抽出卡片迷你页需要的块和封面候选图。
pub(crate) fn note_preview(source: &str) -> NotePreview {
    let body = bounded(markdown_body(source), PREVIEW_SCAN_BYTES);
    let mut blocks: Vec<PreviewBlock> = Vec::new();
    let mut images: Vec<String> = Vec::new();
    let mut fence: Option<(String, Vec<String>)> = None;
    let mut math = false;

    for line in body.lines() {
        if blocks.len() >= MAX_BLOCKS {
            break;
        }
        let mut sink: Vec<String> = Vec::new();
        let image_slot = if blocks.len() < IMAGE_BLOCKS {
            &mut images
        } else {
            &mut sink
        };

        if let Some((marker, lines)) = fence.as_mut() {
            let close = fence_re()
                .captures(line)
                .and_then(|c| c.get(1))
                .is_some_and(|m| m.as_str().starts_with(marker.as_str()));
            if close {
                let (_, lines) = fence.take().unwrap();
                push_code(&mut blocks, lines);
            } else if lines.len() < MAX_CODE_LINES {
                lines.push(line.to_string());
            }
            continue;
        }
        if math {
            math = !math_re().is_match(line);
            continue;
        }
        if let Some(caps) = fence_re().captures(line) {
            let marker = caps.get(1).unwrap().as_str();
            fence = Some((
                marker
                    .chars()
                    .next()
                    .unwrap()
                    .to_string()
                    .repeat(marker.len()),
                Vec::new(),
            ));
            continue;
        }
        if math_re().is_match(line) {
            math = true;
            continue;
        }
        if line.trim().is_empty() || skip_re().is_match(line) {
            continue;
        }
        if rule_re().is_match(line) {
            blocks.push(PreviewBlock {
                kind: PreviewKind::Rule,
                depth: 0,
                level: None,
                checked: None,
                spans: Vec::new(),
            });
            continue;
        }
        let block = if let Some(c) = heading_re().captures(line) {
            let level = c[1].len() as u32;
            let text = c[2].trim_end().trim_end_matches('#');
            text_block(PreviewKind::Heading, 0, text, image_slot).map(|b| PreviewBlock {
                level: Some(level),
                ..b
            })
        } else if let Some(c) = task_re().captures(line) {
            let checked = &c[2] != " ";
            let text = c.get(3).map_or("", |m| m.as_str());
            let spans = inline_spans(text, image_slot);
            Some(PreviewBlock {
                kind: PreviewKind::Task,
                depth: depth_of(&c[1]),
                level: None,
                checked: Some(checked),
                spans,
            })
        } else if let Some(c) = bullet_re().captures(line) {
            text_block(PreviewKind::Bullet, depth_of(&c[1]), &c[2], image_slot)
        } else if let Some(c) = ordered_re().captures(line) {
            let number = c[2].parse::<u32>().ok();
            text_block(PreviewKind::Ordered, depth_of(&c[1]), &c[3], image_slot)
                .map(|b| PreviewBlock { level: number, ..b })
        } else if let Some(c) = quote_re().captures(line) {
            text_block(PreviewKind::Quote, 0, &c[1], image_slot)
        } else if let Some(c) = table_re().captures(line) {
            let cells: Vec<&str> = c[1]
                .split('|')
                .map(str::trim)
                .filter(|cell| !cell.is_empty())
                .collect();
            text_block(PreviewKind::Paragraph, 0, &cells.join(" · "), image_slot)
        } else {
            text_block(PreviewKind::Paragraph, 0, line, image_slot)
        };
        if let Some(block) = block {
            blocks.push(block);
        }
    }
    if let Some((_, lines)) = fence.take() {
        if blocks.len() < MAX_BLOCKS {
            push_code(&mut blocks, lines);
        }
    }
    NotePreview { blocks, images }
}

impl DiskLibrary {
    /// 按传入顺序返回这些笔记的迷你页；找不到的 id 直接跳过，多出上限的部分不处理。
    pub(crate) fn card_previews(&self, ids: &[String]) -> Vec<CardPreview> {
        ids.iter()
            .take(MAX_PREVIEW_IDS)
            .filter_map(|id| self.data.notes.iter().find(|note| &note.id == id))
            .map(|note| CardPreview {
                id: note.id.clone(),
                updated_at: note.updated_at,
                preview: note_preview(&note.source),
            })
            .collect()
    }
}

fn push_code(blocks: &mut Vec<PreviewBlock>, lines: Vec<String>) {
    let text: String = lines.join("\n").chars().take(MAX_BLOCK_CHARS).collect();
    if text.trim().is_empty() {
        return;
    }
    let span = PreviewSpan {
        text,
        ..PreviewSpan::default()
    };
    blocks.push(PreviewBlock {
        kind: PreviewKind::Code,
        depth: 0,
        level: None,
        checked: None,
        spans: vec![span],
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_stops_on_a_char_boundary() {
        let text = "a轻羽";
        assert_eq!(bounded(text, 2), "a");
        assert_eq!(bounded(text, 4), "a轻");
        assert_eq!(bounded(text, 100), text);
    }

    /// 和前端共用的对照用例：每条输入的 JSON 结果必须一字不差。
    #[test]
    fn matches_shared_fixture() {
        let fixture: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../../tests/fixtures/card-preview.json"))
                .unwrap();
        for case in fixture {
            let source = case["source"].as_str().unwrap();
            let actual = serde_json::to_value(note_preview(source)).unwrap();
            assert_eq!(actual, case["expected"], "case: {}", case["name"]);
        }
    }

    #[test]
    fn only_scans_the_first_32_kib() {
        let mut source = "开头\n".to_string();
        source.push_str(&"x".repeat(PREVIEW_SCAN_BYTES));
        source.push_str("\n![](late.png)\n# 末尾标题\n");
        let preview = note_preview(&source);
        assert!(preview.images.is_empty());
        assert!(preview
            .blocks
            .iter()
            .all(|b| b.kind != PreviewKind::Heading));
    }
}
