//! 跨笔记的检索都在这里做：侧栏搜索、⌘P 正文搜索，以及找出可能引用某篇笔记的候选。
//!
//! 精简模式下前端只拿得到少数几篇正文，这些计算必须在持有全部正文的 Rust 端完成。
//! 每篇笔记的归一化文本按正文哈希缓存，正文不变就一直复用，不用每次按键都把整库重新处理一遍。
//! 文本规则逐条对应前端 `document-text.ts`、`quick-open.ts`、`note-relations.ts` 的写法，改一边要同步改另一边。

use super::{DiskLibrary, Note};
use regex::Regex;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use unicode_normalization::char::{decompose_canonical, is_combining_mark};
use xxhash_rust::xxh3::xxh3_64;

/// 一篇笔记算好的检索数据。`hash` 和 `len` 对不上就说明正文变了，需要重算。
struct Derived {
    hash: u64,
    len: usize,
    /// 整篇正文（含 front matter）折叠后的文本，侧栏搜索和提及预筛选用。
    folded: String,
    /// 正文每一行转成纯文本再折叠，用 `\n` 连起来；第 i 行对应正文第 i 行。
    lines: String,
    /// 正文里所有 `[[...]]` 的链接目标，已按 `titleKey` 规则归一。
    wiki_keys: Vec<String>,
}

#[derive(Default)]
pub(crate) struct SearchIndex(Mutex<HashMap<String, Derived>>);
// 复制出来的笔记库从空缓存开始，用到时再算。
impl Clone for SearchIndex {
    fn clone(&self) -> Self {
        Self::default()
    }
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TextHit {
    pub id: String,
    pub lines: Vec<String>,
    /// 摘录之外还有几行命中，提示文字由前端按界面语言拼。
    pub more: usize,
}

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).unwrap())
}

// JS 的 \s 含 U+FEFF、不含 U+0085，和 Rust 的 \s 正好差这两个字符。
const JS_SPACE: &str = r"[[\s\x{FEFF}]--\x{85}]";

fn line_prefix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let s = JS_SPACE;
        Regex::new(&format!(
            r"^{s}*(?:#{{1,6}}{s}+|>{s}*|[-*+]{s}+(?:\[[ xX]\]{s}*)?|[0-9]+[.)]{s}+)"
        ))
        .unwrap()
    })
}
fn wikilink_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"!?\[\[([^\[\]\r\n]+)\]\]")
}
fn md_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"(!?)\[((?:\\.|[^\]\\])*)\]\([^)]*\)")
}
fn html_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"<[^>]+>")
}
fn markdown_escape_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"\\([!-/:-@\[-`{-~])")
}
fn image_size_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"(?i)\|(?:small|fit|cover)$")
}
fn frontmatter_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"^---\r?\n[\s\S]*?\r?\n(?:---|\.\.\.)(?:\r?\n|$)")
}
fn js_spaces_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(&format!("{JS_SPACE}+")).unwrap())
}

fn is_js_space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

/// `value.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase()`：去掉重音、统一大小写。
pub(crate) fn fold(text: &str) -> String {
    // 纯 ASCII 分解后不变、也没有附加符号，直接转小写；建索引时大部分行走这里。
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    // 附加符号最后都要删掉，NFD 的重排序不影响结果，逐字分解即可，比整串走 NFD 快得多。
    let mut stripped = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            stripped.push(c);
        } else {
            decompose_canonical(c, |part| {
                if !is_combining_mark(part) {
                    stripped.push(part);
                }
            });
        }
    }
    // 整串转小写才会和 JS 一样把词尾的 Σ 转成 ς。
    stripped.to_lowercase()
}

/// 前端 `titleKey`：首尾去空白、连续空白合成一个空格、转小写。
pub(crate) fn title_key(text: &str) -> String {
    js_spaces_re()
        .replace_all(js_trim(text), " ")
        .to_lowercase()
}

/// 前端 `markdownBody`：去掉开头的 front matter。
pub(crate) fn markdown_body(source: &str) -> &str {
    frontmatter_re()
        .find(source)
        .map_or(source, |m| &source[m.end()..])
}

