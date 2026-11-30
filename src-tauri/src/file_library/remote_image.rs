//! Download remote images safely and derive clean local filenames for `.attachments/`.
use super::Result;
use crate::link_preview::{public_target, PublicDns};
use reqwest::{
    header::{ACCEPT, CONTENT_TYPE},
    redirect::Policy,
    Client, Url,
};
use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::sync::Semaphore;
use uuid::Uuid;

pub(crate) const MAX_REMOTE_IMAGE: usize = 20 * 1024 * 1024;

pub(crate) struct DownloadedImage {
    pub preferred_name: String,
    pub ext: String,
    pub bytes: Vec<u8>,
}

static CLIENT_WITH_PROXY: OnceLock<Option<Client>> = OnceLock::new();
static CLIENT_NO_PROXY: OnceLock<Option<Client>> = OnceLock::new();
static REQUESTS: Semaphore = Semaphore::const_new(8);

fn build_client(allow_proxy: bool) -> Option<Client> {
    let mut builder = Client::builder()
        .referer(false)
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() < 5 && public_target(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(30))
        .user_agent("Mozilla/5.0 (compatible; QingYu)");
    if !allow_proxy {
        builder = builder.no_proxy().dns_resolver(Arc::new(PublicDns));
    }
    builder.build().ok()
}

fn client(allow_proxy: bool) -> Result<&'static Client> {
    let slot = if allow_proxy {
        &CLIENT_WITH_PROXY
    } else {
        &CLIENT_NO_PROXY
    };
    slot.get_or_init(|| build_client(allow_proxy))
        .as_ref()
        .ok_or_else(|| "无法初始化网络下载客户端".into())
}

fn ext_from_mime(content_type: &str) -> Option<&'static str> {
    let mime = content_type.split(';').next()?.trim().to_ascii_lowercase();
    match mime.as_str() {
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/webp" => Some("webp"),
        "image/gif" => Some("gif"),
        "image/avif" => Some("avif"),
        "image/svg+xml" => Some("svg"),
        "image/bmp" | "image/x-ms-bmp" => Some("bmp"),
        "image/x-icon" | "image/vnd.microsoft.icon" => Some("ico"),
        _ => None,
    }
}

fn ext_from_magic(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("png");
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some("jpg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    if bytes.starts_with(b"BM") {
        return Some("bmp");
    }
    if bytes.starts_with(b"\x00\x00\x01\x00") {
        return Some("ico");
    }
    if bytes.len() >= 12
        && &bytes[4..8] == b"ftyp"
        && matches!(&bytes[8..12], b"avif" | b"avis")
    {
        return Some("avif");
    }
    None
}

fn is_known_image_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "svg" | "bmp" | "ico"
    )
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (
                (bytes[index + 1] as char).to_digit(16),
                (bytes[index + 2] as char).to_digit(16),
            ) {
                out.push((hi * 16 + lo) as u8);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn normalize_stem(raw: &str) -> String {
    let mut out = String::new();
    let mut last_sep = false;
    for ch in raw.chars() {
        if ch.is_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
            last_sep = false;
        } else if !last_sep {
            out.push('-');
            last_sep = true;
        }
    }
    let trimmed = out.trim_matches(|ch| ch == '-' || ch == '_');
    if trimmed.len() <= 120 {
        return trimmed.to_string();
    }
    let mut end = 120;
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end]
        .trim_end_matches(|ch| ch == '-' || ch == '_')
        .to_string()
}

pub(crate) fn preferred_filename(url: &Url, ext: &str) -> String {
    let segment = url
        .path_segments()
        .and_then(|segments| segments.rev().find(|segment| !segment.is_empty()))
        .map(percent_decode)
        .unwrap_or_default();
    let (raw_stem, had_image_ext) = match segment.rsplit_once('.') {
        Some((stem, url_ext)) if !stem.is_empty() && is_known_image_ext(url_ext) => (stem, true),
        _ => (segment.as_str(), false),
    };
    let stem = normalize_stem(raw_stem);
    let unusable = stem.is_empty()
        || stem.starts_with('.')
        || stem.eq_ignore_ascii_case("s3-connection")
        || (!had_image_ext && stem.len() > 64);
    if unusable {
        format!("{}.{ext}", Uuid::new_v4())
    } else {
        format!("{stem}.{ext}")
    }
}

