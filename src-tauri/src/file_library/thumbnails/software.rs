//! Windows、Linux 和 Web 服务端的兜底：系统解码器不支持这种格式或者解码失败时，
//! 用纯 Rust 的库解码再缩小。软件解码比系统慢一个数量级、也更吃内存，
//! 所以限制像素数，同时只解一张 HEIC / AVIF，并且整个过程最多 10 秒。

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::{DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder, ImageReader, RgbaImage};
use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use zenpixels::{ChannelLayout, ChannelType};

const MAX_PIXELS: u64 = 40_000_000;
const MAX_ALLOC: u64 = 512 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(10);
const JPEG_QUALITY: u8 = 82;

/// 同时在跑的软件解码数：普通位图两张，HEIC / AVIF 一张（大图解码峰值能到上百 MB）。
struct Gate {
    busy: Mutex<usize>,
    freed: Condvar,
    limit: usize,
}

struct Slot<'a>(&'a Gate);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        if let Ok(mut busy) = self.0.busy.lock() {
            *busy -= 1;
        }
        self.0.freed.notify_one();
    }
}

impl Gate {
    const fn new(limit: usize) -> Self {
        Self {
            busy: Mutex::new(0),
            freed: Condvar::new(),
            limit,
        }
    }

    /// 排队等空位；等到截止时间还没轮到就放弃，这张图按失败处理。
    fn enter(&self, deadline: Instant) -> Option<Slot<'_>> {
        let mut busy: MutexGuard<'_, usize> = self.busy.lock().ok()?;
        while *busy >= self.limit {
            let left = deadline.checked_duration_since(Instant::now())?;
            busy = self.freed.wait_timeout(busy, left).ok()?.0;
        }
        *busy += 1;
        Some(Slot(self))
    }
}

static RASTER: Gate = Gate::new(2);
static HEAVY: Gate = Gate::new(1);

/// 到点就让 HEIC / AVIF 解码器停下来。
struct Deadline(Instant);

impl heic::Stop for Deadline {
    fn check(&self) -> Result<(), heic::StopReason> {
        if Instant::now() > self.0 {
            Err(heic::StopReason::TimedOut)
        } else {
            Ok(())
        }
    }
}

pub(super) fn scale(
    bytes: &[u8],
    ext: &str,
    max_pixel_size: u32,
    out_png: bool,
) -> Option<Vec<u8>> {
    let deadline = Instant::now() + DEADLINE;
    let heavy = matches!(ext, "heic" | "heif" | "avif");
    let _slot = if heavy {
        HEAVY.enter(deadline)?
    } else {
        RASTER.enter(deadline)?
    };
    // 解码库自己的问题（比如 rav1d 多线程路径会 panic）不能把整个附件请求带走。
    let image = catch_unwind(AssertUnwindSafe(|| {
        decode(bytes, ext, max_pixel_size, &Deadline(deadline))
    }))
    .ok()??;
    encode(&shrink(image, max_pixel_size), out_png)
}

fn decode(bytes: &[u8], ext: &str, max_pixel_size: u32, stop: &Deadline) -> Option<RgbaImage> {
    match ext {
        "heic" | "heif" => decode_heic(bytes, max_pixel_size, stop),
        "avif" => decode_avif(bytes, stop),
        _ => decode_raster(bytes),
    }
}

fn decode_raster(bytes: &[u8]) -> Option<RgbaImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return None;
    }
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    Some(image.to_rgba8())
}

fn decode_heic(bytes: &[u8], max_pixel_size: u32, stop: &Deadline) -> Option<RgbaImage> {
    let config = heic::DecoderConfig::new();
    // iPhone 照片一般带一张几百像素的内嵌缩略图，够大就直接用，省掉整张解码。
    if let Ok(Some(thumb)) = config.decode_thumbnail(bytes, heic::PixelLayout::Rgba8) {
        if thumb.width.max(thumb.height) >= max_pixel_size {
            return RgbaImage::from_raw(thumb.width, thumb.height, thumb.data);
        }
    }
    let mut limits = heic::Limits::default();
    limits.max_pixels = Some(MAX_PIXELS);
    limits.max_memory_bytes = Some(MAX_ALLOC);
    let output = config
        .decode_request(bytes)
        .with_output_layout(heic::PixelLayout::Rgba8)
        .with_limits(&limits)
        .with_stop(stop)
        .decode()
        .ok()?;
    RgbaImage::from_raw(output.width, output.height, output.data)
}