/// 前端 `plainMarkdownLine`：去掉行首标记和行内语法，只留读者看到的文字。
pub(crate) fn plain_markdown_line(line: &str) -> String {
    // 每个替换前先看有没有可能命中的字符，普通文字行不用把五个正则都跑一遍。
    let marker = js_trim(line)
        .starts_with(|c: char| matches!(c, '#' | '>' | '-' | '*' | '+') || c.is_ascii_digit());
    let text = if marker {
        line_prefix_re().replace(line, "")
    } else {
        line.into()
    };
    if !text.contains(['[', '<', '*', '_', '`', '~']) {
        return js_trim(&text).to_string();
    }
    let text = wikilink_re().replace_all(&text, |caps: &regex::Captures| {
        let mut parts = caps[1].split('|');
        let target = parts.next().unwrap_or_default();
        if let Some(alias) = parts.next() {
            let alias = js_trim(alias);
            if !alias.is_empty() {
                return alias.to_string();
            }
        }
        let last = js_trim(target.rsplit('/').next().unwrap_or(target));
        if last.is_empty() { target } else { last }.to_string()
    });
    // 整行只有一张图时，图片说明末尾的尺寸标记（|small 之类）也要去掉。
    let whole = js_trim(&text).to_string();
    let text = md_link_re().replace_all(&text, |caps: &regex::Captures| {
        let label = &caps[2];
        let label = if !caps[1].is_empty() && &caps[0] == whole.as_str() {
            image_size_re().replace(label, "")
        } else {
            label.into()
        };
        markdown_escape_re().replace_all(&label, "$1").into_owned()
    });
    let text = html_tag_re().replace_all(&text, "");
    let text: String = text
        .chars()
        .filter(|c| !matches!(c, '*' | '_' | '`' | '~'))
        .collect();
    js_trim(&text).to_string()
}

/// 按 `/[^\r\n]*(?:\r\n?|\n|$)/g` 的方式切行，返回每行去掉换行符后的内容。
fn body_lines(body: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let bytes = body.as_bytes();
    let mut start = 0;
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\n' => {
                lines.push(&body[start..index]);
                index += 1;
                start = index;
            }
            b'\r' => {
                lines.push(&body[start..index]);
                index += if bytes.get(index + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
                start = index;
            }
            _ => index += 1,
        }
    }
    if start < bytes.len() {
        lines.push(&body[start..]);
    }
    lines
}

/// 前端 `readWikiLink` 取出的目标再按 `titleKey` 归一；不合法的链接返回 None。
fn wiki_key(inside: &str) -> Option<String> {
    let target = match inside.find('|') {
        Some(bar) => inside[..bar].strip_suffix('\\').unwrap_or(&inside[..bar]),
        None => inside,
    };
    let target = js_trim(target);
    if target.is_empty() || target.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}') {
        return None;
    }
    Some(title_key(target))
}

fn derive(source: &str, hash: u64) -> Derived {
    let body = markdown_body(source);
    let mut lines = String::with_capacity(body.len());
    for (index, line) in body_lines(body).into_iter().enumerate() {
        if index > 0 {
            lines.push('\n');
        }
        lines.push_str(&fold(&plain_markdown_line(line)));
    }
    let wiki_keys = wikilink_re()
        .captures_iter(body)
        .filter_map(|caps| wiki_key(&caps[1]))
        .collect();
    Derived {
        hash,
        len: source.len(),
        folded: fold(source),
        lines,
        wiki_keys,
    }
}

fn derived<'a>(cache: &'a mut HashMap<String, Derived>, note: &Note) -> &'a Derived {
    let hash = xxh3_64(note.source.as_bytes());
    let entry = cache
        .entry(note.id.clone())
        .or_insert_with(|| derive(&note.source, hash));
    if entry.hash != hash || entry.len != note.source.len() {
        *entry = derive(&note.source, hash);
    }
    entry
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// 前端 `snippet`：命中位置前留 28 个字符，最多截 120 个（都按 UTF-16 计）。
fn snippet(text: &str, at: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let start = at.saturating_sub(28);
    let end = start + 120;
    let slice = &units[start.min(units.len())..end.min(units.len())];
    format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        String::from_utf16_lossy(slice),
        if end < units.len() { "…" } else { "" }
    )
}

