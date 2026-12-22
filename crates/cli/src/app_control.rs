//! What the CLI asks of the app rather than of the library: which workspace folder
//! QingYu has open (`qingyu folders`, the same `folders.json` and `TopFolders` code),
//! and showing a document or folder there (`qingyu open`, a `qingyumd://` link).

use std::path::{Path, PathBuf};

use fdl_core::api::util::app_url::Target;
use fdl_core::api::library::top_folders::{AddError, RenameError, TopFolders, TopFolder};
use fdl_core::api::library::shown::Survey;
use fdl_core::api::library::library_paths::INTERNAL;
use serde_json::{Value, json};

use crate::fail::{R, fail};
use crate::session::{Session, arg};
use crate::{Args, blocks};

fn canonical(p: &Path) -> PathBuf { fdl_core::api::util::vfs::plain(p.canonicalize().unwrap_or_else(|_| p.to_path_buf())) }

/// The active workspace as the app keeps it, opened as the CLI opens it (nothing
/// migrated, a missing folder listed as such); fails for a run with a fixed list.
fn top_folders(writing: bool) -> R<TopFolders> {
    let (mut entries, fixed) = TopFolders::entries();
    entries.truncate(1);
    if fixed && writing {
        return Err(fail("fixed", "this run's workspace is fixed (QUIET_MD_HOME is set)").hint("unset QUIET_MD_HOME to change the workspace QingYu opens on this computer"));
    }
    Ok(TopFolders::open_with(entries, fixed, crate::session::open_top))
}

fn folder_json(r: &TopFolder, default: bool) -> Value {
    json!({ "name": r.name(), "path": r.path, "key": r.key, "default": default, "available": r.error.is_none(), "error": r.error })
}

/// `qingyu folders [ls | switch PATH | rename NAME NEW]`.
pub fn folders(a: &Args, out: &mut String) -> R<()> {
    let json_out = a.has("json");
    let mut pos = a.pos.iter().map(String::as_str);
    match pos.next() {
        None | Some("ls" | "list") => {
            let tops = top_folders(false)?;
            let first = tops.first().map(|r| r.key.clone());
            let list: Vec<Value> = tops.folders.iter().map(|r| folder_json(r, first.as_deref() == Some(&r.key))).collect();
            if json_out { *out += &format!("{}\n", json!({ "folders": list })); return Ok(()); }
            if list.is_empty() { *out += "no workspace yet: `qingyu folders switch PATH` opens one\n"; }
            for r in &tops.folders {
                let mut line = format!("{}\t{}\tkey {}", r.name(), r.path.display(), r.key);
                if first.as_deref() == Some(&r.key) { line += "\tdefault"; }
                if let Some(e) = &r.error { line += &format!("\tunavailable: {e}"); }
                *out += &format!("{line}\n");
            }
            Ok(())
        }
        Some("switch") => {
            let raw = pos.next().ok_or_else(|| fail("usage", "folders switch needs a folder: qingyu folders switch PATH"))?;
            let dir = std::path::absolute(raw).map_err(|e| fail("bad_args", format!("{raw}: {e}")))?;
            if !dir.is_dir() { return Err(fail("not_found", format!("{} is not a folder", dir.display())).hint("make it first (mkdir), or check the path")); }
            let mut tops = top_folders(true)?;
            let name = |tops: &TopFolders, k: &str| tops.folder(k).map(|r| format!("{} ({})", r.name(), r.path.display())).unwrap_or_default();
            match tops.check(&dir) {
                Ok(_) => {}
                Err(AddError::Open(k)) if tops.folder(&k).is_some_and(|r| r.store.is_none()) => {}
                Err(AddError::Open(k)) => return Err(fail("already_open", format!("{} is already open", name(&tops, &k))).hint("`qingyu folders` shows the active workspace")),
                Err(AddError::TooBroad) => return Err(fail("too_broad", format!("{} is a disk's top or the home folder", dir.display())).hint("choose a specific notes folder instead")),
                Err(AddError::System) => return Err(fail("too_broad", format!("{} is a system folder", dir.display())).hint("choose the folder your notes are in, e.g. ~/Documents/Notes")),
                Err(AddError::Other(e)) => return Err(fail("io", e)),
            }
            if !dir.join(INTERNAL).exists() && !a.has("force") {
                let why = match fdl_core::api::library::shown::survey(&dir) { Survey::Plain => None, Survey::Big => Some("holds a great many files") };
                if let Some(why) = why {
                    return Err(fail("confirm", format!("{} {why}; QingYu shows only its Markdown and QingYu documents, skips dependencies, build output and what .gitignore ignores, and adds a hidden .quiet folder", dir.display())).hint("add --force to open it anyway"));
                }
            }
            if a.has("dry-run") {
                *out += &if json_out { format!("{}\n", json!({ "path": dir, "switched": false, "dry_run": true })) } else { format!("would switch to {} (dry run: nothing written)\n", dir.display()) };
                return Ok(());
            }
            let key = tops.switch_workspace(&dir).map_err(|e| fail("io", e.to_string()))?;
            let r = tops.folder(&key).unwrap();
            *out += &if json_out { format!("{}\n", json!({ "switched": folder_json(r, true) })) } else { format!("switched to {}\t{}\tkey {key}\n", r.name(), r.path.display()) };
            Ok(())
        }
        // 重命名 in the sidebar: the folder itself takes the name on disk, in the same place.
        Some("rename") => {
            let (spec, name) = (pos.next(), pos.next());
            let (Some(spec), Some(name)) = (spec, name) else { return Err(fail("usage", "qingyu folders rename NAME|PATH|KEY NEW")) };
            let mut tops = top_folders(true)?;
            let r = one(&tops, spec)?;
            if a.has("dry-run") {
                let to = r.2.with_file_name(fdl_core::api::library::library_paths::file_name_for(name.trim()));
                *out += &if json_out { format!("{}\n", json!({ "key": r.0, "path": to, "renamed": false, "dry_run": true })) } else { format!("would rename {} to {} (dry run: nothing written)\n", r.1, to.display()) };
                return Ok(());
            }
            let to = tops.rename(&r.0, name).map_err(|e| match e {
                RenameError::Taken(n) => fail("exists", format!("something called {n:?} is already beside it")),
                RenameError::Empty => fail("bad_args", "a folder's name cannot be empty"),
                RenameError::Denied => fail("io", format!("no permission to rename {}", r.2.display())),
                RenameError::Unavailable => fail("unavailable", format!("{} cannot be opened", r.2.display())),
                RenameError::Fixed => fail("fixed", format!("{} keeps its name: the system names it, or this run was started on it", r.2.display())),
                RenameError::Other(e) => fail("io", e),
            })?;
            let now = tops.folder(&r.0).map(|f| f.name()).unwrap_or_default();
            *out += &if json_out { format!("{}\n", json!({ "renamed": { "key": r.0, "name": now, "path": to, "from": r.2 } })) } else { format!("renamed {} → {now}\t{}\n", r.1, to.display()) };
            Ok(())
        }
        Some(x) => Err(fail("usage", format!("unknown folders command {x:?}")).hint("qingyu folders [ls | switch PATH | rename F NEW]")),
    }
}

