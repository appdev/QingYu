//! 标题提取、文件名生成、首行替换与笔记改名时的全库链接重写。
//! 桌面端与网页端共用，替代前端 `document-text.ts` / `note-links.ts` 中的写入侧规则。

use super::{search, Folder, Library, Note};
use regex::Regex;
use serde::Serialize;
use std::collections::HashSet;
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct TextRange {
    pub from: usize,
    pub to: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct RelationLine {
    pub number: usize,
    pub spots: Vec<TextRange>,
    pub text: String,
    pub marks: Vec<TextRange>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct RelationNote {
    pub id: String,
    pub title: String,
    pub source: String,
    pub lines: Vec<RelationLine>,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct NoteRelations {
    pub linked: Vec<RelationNote>,
    pub mentions: Vec<RelationNote>,
}

fn strip_extension(filename: &str) -> &str {
    match filename.rfind('.') {
        Some(pos) if pos > 0 => &filename[..pos],
        _ => filename,
    }
}

pub(crate) fn note_extension(note: &Note) -> &str {
    let candidate = note.filename.as_deref().unwrap_or(note.path.as_str());
    match candidate.rfind('.') {
        Some(pos) if pos > 0 && !candidate[pos..].contains('/') => &candidate[pos..],
        _ => ".md",
    }
}

/// 与 `document-text.ts` 的 `noteText(source, '')` 一致：跳过 frontmatter 和分隔线/代码块围栏，取首条有效文字。
pub(crate) fn first_title_text(source: &str) -> String {
    let body = search::markdown_body(source);
    for line in body.split(|c| c == '\r' || c == '\n') {
        if is_skipped_title_line(line) {
            continue;
        }
        let plain = search::plain_markdown_line(line);
        if !plain.is_empty() {
            return plain.chars().take(160).collect();
        }
    }
    String::new()
}

fn is_skipped_title_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed == "$$" {
        return true;
    }
    if trimmed.len() >= 3 {
        let bytes = trimmed.as_bytes();
        if bytes.iter().all(|&b| b == b'-' || b == b'=') {
            return true;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            return true;
        }
    }
    false
}

pub(crate) fn note_display_title(note: &Note) -> String {
    let from_body = first_title_text(&note.source);
    if !from_body.is_empty() {
        return from_body;
    }
    if let Some(title) = note.title.as_deref().filter(|t| !t.is_empty()) {
        return title.to_owned();
    }
    if let Some(filename) = note.filename.as_deref() {
        let stem = strip_extension(filename);
        if !stem.is_empty() {
            return stem.to_owned();
        }
    }
    "未命名".to_owned()
}

/// 替换正文首行标题（保留 frontmatter、前导 `# ` 层级和原有换行符）。
pub(crate) fn replace_first_title_line(source: &str, title: &str) -> String {
    if first_title_text(source) == title {
        return source.to_owned();
    }
    let body = search::markdown_body(source);
    let body_offset = source.len() - body.len();

    let mut pos = 0usize;
    let bytes = body.as_bytes();
    while pos < bytes.len() {
        let line_start = pos;
        while pos < bytes.len() && bytes[pos] != b'\r' && bytes[pos] != b'\n' {
            pos += 1;
        }
        let line_end = pos;
        let line = &body[line_start..line_end];
        if !is_skipped_title_line(line) && !search::plain_markdown_line(line).is_empty() {
            let abs_start = body_offset + line_start;
            let abs_end = body_offset + line_end;
            let prefix = heading_prefix(line);
            let mut out = String::with_capacity(source.len() + title.len());
            out.push_str(&source[..abs_start]);
            out.push_str(prefix);
            out.push_str(title);
            out.push_str(&source[abs_end..]);
            return out;
        }
        if pos < bytes.len() && bytes[pos] == b'\r' {
            pos += 1;
        }
        if pos < bytes.len() && bytes[pos] == b'\n' {
            pos += 1;
        }
    }

    let newline = if source.contains("\r\n") {
        "\r\n"
    } else if source.contains('\r') && !source.contains('\n') {
        "\r"
    } else {
        "\n"
    };
    let mut out = String::with_capacity(source.len() + title.len() + 4);
    out.push_str(&source[..body_offset]);
    if body_offset > 0 && !source[..body_offset].ends_with('\n') {
        out.push_str(newline);
    }
    out.push_str(title);
    out.push_str(newline);
    out.push_str(body);
    out
}

fn heading_prefix(line: &str) -> &str {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^\s*#{1,6}[ \t]+").unwrap());
    re.find(line).map_or("", |m| m.as_str())
}

/// 根据正文首行生成文件名词干（处理非法字符、220 字节截断、Windows 保留名、同目录重名序号）。
pub(crate) fn title_from_source(
    notes: &[Note],
    note: &Note,
    source: &str,
    avoid_collisions: bool,
) -> (Option<String>, Option<String>) {
    let first_line = first_title_text(source);
    let mut stem: String = first_line
        .chars()
        .map(|c| {
            if matches!(
                c,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '#' | '[' | ']'
            ) || c.is_control()
            {
                '-'
            } else {
                c
            }
        })
        .collect();
    stem = stem
        .trim_matches(|c: char| c == '.' || c.is_whitespace())
        .to_owned();
    while stem.len() > 220 {
        stem.pop();
    }
    stem = stem
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
        .to_owned();

    static RESERVED: OnceLock<Regex> = OnceLock::new();
    let reserved = RESERVED.get_or_init(|| {
        Regex::new(r"(?i)^(?:con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³])(?:\.|$)").unwrap()
    });
    if reserved.is_match(&stem) {
        stem.insert(0, '_');
    }

    if stem.is_empty() || note.follow_title.as_deref() == Some(stem.as_str()) {
        return (note.title.clone(), note.follow_title.clone());
    }

    let ext = note_extension(note);
    let key = |value: &str| value.nfc().collect::<String>().to_lowercase();
    let mut occupied = HashSet::new();
    if avoid_collisions {
        for other in notes {
            if other.id == note.id || other.folder_id != note.folder_id || other.trashed {
                continue;
            }
            if let Some(filename) = other.filename.as_deref() {
                occupied.insert(key(filename));
            }
            let other_title = other.title.as_deref().unwrap_or("");
            occupied.insert(key(&format!("{other_title}{ext}")));
        }
    }
    let mut title = stem.clone();
    let mut suffix = 2usize;
    while avoid_collisions && occupied.contains(&key(&format!("{title}{ext}"))) {
        title = format!("{stem} {suffix}");
        suffix += 1;
    }
    (Some(title), Some(stem))
}

fn title_key(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut prev_space = false;
    for ch in value.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            prev_space = false;
        }
    }
    out
}

