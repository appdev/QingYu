//! On-demand image thumbnail scaling and disk cache for `qingyu-asset://...?w=<px>`.
//! Only large static raster images (> 128 KiB) with an explicit `w` query parameter are scaled;
//! small images, GIFs, SVGs, and non-image attachments pass through untouched.
//! HEIC is the exception outside Apple platforms: their web views cannot show it at all,
//! so it is always converted to JPEG, whatever its size.

#[cfg(target_os = "android")]
mod android;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod imageio;
#[cfg(all(target_os = "linux", feature = "app"))]
mod pixbuf;
#[cfg(all(
    not(any(target_os = "macos", target_os = "ios", target_os = "android")),
    any(feature = "app", feature = "server")
))]
mod software;
#[cfg(windows)]
mod wic;

use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) const MIN_SCALE_BYTES: u64 = 128 * 1024;
pub(crate) const MIN_WIDTH: u32 = 32;
pub(crate) const MAX_WIDTH: u32 = 2048;
/// 缓存目录超过这个大小就从最久没用过的删起，删到 `CACHE_TRIM_TO` 以下。
const CACHE_LIMIT: u64 = 256 * 1024 * 1024;
const CACHE_TRIM_TO: u64 = 192 * 1024 * 1024;
static CACHE_TRIMMED: AtomicBool = AtomicBool::new(false);

pub(crate) fn parse_width(raw: Option<&str>) -> Option<u32> {
    let value = raw?.trim().parse::<u32>().ok()?;
    if value == 0 {
        return None;
    }
    Some(value.clamp(MIN_WIDTH, MAX_WIDTH))
}

pub(crate) fn is_scalable_static_image(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "heic" | "heif" | "avif" | "bmp" | "tif" | "tiff"
    )
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

/// 除了 Apple 平台，WebView 都显示不了 HEIC，不管多大都要转码。
fn must_transcode(ext: &str) -> bool {
    !cfg!(any(target_os = "macos", target_os = "ios")) && matches!(ext, "heic" | "heif")
}

fn prefers_png(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "png" | "webp"))
}

fn cache_file_path(
    cache_dir: &Path,
    path: &Path,
    len: u64,
    modified_ns: u128,
    width: u32,
) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(path.to_string_lossy().as_bytes());
    hasher.update(b"|");
    hasher.update(len.to_le_bytes());
    hasher.update(modified_ns.to_le_bytes());
    hasher.update(width.to_le_bytes());
    let ext = if prefers_png(path) { "png" } else { "jpg" };
    cache_dir.join(format!("{:x}.{ext}", hasher.finalize()))
}

/// 尝试读取或生成缩略图。返回 `Some((mime, bytes))` 表示命中或生成成功；
/// 返回 `None` 表示无需缩放（小图/动图/非图片/平台不支持）或缩放失败，调用方直接透传原图。
pub(crate) fn get_or_create_thumbnail(
    path: &Path,
    width: u32,
    cache_dir: Option<&Path>,
) -> Option<(&'static str, Vec<u8>)> {
    if !is_scalable_static_image(path) {
        return None;
    }
    let meta = fs::metadata(path).ok()?;
    let ext = extension(path);
    let transcode = must_transcode(&ext);
    if !meta.is_file() || (meta.len() < MIN_SCALE_BYTES && !transcode) {
        return None;
    }
    let modified_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());

    let out_png = prefers_png(path);
    let out_mime = if out_png { "image/png" } else { "image/jpeg" };

    let cache_path =
        cache_dir.map(|dir| cache_file_path(dir, path, meta.len(), modified_ns, width));
    if let Some(ref cached) = cache_path {
        if let Ok(bytes) = fs::read(cached) {
            if !bytes.is_empty() {
                // 修改时间当作最近使用时间，清理时按它排先后。
                if let Ok(file) = fs::File::options().write(true).open(cached) {
                    let _ = file.set_modified(SystemTime::now());
                }
                return Some((out_mime, bytes));
            }
        }
    }

    let source_bytes = fs::read(path).ok()?;
    let scaled = scale_image(&source_bytes, &ext, width, out_png)?;
    // 如果缩放后反而比原图大（罕见压缩情况），放弃缩略图，直接透传原图；必须转码的格式除外。
    if scaled.len() as u64 >= meta.len() && !transcode {
        return None;
    }

    if let Some(ref cached) = cache_path {
        if let Some(parent) = cached.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let tmp = cached.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        if fs::write(&tmp, &scaled).is_ok() {
            if fs::rename(&tmp, cached).is_err() {
                let _ = fs::remove_file(&tmp);
            }
        }
        // 每次启动后第一次写入时在后台清一次。附件改了或删了，旧缩略图不会再被读到，只能靠这里回收。
        if let Some(dir) = cached.parent() {
            if !CACHE_TRIMMED.swap(true, Ordering::Relaxed) {
                let dir = dir.to_path_buf();
                std::thread::spawn(move || trim_cache(&dir, CACHE_LIMIT, CACHE_TRIM_TO));
            }
        }
    }

    Some((out_mime, scaled))
}

