//! The 开始指南 built into the binaries (shared-mock/library, built by
//! shared-mock/guides/build.py; crates/core/build.rs embeds it): the app seeds
//! a new library with them (its `guides.rs`), and 导入最新的开始指南 in the
//! app and `quiet guide import` put them into a folder of their own
//! (`Store::import_guides`).

include!(concat!(env!("OUT_DIR"), "/guides.rs"));
/// The Simplified Chinese guides (`build.py --lang zh`): documents and index
/// only, the images are the English library's.
pub mod zh { include!(concat!(env!("OUT_DIR"), "/guides_zh.rs")); }
pub mod zh_tw { include!(concat!(env!("OUT_DIR"), "/guides_zh_tw.rs")); }

/// Where the guides keep their pictures and attachments, from the library's top.
pub const ASSETS: &str = ".assets/guides/";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Language { En, Zh, ZhTw }

impl Language {
    pub const ALL: [Self; 3] = [Self::En, Self::Zh, Self::ZhTw];
    pub fn from_code(code: &str) -> Option<Self> {
        match code { "en" => Some(Self::En), "zh" => Some(Self::Zh), "zh-TW" | "zh-Hant" => Some(Self::ZhTw), _ => None }
    }
    pub fn code(self) -> &'static str { match self { Self::En => "en", Self::Zh => "zh", Self::ZhTw => "zh-TW" } }
    pub fn folder_name(self) -> &'static str { match self { Self::En => "QingYu Guide", Self::Zh => "轻羽指南", Self::ZhTw => "輕羽指南" } }
}

/// Both Chinese bundles share the English bundle's assets.
pub fn files(language: Language) -> Files {
    let [en, zh, zh_tw] = LATE.get().map_or([FILES, zh::FILES, zh_tw::FILES], |files| files.each_ref().map(Vec::as_slice));
    let en = en.iter().chain(PICTURES.get().map_or(&[][..], Vec::as_slice));
    let docs = match language { Language::En => return en.copied().collect(), Language::Zh => zh, Language::ZhTw => zh_tw };
    if docs.is_empty() { return en.copied().collect(); }
    docs.iter().chain(en.filter(|(n, _)| n.starts_with(".assets/"))).copied().collect()
}

type Files = Vec<(&'static str, &'static [u8])>;
/// The web build's words, which come on their own (the app's guides.bin): empty until then.
static LATE: std::sync::OnceLock<[Files; 3]> = std::sync::OnceLock::new();
pub fn set_late(files: [Files; 3]) { let _ = LATE.set(files); }
/// …their pictures later still (the app's assets-late.bin; its guides.bin brings the words).
static PICTURES: std::sync::OnceLock<Files> = std::sync::OnceLock::new();
pub fn set_pictures(p: Files) { let _ = PICTURES.set(p); }
/// One of the guides' pictures by its path from the library's top, once here (`set_pictures`).
pub fn picture(rel: &str) -> Option<&'static [u8]> { PICTURES.get()?.iter().find(|(n, _)| *n == rel).map(|(_, b)| *b) }