fn link_title(note: &Note) -> String {
    match note.title.as_deref() {
        Some(t) if !t.is_empty() && t != "无标题" => t.to_owned(),
        _ => note_display_title(note),
    }
}

fn folder_prefix<'a>(folders: &'a [Folder], folder_id: &str) -> Option<&'a str> {
    let folder = folders.iter().find(|f| f.id == folder_id)?;
    Some(if folder.path.is_empty() {
        folder.name.as_str()
    } else {
        folder.path.as_str()
    })
}

fn full_title(library: &Library, note: &Note, title: &str) -> String {
    match folder_prefix(&library.folders, &note.folder_id) {
        Some(prefix) => format!("{prefix}/{title}"),
        None => title.to_owned(),
    }
}

fn resolve_note_link<'a>(
    library: &'a Library,
    written: &str,
    current: &'a Note,
) -> (Option<&'a Note>, Option<String>) {
    let find = |target: &str| -> Option<&'a Note> {
        if target.trim().is_empty() {
            return (!current.trashed).then_some(current);
        }
        let key = title_key(target);
        let live: Vec<&Note> = library.notes.iter().filter(|n| !n.trashed).collect();
        if let Some(exact_path) = live
            .iter()
            .copied()
            .find(|n| title_key(&full_title(library, n, &link_title(n))) == key)
        {
            return Some(exact_path);
        }
        let titles: Vec<&Note> = live
            .iter()
            .copied()
            .filter(|n| title_key(&link_title(n)) == key)
            .collect();
        if let Some(same_folder) = titles
            .iter()
            .copied()
            .find(|n| n.folder_id == current.folder_id)
        {
            return Some(same_folder);
        }
        if titles.len() == 1 {
            return Some(titles[0]);
        }
        if titles.is_empty() {
            let display: Vec<&Note> = live
                .iter()
                .copied()
                .filter(|n| title_key(&note_display_title(n)) == key)
                .collect();
            if display.len() == 1 {
                return Some(display[0]);
            }
        }
        None
    };

    if let Some(exact) = find(written) {
        return (Some(exact), None);
    }
    if let Some(hash) = written.find('#') {
        let heading = written[hash + 1..].trim().to_owned();
        return (find(&written[..hash]), Some(heading));
    }
    (None, None)
}

