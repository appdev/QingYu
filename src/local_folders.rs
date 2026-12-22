//! The top-level folders from the window's side: 添加文件夹… (or the Finder's Open
//! With, or a folder dropped on the window) adds a top-level folder to the
//! sidebar, edited where it is (a new one is made in the system's open panel); 从侧栏移除
//! forgets one and leaves every file alone. See docs/design/workspaces.md.

 
use crate::l10n::tr;
use gpui::*;
use std::path::PathBuf;

/// Folder to open as the single note library: the system open panel, or a scripted answer.
pub(crate) fn pick(cx: &mut App) -> impl std::future::Future<Output = Option<Vec<PathBuf>>> + use<> {
    let picked = crate::devtools::take_pick();
    let prompt = picked.is_none().then(|| cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(tr("选择笔记库", "Choose Note Library").into()),
        extensions: None,
    }));
    async move {
        match prompt {
            Some(p) => p.await.ok().and_then(Result::ok).flatten(),
            None => picked,
        }
    }
}

/// Library-selection label.
pub(crate) fn add_folder_label() -> &'static str {
    if cfg!(target_os = "android") { tr("导入文件夹副本…", "Import a folder copy…") }
    else { tr("选择笔记库…", "Choose Note Library…") }
}

#[cfg(test)]
mod tests {
    /// What `Confirm::AddFolder` says, by its Chinese key.
    const TEXTS: [&str; 4] = ["添加「{}」？", "这个文件夹里有 {} 多个文件。", "Quiet 只显示其中的 Markdown 文件和 Quiet 文档，不进入依赖、构建产物和 .gitignore 忽略的文件夹；添加后，文件夹里会多一个隐藏的 .quiet 文件夹。", "添加"];

    #[test]
    fn every_language_asks_before_adding_a_big_folder() {
        for l in crate::l10n::Lang::ALL.into_iter().filter(|l| !matches!(l, crate::l10n::Lang::Zh | crate::l10n::Lang::En)) {
            for k in TEXTS { assert!(crate::l10n::get(l, k).is_some(), "{l:?}: {k}"); }
        }
    }
}