/// The one top-level folder `spec` names: its key, its path on disk, or its name (any case).
fn one(tops: &TopFolders, spec: &str) -> R<(String, String, PathBuf)> {
    let path = std::path::absolute(spec).ok().filter(|p| p.exists()).map(|p| canonical(&p));
    let mut hits: Vec<&TopFolder> = tops.folders.iter().filter(|r| r.key == spec || path.as_ref().is_some_and(|p| *p == canonical(&r.path))).collect();
    if hits.is_empty() { hits = tops.folders.iter().filter(|r| r.name().to_lowercase() == spec.trim_end_matches(['/', '\\']).to_lowercase()).collect(); }
    match hits.as_slice() {
        [r] => Ok((r.key.clone(), r.name(), r.path.clone())),
        [] => Err(fail("not_found", format!("no top-level folder {spec:?}")).hint("`qingyu folders` lists them with their paths and keys")),
        many => Err(fail("ambiguous", format!("{} folders are called {spec:?}: {}", many.len(), many.iter().map(|r| format!("{} (key {})", r.path.display(), r.key)).collect::<Vec<_>>().join(", "))).hint("pass its path or key instead")),
    }
}

/// Top-level folder `key` of session `s` as the app knows it: with `--library DIR`, the
/// key the app lists that folder under.
fn app_key(s: &Session, key: &str) -> R<String> {
    if !s.alone { return Ok(key.to_string()); }
    let dir = canonical(&s.top_dir(key));
    TopFolders::entries().0.into_iter().take(1).find(|e| canonical(&e.path) == dir).map(|e| e.key)
        .ok_or_else(|| fail("not_open", format!("{} is not open in QingYu", dir.display())).hint(format!("`qingyu folders switch {}` opens it as the active workspace", dir.display())))
}

