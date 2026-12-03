//! 标题提取、文件名生成、首行替换与笔记改名时的全库链接重写。
//! 桌面端与网页端共用，替代前端 `document-text.ts` / `note-links.ts` 中的写入侧规则。

use super::{search, Folder, Library, Note};
use regex::Regex;
use std::collections::HashSet;
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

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