fn decode_avif(bytes: &[u8], stop: &Deadline) -> Option<RgbaImage> {
    // 自动多线程（threads = 0）解某些网页 AVIF 时 rav1d-safe 会 panic 后卡死，固定单线程。
    let config = zenavif::DecoderConfig::new()
        .threads(1)
        .prefer_8bit(true)
        .frame_size_limit(MAX_PIXELS as u32);
    let mut decoder = zenavif::ManagedAvifDecoder::new(bytes, &config).ok()?;
    let declared = decoder.probe_info().ok()?;
    let buffer = decoder.decode(stop).ok()?;
    let descriptor = buffer.descriptor();
    let (width, height) = (buffer.width(), buffer.height());
    // zenavif 0.1.6 不会拼网格图（Apple 等导出的大图常是 512×512 的块拼成），解出来是一长条，
    // 和文件里写的尺寸对不上，这种结果不能用。
    if (width, height) != (declared.width, declared.height) {
        return None;
    }
    let wide = match descriptor.channel_type() {
        ChannelType::U8 => false,
        ChannelType::U16 => true,
        _ => return None,
    };
    let layout = descriptor.layout();
    let channels = layout.channels();
    let raw = buffer.copy_to_contiguous_bytes();
    let sample = |index: usize| -> u8 {
        if wide {
            // 16 位按本机字节序存放，取高 8 位。
            (u16::from_ne_bytes([raw[index * 2], raw[index * 2 + 1]]) >> 8) as u8
        } else {
            raw[index]
        }
    };
    let pixels = width as usize * height as usize;
    if raw.len() < pixels * channels * if wide { 2 } else { 1 } {
        return None;
    }
    let mut rgba = Vec::with_capacity(pixels * 4);
    for pixel in 0..pixels {
        let base = pixel * channels;
        let [r, g, b, a] = match layout {
            ChannelLayout::Gray => [sample(base), sample(base), sample(base), 255],
            ChannelLayout::GrayAlpha => {
                [sample(base), sample(base), sample(base), sample(base + 1)]
            }
            ChannelLayout::Rgb => [sample(base), sample(base + 1), sample(base + 2), 255],
            ChannelLayout::Rgba => [
                sample(base),
                sample(base + 1),
                sample(base + 2),
                sample(base + 3),
            ],
            ChannelLayout::Bgra => [
                sample(base + 2),
                sample(base + 1),
                sample(base),
                sample(base + 3),
            ],
            _ => return None,
        };
        rgba.extend_from_slice(&[r, g, b, a]);
    }
    RgbaImage::from_raw(width, height, rgba)
}

fn shrink(image: RgbaImage, max_pixel_size: u32) -> RgbaImage {
    let (width, height) = image.dimensions();
    let longest = width.max(height);
    if longest <= max_pixel_size {
        return image;
    }
    let ratio = f64::from(max_pixel_size) / f64::from(longest);
    let fit = |side: u32| ((f64::from(side) * ratio).round() as u32).max(1);
    image::imageops::thumbnail(&image, fit(width), fit(height))
}

fn encode(image: &RgbaImage, out_png: bool) -> Option<Vec<u8>> {
    let (width, height) = image.dimensions();
    let mut out = Vec::new();
    if out_png {
        PngEncoder::new(&mut out)
            .write_image(image.as_raw(), width, height, ExtendedColorType::Rgba8)
            .ok()?;
    } else {
        let rgb = DynamicImage::ImageRgba8(image.clone()).to_rgb8();
        JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
            .encode_image(&rgb)
            .ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
        });
        let mut out = Vec::new();
        PngEncoder::new(&mut out)
            .write_image(image.as_raw(), width, height, ExtendedColorType::Rgba8)
            .unwrap();
        out
    }

    #[test]
    fn shrinks_rasters_to_the_requested_size() {
        let scaled = scale(&png(800, 400), "png", 256, false).unwrap();
        assert!(scaled.starts_with(&[0xFF, 0xD8]));
        let decoded = image::load_from_memory(&scaled).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (256, 128));
    }

    #[test]
    fn rejects_garbage_without_panicking() {
        assert!(scale(&[], "png", 256, false).is_none());
        assert!(scale(b"not an image", "heic", 256, false).is_none());
        assert!(scale(b"not an image", "avif", 256, false).is_none());
        assert!(scale(b"not an image", "jpg", 256, false).is_none());
    }
}