/// `qingyu open DOC[#REF]` / `qingyu open --folder FOLDER`: the app shows it.
pub fn open(s: &mut Session, a: &Args, out: &mut String) -> R<()> {
    let (target, shown) = match (a.get("folder"), a.pos.first()) {
        _ if a.has("trash") => { if a.get("folder").is_some() || !a.pos.is_empty() { return Err(fail("usage", "qingyu open --trash takes nothing else")); } (Target::Trash, "the trash".to_string()) }
        (Some(f), None) => folder_target(s, f)?,
        (None, Some(spec)) => match doc_target(s, spec) {
            // Not a document: a folder of that name or path, when one is.
            Err(e) if matches!(e.code.as_ref(), "not_found" | "not_a_document") && !spec.contains('#') => folder_target(s, spec).map_err(|_| e)?,
            r => r?,
        },
        (Some(_), Some(_)) => return Err(fail("usage", "qingyu open DOC[#REF], or qingyu open --folder FOLDER, not both")),
        (None, None) => return Err(fail("usage", "missing a document: qingyu open DOC[#REF], --folder FOLDER or --trash")),
    };
    // Without --focus Quiet shows it where it is, the keyboard staying with whatever has it (an
    // agent opening a page while the user types elsewhere; 2026-12-18).
    let focus = a.has("focus");
    let url = if focus { target.to_url() } else { fdl_core::api::util::app_url::in_background(&target.to_url()) };
    let launched = !a.has("dry-run");
    if launched { launch(&url, focus)?; }
    *out += &if a.has("json") { format!("{}\n", json!({ "open": shown, "url": url, "launched": launched, "focus": focus })) }
        else { format!("{} {shown} in QingYu\n{url}\n", if launched { "opening" } else { "would open" }) };
    Ok(())
}

fn doc_target(s: &mut Session, spec: &str) -> R<(Target, String)> {
    let a = s.split_doc(&json!({ "doc": spec }))?;
    let i = s.doc_arg(&a)?;
    let d = &s.docs[i];
    let id = d.id.clone().ok_or_else(|| fail("not_found", "not saved yet"))?;
    let block = match arg(&a, "at") {
        Some(at) => Some(blocks::pin_of(&d.doc, blocks::resolve(&d.doc, at)?).ok_or_else(|| fail("bad_ref", format!("no block {at}")))?),
        None => None,
    };
    let shown = match &block { Some(b) => format!("{}{b}", d.path), None => d.path.clone() };
    Ok((Target::Doc { top: Some(app_key(s, &d.top.clone())?), doc: id, block, comment: None, element: None }, shown))
}

fn folder_target(s: &Session, spec: &str) -> R<(Target, String)> {
    let (key, folder) = s.locate(Some(spec))?.ok_or_else(|| fail("usage", "主页 itself has no page to open: name a folder"))?;
    let shown = match &folder { Some(id) => s.entry_by_id(id).map(|e| s.label(e)).unwrap_or_default(), None => s.top_name(&key) };
    Ok((Target::Folder { top: app_key(s, &key)?, folder }, shown))
}

/// Hand `url` to the system, which passes it to Quiet (launching it when it isn't running).
/// `focus`: Quiet may come to the front; else macOS starts it behind (`open -g`), and the link's
/// `bg=1` keeps a running one where it is (Windows and Linux start a copy that hands it over).
fn launch(url: &str, focus: bool) -> R<()> {
    // Tests: the link is written down in that file instead of handed over.
    if let Some(p) = std::env::var_os("QUIET_MD_OPEN_LOG") {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&p).map_err(|e| fail("launch", e.to_string()))?;
        return writeln!(f, "{url}").map_err(|e| fail("launch", e.to_string()));
    }
    let mut cmd = if cfg!(target_os = "macos") { let mut c = std::process::Command::new("open"); if !focus { c.arg("-g"); } c }
        // `start` is cmd's, and cmd reads `&` in the link as a second command: the URL handler instead.
        else if cfg!(windows) { let mut c = std::process::Command::new("rundll32"); c.arg("url.dll,FileProtocolHandler"); c }
        else { std::process::Command::new("xdg-open") };
    let o = cmd.arg(url).output().map_err(|e| fail("launch", format!("could not hand the link to the system: {e}")))?;
    if !o.status.success() {
        return Err(fail("launch", format!("the system could not open the link: {}", String::from_utf8_lossy(&o.stderr).trim())).hint("is QingYu installed? Its installer registers qingyumd:// links"));
    }
    Ok(())
}