fn trim_cache(dir: &Path, limit: u64, trim_to: u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            meta.is_file().then(|| {
                (
                    meta.modified().unwrap_or(UNIX_EPOCH),
                    meta.len(),
                    entry.path(),
                )
            })
        })
        .collect();
    let mut total: u64 = files.iter().map(|(_, len, _)| len).sum();
    if total <= limit {
        return;
    }
    files.sort_by_key(|(modified, _, _)| *modified);
    for (_, len, path) in files {
        if total <= trim_to {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

/// 先交给系统解码器（ImageIO、WIC、gdk-pixbuf、Android BitmapFactory），系统不支持这种格式
/// 或者解码失败时，Windows、Linux 和 Web 服务端再用纯 Rust 的解码库兜底；Apple 和 Android 不带兜底。
fn scale_image(source_bytes: &[u8], ext: &str, max_pixel_size: u32, out_png: bool) -> Option<Vec<u8>> {
    if let Some(scaled) = system_scale(source_bytes, ext, max_pixel_size, out_png) {
        return Some(scaled);
    }
    #[cfg(all(
        not(any(target_os = "macos", target_os = "ios", target_os = "android")),
        any(feature = "app", feature = "server")
    ))]
    {
        software::scale(source_bytes, ext, max_pixel_size, out_png)
    }
    #[cfg(not(all(
        not(any(target_os = "macos", target_os = "ios", target_os = "android")),
        any(feature = "app", feature = "server")
    )))]
    {
        let _ = ext;
        None
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn system_scale(source_bytes: &[u8], _ext: &str, max_pixel_size: u32, out_png: bool) -> Option<Vec<u8>> {
    imageio::scale(source_bytes, max_pixel_size, out_png)
}

#[cfg(windows)]
fn system_scale(source_bytes: &[u8], ext: &str, max_pixel_size: u32, out_png: bool) -> Option<Vec<u8>> {
    // 这台机器没装对应的 WIC 扩展（HEIF、AV1）时记下来，以后同格式直接走兜底。
    if system_unsupported(ext) {
        return None;
    }
    match wic::scale(source_bytes, max_pixel_size, out_png) {
        wic::Scaled::Done(bytes) => Some(bytes),
        wic::Scaled::Unsupported => {
            mark_system_unsupported(ext);
            None
        }
        wic::Scaled::Failed => None,
    }
}

#[cfg(all(target_os = "linux", feature = "app"))]
fn system_scale(source_bytes: &[u8], ext: &str, max_pixel_size: u32, out_png: bool) -> Option<Vec<u8>> {
    if !pixbuf::supports(ext) {
        return None;
    }
    pixbuf::scale(source_bytes, max_pixel_size, out_png)
}

#[cfg(target_os = "android")]
fn system_scale(source_bytes: &[u8], _ext: &str, max_pixel_size: u32, out_png: bool) -> Option<Vec<u8>> {
    android::scale(source_bytes, max_pixel_size, out_png)
}

/// Web 服务端（无界面的 Linux 等）没有可用的系统解码器。
#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    windows,
    target_os = "android",
    all(target_os = "linux", feature = "app")
)))]
fn system_scale(_source_bytes: &[u8], _ext: &str, _max_pixel_size: u32, _out_png: bool) -> Option<Vec<u8>> {
    None
}

