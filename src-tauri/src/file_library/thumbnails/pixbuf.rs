//! Linux 桌面 App 的 gdk-pixbuf（GTK 本来就带着）：PNG / JPEG / GIF / BMP / TIFF 是内置 loader，
//! WebP、HEIC、AVIF 要装对应的 loader 包（webp-pixbuf-loader、libheif-gdk-pixbuf、libavif-gdk-pixbuf）。
//! 没有 loader 的格式交给纯 Rust 兜底。

use gdk_pixbuf::prelude::*;
use gdk_pixbuf::{Pixbuf, PixbufLoader};
use std::sync::OnceLock;

/// 这台机器上 gdk-pixbuf 能解的扩展名，进程里只查一次。
fn extensions() -> &'static Vec<String> {
    static KNOWN: OnceLock<Vec<String>> = OnceLock::new();
    KNOWN.get_or_init(|| {
        Pixbuf::formats()
            .iter()
            .flat_map(|format| format.extensions())
            .map(|ext| ext.to_ascii_lowercase())
            .collect()
    })
}

pub(super) fn supports(ext: &str) -> bool {
    let aliases: &[&str] = match ext {
        "jpg" | "jpeg" => &["jpg", "jpeg"],
        "tif" | "tiff" => &["tif", "tiff"],
        "heic" | "heif" => &["heic", "heif"],
        other => return extensions().iter().any(|known| known == other),
    };
    extensions()
        .iter()
        .any(|known| aliases.contains(&known.as_str()))
}

pub(super) fn scale(bytes: &[u8], max_pixel_size: u32, out_png: bool) -> Option<Vec<u8>> {
    let max = i32::try_from(max_pixel_size).ok()?;
    let loader = PixbufLoader::new();
    // 知道原图尺寸后马上告诉 loader 目标尺寸，JPEG 等格式会在解码时直接降采样。
    loader.connect_size_prepared(move |loader, width, height| {
        let longest = width.max(height);
        if longest > max {
            let ratio = f64::from(max) / f64::from(longest);
            let fit = |side: i32| ((f64::from(side) * ratio).round() as i32).max(1);
            loader.set_size(fit(width), fit(height));
        }
    });
    let written = loader.write(bytes).is_ok();
    let closed = loader.close().is_ok();
    if !written || !closed {
        return None;
    }
    let pixbuf = loader.pixbuf()?;
    let pixbuf = pixbuf.apply_embedded_orientation().unwrap_or(pixbuf);
    let (kind, options): (&str, &[(&str, &str)]) = if out_png {
        ("png", &[])
    } else {
        ("jpeg", &[("quality", "82")])
    };
    // JPEG 不能带透明通道。
    let pixbuf = if !out_png && pixbuf.has_alpha() {
        let flat = Pixbuf::new(
            gdk_pixbuf::Colorspace::Rgb,
            false,
            8,
            pixbuf.width(),
            pixbuf.height(),
        )?;
        flat.fill(0xffff_ffff);
        pixbuf.composite(
            &flat,
            0,
            0,
            pixbuf.width(),
            pixbuf.height(),
            0.0,
            0.0,
            1.0,
            1.0,
            gdk_pixbuf::InterpType::Bilinear,
            255,
        );
        flat
    } else {
        pixbuf
    };
    pixbuf
        .save_to_bufferv(kind, options)
        .ok()
        .filter(|out| !out.is_empty())
}
