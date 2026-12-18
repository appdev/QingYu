//! 你的资料 (设置 › 通用): the name and picture this computer's comments, their 表态 and the
//! version history go by, with or without the cloud. What is set here comes first; left empty, the
//! cloud account's (signed in), else the system account's name and the initial on its colour
//! (`design::Avatar::tinted`). The picture is a square PNG cut from one picked (`AvatarCrop`), kept
//! in the app's settings folder, never in a library; its file name changes with each new one, so the
//! image cache never shows the last.

#[cfg(not(target_family = "wasm"))]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;

/// The cloud account's name and picture (a file here), while signed in.
static ACCOUNT: Mutex<Option<(String, Option<String>)>> = Mutex::new(None);

/// The account's name and picture as the cloud status has them (None: signed out).
#[cfg(not(target_family = "wasm"))]
pub fn set_account(a: Option<(String, Option<String>)>) {
    let mut cur = ACCOUNT.lock().unwrap();
    if *cur == a { return }
    *cur = a;
    drop(cur);
    sync_person();
}

fn account() -> Option<(String, Option<String>)> { ACCOUNT.lock().unwrap().clone() }

/// The name set here, or the account's when signed in (the system account's is a fallback).
pub fn chosen_name() -> Option<String> {
    if let Some(a) = account() {
        let n = a.0.trim().to_string();
        return (!n.is_empty()).then_some(n);
    }
    let own = crate::prefs::prefs().profile_name.trim().to_string();
    (!own.is_empty()).then_some(own)
}

/// Who writes from this computer: the name chosen, else the system account's.
pub fn name() -> String { chosen_name().unwrap_or_else(fdl_core::comments::system_author) }

/// Where the picture set here is, if there is one.
pub fn own_picture() -> Option<String> {
    let f = crate::prefs::prefs().profile_avatar;
    if f.is_empty() { return None }
    let p = dir().join(f);
    p.is_file().then(|| p.to_string_lossy().into_owned())
}

/// The picture: the cloud account's when signed in, else the one set here.
pub fn picture() -> Option<String> {
    if let Some(a) = account() { return a.1; }
    own_picture()
}

/// `author`'s picture, when it is this computer's writer.
pub fn picture_of(author: &str) -> Option<String> { (author.trim() == name()).then(picture).flatten() }

/// The version history's commits from here name the person when one is chosen.
pub fn sync_person() {}

fn dir() -> PathBuf { fdl_core::store::Store::settings_dir() }

/// A picture's size in pixels.
#[cfg(not(target_family = "wasm"))]
pub fn image_size(path: &Path) -> Option<(u32, u32)> { image::image_dimensions(path).ok().filter(|(w, h)| *w > 0 && *h > 0) }

/// The side of the picture kept.
#[cfg(not(target_family = "wasm"))]
const SIDE: u32 = 512;

/// Encodes the cropped square at `(x, y)` with width `side` as a PNG data URL (up to 256×256)
/// for syncing to QingYu Cloud.
#[cfg(not(target_family = "wasm"))]
pub fn encode_avatar_data_url(src: &Path, x: f32, y: f32, side: f32) -> anyhow::Result<String> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let img = image::ImageReader::open(src)?.with_guessed_format()?.decode()?;
    let (w, h) = (img.width() as f32, img.height() as f32);
    let side = side.min(w).min(h).max(1.);
    let (x, y) = (x.clamp(0., w - side), y.clamp(0., h - side));
    let cut = img.crop_imm(x.round() as u32, y.round() as u32, side.round() as u32, side.round() as u32);
    let target = 256u32.min(side.round() as u32).max(1);
    let out = cut.resize_exact(target, target, image::imageops::FilterType::Lanczos3).to_rgba8();
    let mut bytes = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut bytes);
    image::DynamicImage::ImageRgba8(out).write_to(&mut cursor, image::ImageFormat::Png)?;
    Ok(format!("data:image/png;base64,{}", STANDARD.encode(bytes)))
}

/// Cuts the square `side` pixels wide at `(x, y)` out of `src`, keeps it as the picture (its new file
/// name), and returns that name; the last one's file goes.
#[cfg(not(target_family = "wasm"))]
pub fn save_avatar(src: &Path, x: f32, y: f32, side: f32) -> anyhow::Result<String> {
    let img = image::ImageReader::open(src)?.with_guessed_format()?.decode()?;
    let (w, h) = (img.width() as f32, img.height() as f32);
    let side = side.min(w).min(h).max(1.);
    let (x, y) = (x.clamp(0., w - side), y.clamp(0., h - side));
    let cut = img.crop_imm(x.round() as u32, y.round() as u32, side.round() as u32, side.round() as u32);
    let out = cut.resize_exact(SIDE.min(side.round() as u32).max(1), SIDE.min(side.round() as u32).max(1), image::imageops::FilterType::Lanczos3).to_rgba8();
    let name = format!("avatar-{}.png", fdl_core::time::now_ms());
    let d = dir();
    std::fs::create_dir_all(&d)?;
    let tmp = d.join(format!("{name}.part"));
    out.save_with_format(&tmp, image::ImageFormat::Png)?;
    std::fs::rename(&tmp, d.join(&name))?;
    remove_old(Some(&name));
    Ok(name)
}

/// The pictures kept here but `keep`.
pub fn remove_old(keep: Option<&str>) {
    let Ok(rd) = std::fs::read_dir(dir()) else { return };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.starts_with("avatar-") && Some(n.as_str()) != keep { let _ = std::fs::remove_file(e.path()); }
    }
}