#[cfg(windows)]
static SYSTEM_UNSUPPORTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

#[cfg(windows)]
fn system_unsupported(ext: &str) -> bool {
    SYSTEM_UNSUPPORTED.lock().is_ok_and(|list| list.iter().any(|known| known == ext))
}

#[cfg(windows)]
fn mark_system_unsupported(ext: &str) {
    if let Ok(mut list) = SYSTEM_UNSUPPORTED.lock() {
        if !list.iter().any(|known| known == ext) {
            list.push(ext.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn trims_least_recently_used_thumbnails_past_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let day = std::time::Duration::from_secs(86_400);
        for (name, age) in [("old", 3), ("mid", 2), ("new", 1)] {
            let path = dir.path().join(format!("{name}.jpg"));
            fs::write(&path, [0u8; 100]).unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(SystemTime::now() - day * age)
                .unwrap();
        }
        trim_cache(dir.path(), 300, 300);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
        trim_cache(dir.path(), 250, 150);
        assert!(!dir.path().join("old.jpg").exists());
        assert!(!dir.path().join("mid.jpg").exists());
        assert!(dir.path().join("new.jpg").exists());
    }

    #[test]
    fn parses_width_and_filters_extensions() {
        assert_eq!(parse_width(None), None);
        assert_eq!(parse_width(Some("0")), None);
        assert_eq!(parse_width(Some("12")), Some(MIN_WIDTH));
        assert_eq!(parse_width(Some("160")), Some(160));
        assert_eq!(parse_width(Some("9999")), Some(MAX_WIDTH));

        assert!(is_scalable_static_image(Path::new("a.png")));
        assert!(is_scalable_static_image(Path::new("a.HEIC")));
        assert!(!is_scalable_static_image(Path::new("anim.gif")));
        assert!(!is_scalable_static_image(Path::new("vec.svg")));
        assert!(!is_scalable_static_image(Path::new("doc.pdf")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_imageio_scales_large_bmp_and_caches_thumbnail() {
        let dir = tempdir().unwrap();
        let cache_dir = dir.path().join("cache");
        let img_path = dir.path().join("large.bmp");

        // 构造一张 600x400 的 24-bit 无压缩 BMP（约 720 KiB > 128 KiB）
        let w: u32 = 600;
        let h: u32 = 400;
        let row_bytes = w * 3;
        let pixel_size = row_bytes * h;
        let file_size = 54 + pixel_size;
        let mut bmp = Vec::with_capacity(file_size as usize);
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&file_size.to_le_bytes());
        bmp.extend_from_slice(&[0u8; 4]);
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&(w as i32).to_le_bytes());
        bmp.extend_from_slice(&(h as i32).to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&24u16.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&pixel_size.to_le_bytes());
        bmp.extend_from_slice(&2835i32.to_le_bytes());
        bmp.extend_from_slice(&2835i32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        for y in 0..h {
            for x in 0..w {
                bmp.push((x % 256) as u8);
                bmp.push((y % 256) as u8);
                bmp.push(128);
            }
        }
        fs::write(&img_path, &bmp).unwrap();

        // 1. 首次请求应生成缩略图并写入缓存
        let (mime1, thumb1) = get_or_create_thumbnail(&img_path, 160, Some(&cache_dir))
            .expect("macOS ImageIO 应对大于 128KiB 的静态位图生成缩略图");
        assert_eq!(mime1, "image/jpeg");
        assert!(thumb1.starts_with(&[0xFF, 0xD8]));
        assert!(thumb1.len() < 30_000, "缩略图体积应远小于 720 KiB 原图");

        // 2. 第二次请求直接命中磁盘缓存，结果完全一致
        let (mime2, thumb2) = get_or_create_thumbnail(&img_path, 160, Some(&cache_dir)).unwrap();
        assert_eq!(mime2, mime1);
        assert_eq!(thumb2, thumb1);

        // 3. 小于 128 KiB 的小图应跳过缩放
        let small_path = dir.path().join("small.bmp");
        fs::write(&small_path, &bmp[..1024]).unwrap();
        assert!(get_or_create_thumbnail(&small_path, 160, Some(&cache_dir)).is_none());
    }
}
