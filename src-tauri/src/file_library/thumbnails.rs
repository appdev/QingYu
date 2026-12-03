//! On-demand image thumbnail scaling and disk cache for `qingyu-asset://...?w=<px>`.
//! Only large static raster images (> 128 KiB) with an explicit `w` query parameter are scaled;
//! small images, GIFs, SVGs, and non-image attachments pass through untouched.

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
    if !meta.is_file() || meta.len() < MIN_SCALE_BYTES {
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
    let scaled = scale_image_native(&source_bytes, width, out_png)?;
    // 如果缩放后反而比原图大（罕见压缩情况），放弃缩略图，直接透传原图
    if scaled.len() as u64 >= meta.len() {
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

/// macOS 原生 ImageIO 硬件加速缩略图生成：
/// 自动处理 EXIF 旋转，原生支持 JPEG / PNG / WebP / HEIC / HEIF / AVIF / TIFF，零第三方 crate 依赖。
#[cfg(target_os = "macos")]
fn scale_image_native(source_bytes: &[u8], max_pixel_size: u32, out_png: bool) -> Option<Vec<u8>> {
    use std::ffi::c_void;
    use std::ptr;

    type CFAllocatorRef = *const c_void;
    type CFTypeRef = *const c_void;
    type CFDataRef = *const c_void;
    type CFMutableDataRef = *mut c_void;
    type CFDictionaryRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFNumberRef = *const c_void;
    type CFBooleanRef = *const c_void;
    type CGImageSourceRef = *const c_void;
    type CGImageDestinationRef = *const c_void;
    type CGImageRef = *const c_void;
    type CFIndex = isize;

    const K_CF_NUMBER_SINT32_TYPE: CFIndex = 3;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFAllocatorDefault: CFAllocatorRef;
        static kCFBooleanTrue: CFBooleanRef;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;

        fn CFDataCreate(allocator: CFAllocatorRef, bytes: *const u8, length: CFIndex) -> CFDataRef;
        fn CFDataCreateMutable(allocator: CFAllocatorRef, capacity: CFIndex) -> CFMutableDataRef;
        fn CFDataGetLength(the_data: CFDataRef) -> CFIndex;
        fn CFDataGetBytePtr(the_data: CFDataRef) -> *const u8;
        fn CFNumberCreate(
            allocator: CFAllocatorRef,
            the_type: CFIndex,
            value_ptr: *const c_void,
        ) -> CFNumberRef;
        fn CFStringCreateWithBytes(
            alloc: CFAllocatorRef,
            bytes: *const u8,
            num_bytes: CFIndex,
            encoding: u32,
            is_external_representation: u8,
        ) -> CFStringRef;
        fn CFDictionaryCreate(
            allocator: CFAllocatorRef,
            keys: *const CFTypeRef,
            values: *const CFTypeRef,
            num_values: CFIndex,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFDictionaryRef;
        fn CFRelease(cf: CFTypeRef);
    }

    #[link(name = "ImageIO", kind = "framework")]
    extern "C" {
        static kCGImageSourceCreateThumbnailFromImageAlways: CFStringRef;
        static kCGImageSourceThumbnailMaxPixelSize: CFStringRef;
        static kCGImageSourceCreateThumbnailWithTransform: CFStringRef;
        static kCGImageSourceShouldCacheImmediately: CFStringRef;

        fn CGImageSourceCreateWithData(
            data: CFDataRef,
            options: CFDictionaryRef,
        ) -> CGImageSourceRef;
        fn CGImageSourceCreateThumbnailAtIndex(
            isrc: CGImageSourceRef,
            index: usize,
            options: CFDictionaryRef,
        ) -> CGImageRef;
        fn CGImageDestinationCreateWithData(
            data: CFMutableDataRef,
            type_uti: CFStringRef,
            count: usize,
            options: CFDictionaryRef,
        ) -> CGImageDestinationRef;
        fn CGImageDestinationAddImage(
            idst: CGImageDestinationRef,
            image: CGImageRef,
            properties: CFDictionaryRef,
        );
        fn CGImageDestinationFinalize(idst: CGImageDestinationRef) -> u8;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGImageRelease(image: CGImageRef);
    }

    struct CfGuard(CFTypeRef);
    impl Drop for CfGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    unsafe {
        let cf_data = CFDataCreate(
            kCFAllocatorDefault,
            source_bytes.as_ptr(),
            source_bytes.len() as CFIndex,
        );
        if cf_data.is_null() {
            return None;
        }
        let _data_guard = CfGuard(cf_data);

        let image_source = CGImageSourceCreateWithData(cf_data, ptr::null());
        if image_source.is_null() {
            return None;
        }
        let _src_guard = CfGuard(image_source);

        let max_px_i32 = max_pixel_size as i32;
        let max_px_num = CFNumberCreate(
            kCFAllocatorDefault,
            K_CF_NUMBER_SINT32_TYPE,
            (&max_px_i32 as *const i32).cast::<c_void>(),
        );
        if max_px_num.is_null() {
            return None;
        }
        let _num_guard = CfGuard(max_px_num);

        let keys: [CFTypeRef; 4] = [
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceThumbnailMaxPixelSize,
            kCGImageSourceCreateThumbnailWithTransform,
            kCGImageSourceShouldCacheImmediately,
        ];
        let values: [CFTypeRef; 4] = [kCFBooleanTrue, max_px_num, kCFBooleanTrue, kCFBooleanTrue];
        let options = CFDictionaryCreate(
            kCFAllocatorDefault,
            keys.as_ptr(),
            values.as_ptr(),
            keys.len() as CFIndex,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        );
        if options.is_null() {
            return None;
        }
        let _opt_guard = CfGuard(options);

        let thumb = CGImageSourceCreateThumbnailAtIndex(image_source, 0, options);
        if thumb.is_null() {
            return None;
        }
        struct ImgGuard(CGImageRef);
        impl Drop for ImgGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe { CGImageRelease(self.0) };
                }
            }
        }
        let _thumb_guard = ImgGuard(thumb);

        let out_data = CFDataCreateMutable(kCFAllocatorDefault, 0);
        if out_data.is_null() {
            return None;
        }
        let _out_guard = CfGuard(out_data.cast::<c_void>());

        let uti_bytes: &[u8] = if out_png {
            b"public.png"
        } else {
            b"public.jpeg"
        };
        let uti = CFStringCreateWithBytes(
            kCFAllocatorDefault,
            uti_bytes.as_ptr(),
            uti_bytes.len() as CFIndex,
            K_CF_STRING_ENCODING_UTF8,
            0,
        );
        if uti.is_null() {
            return None;
        }
        let _uti_guard = CfGuard(uti);

        let dest = CGImageDestinationCreateWithData(out_data, uti, 1, ptr::null());
        if dest.is_null() {
            return None;
        }
        let _dest_guard = CfGuard(dest);

        CGImageDestinationAddImage(dest, thumb, ptr::null());
        if CGImageDestinationFinalize(dest) == 0 {
            return None;
        }

        let len = CFDataGetLength(out_data.cast::<c_void>());
        if len <= 0 {
            return None;
        }
        let ptr_bytes = CFDataGetBytePtr(out_data.cast::<c_void>());
        if ptr_bytes.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(ptr_bytes, len as usize).to_vec())
    }
}

#[cfg(not(target_os = "macos"))]
fn scale_image_native(
    _source_bytes: &[u8],
    _max_pixel_size: u32,
    _out_png: bool,
) -> Option<Vec<u8>> {
    None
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