/// 收集 Markdown 正文中需要跳过的范围（围栏代码块与行内代码），避免改写代码里的 `[[...]]` 或链接。
fn code_ranges(body: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let bytes = body.as_bytes();
    let mut pos = 0usize;
    let mut fence: Option<(u8, usize)> = None;
    let mut fence_start = 0usize;

    while pos < bytes.len() {
        let line_start = pos;
        while pos < bytes.len() && bytes[pos] != b'\n' {
            pos += 1;
        }
        let line_end = if pos < bytes.len() { pos + 1 } else { pos };
        let line = &body[line_start..line_end];
        let trimmed = line.trim_start();
        if let Some((ch, count)) = fence {
            let close_count = trimmed.bytes().take_while(|&b| b == ch).count();
            if close_count >= count && trimmed[close_count..].trim().is_empty() {
                ranges.push((fence_start, line_end));
                fence = None;
            }
        } else {
            let b = trimmed.as_bytes();
            if b.len() >= 3 && (b[0] == b'`' || b[0] == b'~') {
                let ch = b[0];
                let count = b.iter().take_while(|&&x| x == ch).count();
                if count >= 3 && (ch == b'~' || !trimmed[count..].contains('`')) {
                    fence = Some((ch, count));
                    fence_start = line_start;
                }
            }
        }
        pos = line_end;
    }
    if fence.is_some() {
        ranges.push((fence_start, bytes.len()));
    }

    // 行内代码跨度
    let mut i = 0usize;
    let fence_count = ranges.len();
    while i < bytes.len() {
        if ranges[..fence_count]
            .iter()
            .any(|&(s, e)| i >= s && i < e)
        {
            i += 1;
            continue;
        }
        if bytes[i] == b'`' {
            let start = i;
            let ticks = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            i += ticks;
            let mut found = None;
            let mut j = i;
            while j < bytes.len() {
                if bytes[j] == b'`' {
                    let close_ticks = bytes[j..].iter().take_while(|&&b| b == b'`').count();
                    if close_ticks == ticks {
                        found = Some(j + close_ticks);
                        break;
                    }
                    j += close_ticks;
                } else {
                    j += 1;
                }
            }
            if let Some(end) = found {
                ranges.push((start, end));
                i = end;
            }
        } else {
            i += 1;
        }
    }
    ranges
}

fn in_ranges(ranges: &[(usize, usize)], pos: usize) -> bool {
    ranges.iter().any(|&(s, e)| pos >= s && pos < e)
}