pub(crate) async fn fetch(target: &str, allow_proxy: bool) -> Result<DownloadedImage> {
    if target.len() > 4096 {
        return Err("图片地址过长".into());
    }
    let parsed = Url::parse(target).map_err(|_| "图片地址无效")?;
    if !public_target(&parsed) {
        return Err("不支持下载该图片地址".into());
    }
    let _permit = REQUESTS
        .acquire()
        .await
        .map_err(|_| "下载队列不可用")?;
    let mut response = client(allow_proxy)?
        .get(parsed)
        .header(ACCEPT, "image/avif,image/webp,image/apng,image/*,*/*;q=0.8")
        .send()
        .await
        .map_err(|_| "图片下载失败，请检查网络连接")?;
    if !response.status().is_success() {
        return Err(format!("图片下载失败（HTTP {}）", response.status().as_u16()));
    }
    let final_url = response.url().clone();
    if !public_target(&final_url) {
        return Err("图片重定向到了不受支持的地址".into());
    }
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let mime_ext = ext_from_mime(&content_type);
    if mime_ext.is_none()
        && !content_type.is_empty()
        && !content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case("application/octet-stream")
        && !content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case("binary/octet-stream")
    {
        return Err("远程链接返回的不是受支持的图片格式".into());
    }
    if response
        .content_length()
        .is_some_and(|size| size > MAX_REMOTE_IMAGE as u64)
    {
        return Err("图片超过 20 MiB 上限".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "读取图片数据失败")?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_REMOTE_IMAGE {
            return Err("图片超过 20 MiB 上限".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() {
        return Err("下载的图片内容为空".into());
    }
    let ext = mime_ext
        .or_else(|| ext_from_magic(&bytes))
        .ok_or("无法识别远程图片格式")?;
    let preferred_name = preferred_filename(&final_url, ext);
    Ok(DownloadedImage {
        preferred_name,
        ext: ext.into(),
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_readable_filenames_and_falls_back_for_opaque_tokens() {
        let normal = Url::parse("https://cdn.example.com/photos/徒手深蹲%20v2%20(1).png?w=800").unwrap();
        assert_eq!(preferred_filename(&normal, "png"), "徒手深蹲-v2-1.png");

        let renamed = Url::parse("https://cdn.example.com/photos/cover.jpeg").unwrap();
        assert_eq!(preferred_filename(&renamed, "webp"), "cover.webp");

        let token = Url::parse("https://images.openai.com/static-rsc-4/kGUOII-fO245Rj6vYz8g9YDr1Qm86uYdmfvnchSCYQEM0YXxTYBmHPZsNvxwXE1Y3Jk_7SPc_VRmsNcCNRXvH5PPcTMOrlklk-kP8KyRWdPP4K6OuMYAjU9sSHmoqQurf-a2bZkV5I?purpose=inline").unwrap();
        let name = preferred_filename(&token, "jpg");
        assert!(name.ends_with(".jpg"));
        assert!(Uuid::parse_str(name.trim_end_matches(".jpg")).is_ok());
    }

    #[test]
    fn sniffs_common_image_magic_bytes() {
        assert_eq!(ext_from_magic(b"\x89PNG\r\n\x1a\nxxxx"), Some("png"));
        assert_eq!(ext_from_magic(b"\xff\xd8\xff\xe0xxxx"), Some("jpg"));
        assert_eq!(ext_from_magic(b"GIF89axxxx"), Some("gif"));
        assert_eq!(ext_from_magic(b"RIFF\x00\x00\x00\x00WEBP"), Some("webp"));
        assert_eq!(ext_from_magic(b"<html>not image</html>"), None);
    }

    #[test]
    fn flat_import_keeps_filename_and_falls_back_to_uuid_on_collision() {
        use crate::file_library::{attachments, DiskLibrary};
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("note.md"), "# 笔记\n").unwrap();
        let store = DiskLibrary::open(dir.path().to_path_buf(), None).unwrap();
        let id = store.data.notes[0].id.clone();

        let first = attachments::import_flat(&store, &id, "calisthenics.png", "png", b"\x89PNG\r\n\x1a\n1").unwrap();
        assert_eq!(first.name, "calisthenics.png");
        assert_eq!(first.path, ".attachments/calisthenics.png");
        assert!(dir.path().join(".attachments/calisthenics.png").is_file());

        let second = attachments::import_flat(&store, &id, "calisthenics.png", "png", b"\x89PNG\r\n\x1a\n2").unwrap();
        assert_ne!(second.name, "calisthenics.png");
        assert!(second.path.starts_with(".attachments/"));
        assert!(second.name.ends_with(".png"));
        assert!(Uuid::parse_str(second.name.trim_end_matches(".png")).is_ok());
        assert!(dir.path().join(&second.path).is_file());
    }
}
