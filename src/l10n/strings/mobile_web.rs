//! 手机与网页: the Chinese key, then 繁體中文, 日本語, 한국어, Français, Español, العربية, Türkçe, Tiếng Việt
//! ("" where there is none yet: English shows). `python3 tools/l10n/keys.py --missing ja` lists what is left.
pub(super) const STRINGS: &[super::Row] = &[
    ("取消置顶", ["取消釘選", "ピン留めを外す", "고정 해제", "Désépingler", "Dejar de fijar", "إلغاء التثبيت", "Sabitlemeyi Kaldır", "Bỏ ghim"]),
];