impl DiskLibrary {
    fn search_cache(&self) -> std::sync::MutexGuard<'_, HashMap<String, Derived>> {
        let mut cache = self
            .search_index
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // 删掉的笔记不再占内存。
        if cache.len() > self.data.notes.len() {
            let present: HashSet<&str> = self.data.notes.iter().map(|n| n.id.as_str()).collect();
            cache.retain(|id, _| present.contains(id.as_str()));
        }
        cache
    }

    /// 侧栏搜索：标题、文件名或正文包含关键词（不分大小写和重音）的笔记。
    pub(crate) fn search_note_ids(
        &self,
        query: &str,
        folder_id: Option<&str>,
        trashed: Option<bool>,
    ) -> Vec<String> {
        let query = fold(js_trim(query));
        // 和前端 visibleNotes 一样，选中文件夹时连同子文件夹一起搜。
        let folders: Option<HashSet<&str>> = folder_id.map(|id| {
            let path_of = |f: &'_ super::Folder| {
                if f.path.is_empty() {
                    f.name.clone()
                } else {
                    f.path.clone()
                }
            };
            let prefix = self
                .data
                .folders
                .iter()
                .find(|f| f.id == id)
                .map(|f| format!("{}/", path_of(f)));
            self.data
                .folders
                .iter()
                .filter(|f| {
                    f.id == id
                        || prefix
                            .as_ref()
                            .is_some_and(|p| path_of(f).starts_with(p.as_str()))
                })
                .map(|f| f.id.as_str())
                .chain(std::iter::once(id))
                .collect()
        });
        let mut cache = self.search_cache();
        self.data
            .notes
            .iter()
            .filter(|note| {
                trashed.is_none_or(|t| note.trashed == t)
                    && folders
                        .as_ref()
                        .is_none_or(|ids| ids.contains(note.folder_id.as_str()))
                    && (query.is_empty()
                        || note
                            .title
                            .as_deref()
                            .is_some_and(|t| fold(t).contains(&query))
                        || note
                            .filename
                            .as_deref()
                            .is_some_and(|f| fold(f).contains(&query))
                        || derived(&mut cache, note).folded.contains(&query))
            })
            .map(|note| note.id.clone())
            .collect()
    }

    /// ⌘P 正文搜索，等同前端 `quickOpenTextHits`：按修改时间从新到旧，
    /// 每篇最多给 3 行摘录，多出的行数放在 `more` 里，凑够 `max_hits` 篇就停。
    /// `query` 由前端按同样规则归一好再传进来。
    pub(crate) fn text_search(
        &self,
        query: &str,
        exclude_ids: &HashSet<String>,
        exclude_folder: Option<&str>,
        max_hits: usize,
    ) -> Vec<TextHit> {
        let mut hits = Vec::new();
        if query.is_empty() || max_hits == 0 {
            return hits;
        }
        let mut notes: Vec<&Note> = self
            .data
            .notes
            .iter()
            .filter(|note| {
                !note.trashed
                    && !note.read_only
                    && !exclude_ids.contains(&note.id)
                    && exclude_folder != Some(note.folder_id.as_str())
            })
            .collect();
        notes.sort_by(|a, b| b.updated_at.total_cmp(&a.updated_at));
        let mut cache = self.search_cache();
        for note in notes {
            let derived = derived(&mut cache, note);
            if !derived.lines.contains(query) {
                continue;
            }
            // 查询里没有换行，命中不会跨行；同一行只取最靠前的一处。
            let mut matched: Vec<(usize, usize)> = Vec::new();
            let mut line = 0;
            let mut line_start = 0;
            let mut scanned = 0;
            for (at, _) in derived.lines.match_indices(query) {
                for (offset, byte) in derived.lines.as_bytes()[scanned..at].iter().enumerate() {
                    if *byte == b'\n' {
                        line += 1;
                        line_start = scanned + offset + 1;
                    }
                }
                scanned = at;
                if matched.last().is_none_or(|(last, _)| *last != line) {
                    matched.push((line, utf16_len(&derived.lines[line_start..at])));
                }
            }
            let raw_lines = body_lines(markdown_body(&note.source));
            let lines: Vec<String> = matched
                .iter()
                .take(3)
                .map(|(index, at)| {
                    snippet(
                        &plain_markdown_line(raw_lines.get(*index).copied().unwrap_or_default()),
                        *at,
                    )
                })
                .collect();
            hits.push(TextHit {
                id: note.id.clone(),
                lines,
                more: matched.len().saturating_sub(3),
            });
            if hits.len() == max_hits {
                break;
            }
        }
        hits
    }

    /// 可能引用某篇笔记的候选：有 `[[...]]` 指向 `link_names` 中某个名字（允许带 `#标题`），
    /// 或正文折叠后包含某个 `needles`（需由前端先折叠好）。
    /// 只做宽松预筛，精确判断仍由前端对这些候选完成，所以宁可多给、不能漏。
    pub(crate) fn link_candidates(
        &self,
        link_names: &[String],
        needles: &[String],
        exclude_id: Option<&str>,
        include_read_only: bool,
    ) -> Vec<String> {
        let names: HashSet<&str> = link_names.iter().map(String::as_str).collect();
        let needles: Vec<&str> = needles
            .iter()
            .map(String::as_str)
            .filter(|needle| !needle.is_empty())
            .collect();
        let mut cache = self.search_cache();
        self.data
            .notes
            .iter()
            .filter(|note| {
                !note.trashed
                    && (include_read_only || !note.read_only)
                    && exclude_id != Some(note.id.as_str())
            })
            .filter(|note| {
                let derived = derived(&mut cache, note);
                derived.wiki_keys.iter().any(|key| {
                    let before_heading = key
                        .find('#')
                        .map_or(key.as_str(), |hash| js_trim(&key[..hash]));
                    names.contains(key.as_str()) || names.contains(before_heading)
                }) || needles.iter().any(|needle| derived.folded.contains(needle))
            })
            .map(|note| note.id.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_line_matches_frontend_rules() {
        let cases = [
            ("## 标题 **加粗**", "标题 加粗"),
            ("- [x] 完成 `code`", "完成 code"),
            ("12) 第十二项", "第十二项"),
            ("> 引用 <b>粗</b>", "引用 粗"),
            (
                "见 [[文件夹/笔记]] 和 [[笔记|别名|多余]]",
                "见 笔记 和 别名",
            ),
            ("[[a/]]", "a/"),
            ("[链接\\*](https://x.y) 后文", "链接 后文"),
            ("![图片|small](a.png)", "图片"),
            ("前文 ![图片|small](a.png)", "前文 图片|small"),
            ("a\\*b", "a\\b"),
            ("\u{feff}  文字  ", "文字"),
        ];
        for (input, expected) in cases {
            assert_eq!(plain_markdown_line(input), expected, "{input}");
        }
    }

    #[test]
    fn fold_strips_accents_and_case() {
        assert_eq!(fold("Café ÅNGSTRÖM"), "cafe angstrom");
        assert_eq!(fold("中文"), "中文");
        // 和 JS 的 toLowerCase 一样处理词尾 Σ；韩文按 NFD 拆成字母。
        assert_eq!(fold("ΟΔΟΣ ΣΑΣ"), "οδος σας");
        assert_eq!(fold("한"), "\u{1112}\u{1161}\u{11ab}");
    }

    #[test]
    fn body_lines_split_like_the_frontend_regex() {
        assert_eq!(body_lines("a\r\nb\rc\n\nd"), ["a", "b", "c", "", "d"]);
        assert_eq!(body_lines("a\n"), ["a"]);
        assert!(body_lines("").is_empty());
    }

    #[test]
    fn wiki_keys_follow_read_wiki_link() {
        assert_eq!(
            wiki_key("  Folder/My   Note \\|alias"),
            Some("folder/my note".into())
        );
        assert_eq!(wiki_key("Note#Heading"), Some("note#heading".into()));
        assert_eq!(wiki_key("   "), None);
        assert_eq!(wiki_key("a\u{7}b"), None);
    }

    fn note(id: &str, source: &str, updated_at: f64) -> Note {
        Note {
            id: id.into(),
            folder_id: "default".into(),
            source: source.into(),
            created_at: 1.0,
            updated_at,
            title: None,
            pinned: false,
            trashed: false,
            conflict_of: None,
            path: String::new(),
            read_only: false,
            filename: None,
            share: None,
            follow_title: None,
        }
    }

    fn library(notes: Vec<Note>) -> (tempfile::TempDir, DiskLibrary) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = DiskLibrary::open(dir.path().to_path_buf(), None).unwrap();
        store.data.notes = notes;
        (dir, store)
    }

    #[test]
    fn text_search_orders_by_recency_and_summarizes_extra_lines() {
        let many = (1..=5)
            .map(|i| format!("第{i}行 Café"))
            .collect::<Vec<_>>()
            .join("\n");
        let (_dir, mut store) = library(vec![
            note("old", "# 旧\n\n**cafe** 在这里", 1.0),
            note("new", &format!("# 新\n{many}"), 3.0),
            note("skip", "cafe", 2.0),
            note("none", "无关", 4.0),
        ]);
        let exclude = HashSet::from(["skip".to_string()]);
        let hits = store.text_search("cafe", &exclude, None, 9);
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            ["new", "old"]
        );
        assert_eq!(hits[0].lines, ["第1行 Café", "第2行 Café", "第3行 Café"]);
        assert_eq!(hits[0].more, 2);
        assert_eq!(hits[1].lines, ["cafe 在这里"]);
        assert_eq!(hits[1].more, 0);
        assert_eq!(store.text_search("cafe", &exclude, None, 1).len(), 1);

        // 正文改了，缓存要跟着失效。
        store.data.notes[0].source = "# 旧\n\n已改写".into();
        let hits = store.text_search("cafe", &exclude, None, 9);
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            ["new"]
        );
    }

    #[test]
    fn link_candidates_cover_links_with_headings_and_folded_mentions() {
        let (_dir, store) = library(vec![
            note("target", "# 目标笔记", 1.0),
            note("link", "见 [[Folder/目标笔记#第二节|别名]]", 1.0),
            note("plain", "见 [[目标笔记]]", 1.0),
            note("mention", "提到 RÉSUMÉ 这个词", 1.0),
            note("other", "[[别的笔记]]", 1.0),
        ]);
        let names = vec!["目标笔记".to_string(), "folder/目标笔记".to_string()];
        let mut found = store.link_candidates(&names, &[], Some("target"), false);
        found.sort();
        assert_eq!(found, ["link", "plain"]);
        let found = store.link_candidates(&[], &["resume".to_string()], None, false);
        assert_eq!(found, ["mention"]);
    }

    #[test]
    fn sidebar_search_ignores_case_and_accents() {
        let (_dir, store) = library(vec![
            note("a", "Crème brûlée", 1.0),
            note("b", "creme", 1.0),
        ]);
        assert_eq!(store.search_note_ids("CRÈME", None, None), ["a", "b"]);
        assert_eq!(store.search_note_ids("brulee", None, Some(false)), ["a"]);
    }

    #[test]
    fn sidebar_search_in_a_folder_includes_its_subfolders() {
        let in_folder = |id: &str, folder: &str| Note {
            folder_id: folder.into(),
            ..note(id, "关键词", 1.0)
        };
        let (_dir, mut store) = library(vec![
            in_folder("top", "work"),
            in_folder("child", "work-plan"),
            in_folder("sibling", "workshop"),
        ]);
        let folder = |id: &str, path: &str| super::super::Folder {
            id: id.into(),
            name: path.into(),
            path: path.into(),
        };
        store.data.folders = vec![
            folder("work", "工作"),
            folder("work-plan", "工作/计划"),
            folder("workshop", "工作坊"),
        ];
        assert_eq!(
            store.search_note_ids("关键词", Some("work"), None),
            ["top", "child"]
        );
    }

    /// 大库耗时：cargo test --release --features app --lib search_benchmark -- --ignored --nocapture
    #[test]
    #[ignore]
    fn search_benchmark() {
        let paragraph = "轻羽笔记 **Markdown** 示例，见 [[另一篇笔记]] 与 [链接](https://example.com)。Café résumé naïve.\n";
        let notes = (0..5000)
            .map(|i| {
                note(
                    &format!("n{i}"),
                    &format!("# 第 {i} 篇\n{}", paragraph.repeat(100)),
                    i as f64,
                )
            })
            .collect();
        let (_dir, store) = library(notes);
        let total: usize = store.data.notes.iter().map(|n| n.source.len()).sum();
        let exclude = HashSet::new();
        let time = |label: &str, run: &dyn Fn()| {
            let start = std::time::Instant::now();
            run();
            println!("{label}: {:?}", start.elapsed());
        };
        println!("{} 篇，共 {} MB", store.data.notes.len(), total / 1_000_000);
        time("首次建索引 + ⌘P 搜索", &|| {
            store.text_search("resume", &exclude, None, 9);
        });
        time("⌘P 搜索（命中）", &|| {
            store.text_search("resume", &exclude, None, 9);
        });
        time("全量建索引（无命中）", &|| {
            store.text_search("不存在的词", &exclude, None, 9);
        });
        time("⌘P 搜索（无命中）", &|| {
            store.text_search("不存在的词", &exclude, None, 9);
        });
        time("侧栏搜索", &|| {
            store.search_note_ids("naive", None, None);
        });
        time("反链预筛", &|| {
            store.link_candidates(&["另一篇笔记".into()], &["目标".into()], None, false);
        });
    }

    #[test]
    fn snippet_keeps_context_in_utf16_units() {
        let text = "x".repeat(200);
        let cut = snippet(&text, 100);
        assert!(cut.starts_with('…') && cut.ends_with('…'));
        assert_eq!(cut.chars().count(), 122);
        assert_eq!(snippet("短句", 0), "短句");
    }
}