fn encode_markdown_filename(filename: &str) -> String {
    let mut out = String::with_capacity(filename.len());
    for byte in filename.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*'
            | b'\'' => out.push(*byte as char),
            other => {
                use std::fmt::Write;
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    out
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            let val = u8::from_str_radix(hex, 16).ok()?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn resolve_relative_path(current_path: &str, href: &str) -> Option<String> {
    if href.is_empty()
        || href.starts_with('#')
        || href.starts_with('/')
        || href.contains("://")
        || href.starts_with("mailto:")
    {
        return None;
    }
    let path_part = href.split(['?', '#']).next().unwrap_or("");
    if path_part.is_empty() {
        return None;
    }
    let decoded = percent_decode(path_part)?;
    let mut parts: Vec<&str> = current_path.split('/').collect();
    parts.pop(); // drop current filename
    for segment in decoded.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/").nfc().collect())
}

/// 笔记改名后，重写 `current` 中指向 `before` 的 `[[wiki]]` 双链与相对路径 Markdown 链接。
pub(crate) fn retarget_note_links(
    library: &Library,
    before: &Note,
    new_title: &str,
    current: &Note,
) -> String {
    let source = &current.source;
    let body = search::markdown_body(source);
    let offset = source.len() - body.len();
    let protected = code_ranges(body);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();

    let target = full_title(library, before, new_title);
    if body.contains("[[")
        && !target
            .chars()
            .any(|c| matches!(c, '[' | ']' | '|' | '#' | '\r' | '\n'))
    {
        let bytes = body.as_bytes();
        let mut i = 0;
        while i + 3 < bytes.len() {
            if bytes[i] == b'[' && bytes[i + 1] == b'[' && !in_ranges(&protected, i) {
                let start = i;
                let mut j = i + 2;
                while j + 1 < bytes.len()
                    && bytes[j] != b'\r'
                    && bytes[j] != b'\n'
                    && !(bytes[j] == b']' && bytes[j + 1] == b']')
                {
                    j += 1;
                }
                if j + 1 < bytes.len() && bytes[j] == b']' && bytes[j + 1] == b']' {
                    let inside = &body[start + 2..j];
                    let (written, target_end) = match inside.find('|') {
                        Some(pipe) => {
                            let trim_end = if pipe > 0 && inside.as_bytes()[pipe - 1] == b'\\' {
                                pipe - 1
                            } else {
                                pipe
                            };
                            (inside[..trim_end].trim(), start + 2 + trim_end)
                        }
                        None => (inside.trim(), j),
                    };
                    if !written.is_empty() {
                        let (resolved, heading) = resolve_note_link(library, written, current);
                        if resolved.is_some_and(|n| n.id == before.id) {
                            let replacement = match heading.filter(|h| !h.is_empty()) {
                                Some(h) => format!("{target}#{h}"),
                                None => target.clone(),
                            };
                            edits.push((offset + start + 2, offset + target_end, replacement));
                        }
                    }
                    i = j + 2;
                    continue;
                }
            }
            i += 1;
        }
    }

    if !current.path.is_empty() && !before.path.is_empty() && body.contains("](") {
        let expected_path: String = before.path.nfc().collect();
        let ext = note_extension(before);
        let filename = format!("{}{ext}", new_title.replace(':', "-").replace('/', ":"));
        let encoded_name = encode_markdown_filename(&filename);

        let bytes = body.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'[' && !in_ranges(&protected, i) {
                let is_image = i > 0 && bytes[i - 1] == b'!';
                let is_wiki = i + 1 < bytes.len() && bytes[i + 1] == b'[';
                if !is_image && !is_wiki {
                    let mut j = i + 1;
                    while j < bytes.len() && bytes[j] != b']' && bytes[j] != b'\n' {
                        if bytes[j] == b'\\' && j + 1 < bytes.len() {
                            j += 2;
                        } else {
                            j += 1;
                        }
                    }
                    if j + 1 < bytes.len() && bytes[j] == b']' && bytes[j + 1] == b'(' {
                        let dest_start = j + 2;
                        let mut k = dest_start;
                        let mut depth = 0usize;
                        while k < bytes.len() && bytes[k] != b'\n' {
                            if bytes[k] == b'(' {
                                depth += 1;
                            } else if bytes[k] == b')' {
                                if depth == 0 {
                                    break;
                                }
                                depth -= 1;
                            } else if bytes[k].is_ascii_whitespace() {
                                break;
                            }
                            k += 1;
                        }
                        let raw_href = &body[dest_start..k];
                        if let Some(resolved) = resolve_relative_path(&current.path, raw_href) {
                            if resolved == expected_path {
                                let suffix_pos =
                                    raw_href.find(['?', '#']).unwrap_or(raw_href.len());
                                let path_part = &raw_href[..suffix_pos];
                                let suffix = &raw_href[suffix_pos..];
                                let dir_prefix = match path_part.rfind('/') {
                                    Some(slash) => &path_part[..=slash],
                                    None => "",
                                };
                                edits.push((
                                    offset + dest_start,
                                    offset + k,
                                    format!("{dir_prefix}{encoded_name}{suffix}"),
                                ));
                            }
                        }
                        i = k;
                        continue;
                    }
                }
            }
            i += 1;
        }
    }

    if edits.is_empty() {
        return source.to_owned();
    }
    edits.sort_by(|a, b| b.0.cmp(&a.0));
    let mut result = source.to_owned();
    for (from, to, text) in edits {
        result.replace_range(from..to, &text);
    }
    result
}

fn fold_text(value: &str) -> String {
    value
        .nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn unquote(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn relation_names(note: &Note) -> Vec<String> {
    let body = search::markdown_body(&note.source);
    let front = &note.source[..note.source.len() - body.len()];
    let mut values = vec![note_display_title(note)];
    let mut in_aliases = false;
    for line in front.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("aliases:")
            .or_else(|| trimmed.strip_prefix("alias:"))
        {
            let scalar = rest.trim();
            if scalar.starts_with('[') && scalar.ends_with(']') {
                for item in scalar[1..scalar.len() - 1].split(',') {
                    values.push(unquote(item).to_owned());
                }
                in_aliases = false;
            } else if !scalar.is_empty() {
                values.push(unquote(scalar).to_owned());
                in_aliases = true;
            } else {
                in_aliases = true;
            }
        } else if in_aliases && (line.starts_with(' ') || line.starts_with('\t')) {
            if let Some(item) = trimmed.strip_prefix("- ") {
                values.push(unquote(item).to_owned());
            } else if !trimmed.is_empty() {
                in_aliases = false;
            }
        } else {
            in_aliases = false;
        }
    }
    let mut seen = HashSet::new();
    let mut needles: Vec<String> = values
        .into_iter()
        .map(|v| fold_text(v.trim()))
        .filter(|v| v.chars().count() >= 3 && v != "new note" && v != "未命名")
        .filter(|v| seen.insert(v.clone()))
        .collect();
    needles.sort_by(|a, b| b.len().cmp(&a.len()));
    needles
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn utf16_offset(s: &str, byte_idx: usize) -> usize {
    s[..byte_idx].encode_utf16().count()
}

/// 收集正文中受保护的范围（代码块、行内代码、HTML/URL、Markdown 链接/图片、`[[wiki]]`）和所有 `[[wiki]]` 链接。
fn relation_ranges(body: &str) -> (Vec<(usize, usize, String)>, Vec<(usize, usize)>) {
    let mut excluded = code_ranges(body);
    let mut links = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if in_ranges(&excluded, i) {
            i += 1;
            continue;
        }
        // [[wiki]] or ![[wiki]]
        let is_card = bytes[i] == b'!' && i + 2 < bytes.len() && bytes[i + 1] == b'[' && bytes[i + 2] == b'[';
        let is_wiki = bytes[i] == b'[' && i + 1 < bytes.len() && bytes[i + 1] == b'[';
        if is_card || is_wiki {
            let start = i;
            let open = if is_card { i + 3 } else { i + 2 };
            let mut j = open;
            while j + 1 < bytes.len()
                && bytes[j] != b'\r'
                && bytes[j] != b'\n'
                && !(bytes[j] == b']' && bytes[j + 1] == b']')
            {
                j += 1;
            }
            if j + 1 < bytes.len() && bytes[j] == b']' && bytes[j + 1] == b']' {
                let inside = &body[open..j];
                let target = match inside.find('|') {
                    Some(pipe) => {
                        let trim_end = if pipe > 0 && inside.as_bytes()[pipe - 1] == b'\\' {
                            pipe - 1
                        } else {
                            pipe
                        };
                        inside[..trim_end].trim()
                    }
                    None => inside.trim(),
                };
                let end = j + 2;
                if !target.is_empty() {
                    links.push((start, end, target.to_owned()));
                }
                excluded.push((start, end));
                i = end;
                continue;
            }
        }
        // Markdown link/image [text](url) or ![alt](url)
        let is_md_img = bytes[i] == b'!' && i + 1 < bytes.len() && bytes[i + 1] == b'[';
        if is_md_img || bytes[i] == b'[' {
            let start = i;
            let mut j = if is_md_img { i + 2 } else { i + 1 };
            while j < bytes.len() && bytes[j] != b']' && bytes[j] != b'\n' {
                if bytes[j] == b'\\' && j + 1 < bytes.len() {
                    j += 2;
                } else {
                    j += 1;
                }
            }
            if j + 1 < bytes.len() && bytes[j] == b']' && bytes[j + 1] == b'(' {
                let mut k = j + 2;
                let mut depth = 0usize;
                while k < bytes.len() && bytes[k] != b'\n' {
                    if bytes[k] == b'(' {
                        depth += 1;
                    } else if bytes[k] == b')' {
                        if depth == 0 {
                            excluded.push((start, k + 1));
                            i = k + 1;
                            break;
                        }
                        depth -= 1;
                    }
                    k += 1;
                }
                if i == k + 1 {
                    continue;
                }
            }
        }
        i += 1;
    }

    static URL_RE: OnceLock<Regex> = OnceLock::new();
    let url_re = URL_RE.get_or_init(|| Regex::new(r"(?i)[a-z][a-z0-9+.-]*://[^\s]+").unwrap());
    for m in url_re.find_iter(body) {
        excluded.push((m.start(), m.end()));
    }
    (links, excluded)
}

fn mention_spots(body: &str, needles: &[String], excluded: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    if needles.is_empty() {
        return spans;
    }
    let bytes = body.as_bytes();
    let mut offset = 0usize;
    while offset < bytes.len() {
        let origin = offset;
        while offset < bytes.len() && bytes[offset] != b'\r' && bytes[offset] != b'\n' {
            offset += 1;
        }
        if offset < bytes.len() && bytes[offset] == b'\r' {
            offset += 1;
        }
        if offset < bytes.len() && bytes[offset] == b'\n' {
            offset += 1;
        }
        let line = &body[origin..offset];
        if origin == 0 || line.trim().is_empty() {
            continue;
        }
        let normalized = fold_text(line);
        if !needles.iter().any(|n| normalized.contains(n.as_str())) {
            continue;
        }
        // 映射 normalized 字节位置回原 body 字节位置
        let mut starts = Vec::with_capacity(normalized.len());
        let mut ends = Vec::with_capacity(normalized.len());
        let mut orig_byte = origin;
        for ch in line.chars() {
            let ch_len = ch.len_utf8();
            let folded_ch = fold_text(&line[orig_byte - origin..orig_byte - origin + ch_len]);
            if folded_ch.is_empty() {
                if let Some(last) = ends.last_mut() {
                    *last = orig_byte + ch_len;
                }
            } else {
                for _ in 0..folded_ch.len() {
                    starts.push(orig_byte);
                    ends.push(orig_byte + ch_len);
                }
            }
            orig_byte += ch_len;
        }
        let mut row: Vec<(usize, usize)> = Vec::new();
        for needle in needles {
            let mut search_from = 0usize;
            while let Some(rel) = normalized[search_from..].find(needle.as_str()) {
                let start = search_from + rel;
                let end = start + needle.len();
                let before_ok = normalized[..start]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !is_word_char(c));
                let after_ok = normalized[end..]
                    .chars()
                    .next()
                    .is_none_or(|c| !is_word_char(c));
                if before_ok && after_ok && start < starts.len() && end > 0 && end <= ends.len() {
                    let from = starts[start];
                    let to = ends[end - 1];
                    if !excluded.iter().any(|&(s, e)| s < to && from < e)
                        && !row.iter().any(|&(s, e)| s < to && from < e)
                    {
                        row.push((from, to));
                    }
                }
                search_from = end;
            }
        }
        row.sort_by_key(|&(from, _)| from);
        spans.extend(row);
    }
    spans
}

fn build_snippets(
    source: &str,
    body: &str,
    spots: &[(usize, usize)],
    line_offset: usize,
    source_offset: usize,
) -> Vec<RelationLine> {
    if spots.is_empty() {
        return Vec::new();
    }
    let mut result = Vec::new();
    let mut i = 0usize;
    let mut number = line_offset;
    let mut offset = 0usize;
    let bytes = body.as_bytes();
    while offset < bytes.len() && i < spots.len() {
        let line_start = offset;
        while offset < bytes.len() && bytes[offset] != b'\r' && bytes[offset] != b'\n' {
            offset += 1;
        }
        if offset < bytes.len() && bytes[offset] == b'\r' {
            offset += 1;
        }
        if offset < bytes.len() && bytes[offset] == b'\n' {
            offset += 1;
        }
        let limit = offset;
        number += 1;
        if spots[i].0 < limit {
            let line = &body[line_start..limit];
            let text = search::plain_markdown_line(line);
            let mut marks_utf16: Vec<TextRange> = Vec::new();
            let mut positions: Vec<TextRange> = Vec::new();
            let mut begin_byte = 0usize;
            while i < spots.len() && spots[i].0 < limit {
                let (from, to) = spots[i];
                i += 1;
                positions.push(TextRange {
                    from: utf16_offset(source, from + source_offset),
                    to: utf16_offset(source, to + source_offset),
                });
                let excerpt = search::plain_markdown_line(&body[from..to]);
                let prefix = search::plain_markdown_line(&body[line_start..from]);
                let search_start = prefix.len().max(begin_byte).min(text.len());
                // 找到合法 UTF-8 边界
                let mut valid_start = search_start;
                while valid_start < text.len() && !text.is_char_boundary(valid_start) {
                    valid_start += 1;
                }
                if !excerpt.is_empty() {
                    if let Some(rel) = text[valid_start..].find(&excerpt) {
                        let found_from = valid_start + rel;
                        let found_to = found_from + excerpt.len();
                        begin_byte = found_to;
                        marks_utf16.push(TextRange {
                            from: utf16_offset(&text, found_from),
                            to: utf16_offset(&text, found_to),
                        });
                    }
                }
            }
            let text_utf16: Vec<u16> = text.encode_utf16().collect();
            let clip = marks_utf16
                .first()
                .map_or(0, |m| m.from.saturating_sub(56));
            let clip_end = (clip + 160).min(text_utf16.len());
            let visible = String::from_utf16_lossy(&text_utf16[clip..clip_end]);
            let has_prefix = clip > 0;
            let has_suffix = clip_end < text_utf16.len();
            let prefix_str = if has_prefix { "…" } else { "" };
            let suffix_str = if has_suffix { "…" } else { "" };
            let prefix_len = if has_prefix { 1 } else { 0 };
            let marks = marks_utf16
                .into_iter()
                .filter(|m| m.from >= clip && m.to <= clip_end)
                .map(|m| TextRange {
                    from: m.from - clip + prefix_len,
                    to: m.to - clip + prefix_len,
                })
                .collect();
            result.push(RelationLine {
                number,
                spots: positions,
                text: format!("{prefix_str}{visible}{suffix_str}"),
                marks,
            });
            if result.len() == 5 || i == spots.len() {
                break;
            }
        }
    }
    result
}

/// 计算指定笔记的入链（链接到这里）与未链接提及，直接供桌面端与网页端展示。
pub(crate) fn find_note_relations(library: &Library, target_id: &str) -> NoteRelations {
    let mut related = NoteRelations::default();
    let Some(target) = library
        .notes
        .iter()
        .find(|n| n.id == target_id && !n.trashed && !n.read_only)
    else {
        return related;
    };
    let needles = relation_names(target);
    let target_link_title = link_title(target);
    let target_display_title = note_display_title(target);
    let link_names: Vec<String> = [
        target_link_title.clone(),
        target_display_title.clone(),
        full_title(library, target, &target_link_title),
        full_title(library, target, &target_display_title),
    ]
    .into_iter()
    .map(|s| title_key(&s))
    .collect();

    let mut peers: Vec<&Note> = library
        .notes
        .iter()
        .filter(|n| n.id != target.id && !n.trashed && !n.read_only)
        .collect();
    peers.sort_by(|a, b| {
        b.updated_at
            .partial_cmp(&a.updated_at)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    for note in peers {
        let body = search::markdown_body(&note.source);
        let source_offset = note.source.len() - body.len();
        let line_offset = note.source[..source_offset]
            .bytes()
            .filter(|&b| b == b'\n')
            .count();
        let has_wiki = body.contains("[[");
        let searchable = if needles.is_empty() {
            String::new()
        } else {
            fold_text(body)
        };
        let has_needle = needles.iter().any(|n| searchable.contains(n.as_str()));
        if !has_wiki && !has_needle {
            continue;
        }
        let (links, excluded) = relation_ranges(body);
        let references: Vec<(usize, usize)> = links
            .into_iter()
            .filter(|(_, _, target_written)| {
                let written = title_key(target_written);
                let before_heading = match written.find('#') {
                    Some(h) => written[..h].trim(),
                    None => written.as_str(),
                };
                link_names
                    .iter()
                    .any(|name| name == &written || name == before_heading)
                    && resolve_note_link(library, target_written, note)
                        .0
                        .is_some_and(|n| n.id == target.id)
            })
            .map(|(from, to, _)| (from, to))
            .collect();
        let matches = mention_spots(body, &needles, &excluded);
        let title = note_display_title(note);
        if !references.is_empty() {
            related.linked.push(RelationNote {
                id: note.id.clone(),
                title: title.clone(),
                source: note.source.clone(),
                lines: build_snippets(&note.source, body, &references, line_offset, source_offset),
            });
        }
        if !matches.is_empty() {
            related.mentions.push(RelationNote {
                id: note.id.clone(),
                title,
                source: note.source.clone(),
                lines: build_snippets(&note.source, body, &matches, line_offset, source_offset),
            });
        }
    }
    related
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_library::Folder;

    #[test]
    fn finds_incoming_links_and_unlinked_mentions_skipping_code_and_urls() {
        let library = Library {
            version: 1,
            active_id: "target".into(),
            folders: vec![Folder {
                id: "default".into(),
                name: "备忘录".into(),
                path: String::new(),
            }],
            notes: vec![
                Note {
                    id: "target".into(),
                    folder_id: "default".into(),
                    source: "---\r\naliases:\r\n  - Réunion\r\n---\r\n# 项目方案\r\n".into(),
                    created_at: 1.0,
                    updated_at: 1.0,
                    title: Some("项目方案".into()),
                    pinned: false,
                    trashed: false,
                    conflict_of: None,
                    path: "项目方案.md".into(),
                    read_only: false,
                    filename: Some("项目方案.md".into()),
                    share: None,
                    follow_title: None,
                },
                Note {
                    id: "peer".into(),
                    folder_id: "default".into(),
                    source: "# 引用者\r\n\r\n看 [[项目方案#做法|这个步骤]]。\r\n查 [[项目方案]]。\r\n\r\n参考 **re\u{0301}union** 和 项目方案。\r\n\r\n`项目方案` [项目方案](https://example.com) https://example.com/项目方案\r\n\r\n```\r\n项目方案\r\n```".into(),
                    created_at: 2.0,
                    updated_at: 2.0,
                    title: Some("引用者".into()),
                    pinned: false,
                    trashed: false,
                    conflict_of: None,
                    path: "引用者.md".into(),
                    read_only: false,
                    filename: Some("引用者.md".into()),
                    share: None,
                    follow_title: None,
                },
            ],
            sync: None,
        };
        let found = find_note_relations(&library, "target");
        assert_eq!(found.linked.len(), 1);
        assert_eq!(found.linked[0].id, "peer");
        assert_eq!(found.linked[0].lines.len(), 2);
        assert_eq!(found.mentions.len(), 1);
        assert_eq!(found.mentions[0].id, "peer");
        assert_eq!(found.mentions[0].lines.len(), 1);
        assert_eq!(found.mentions[0].lines[0].number, 6);
        assert_eq!(found.mentions[0].lines[0].spots.len(), 2);
    }
}
