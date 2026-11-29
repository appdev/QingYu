use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(target_os = "android")]
use tauri::Manager;

#[cfg(any(target_os = "android", target_os = "ios"))]
const INBOX_DIR_NAME: &str = "shared_inbox";
const FOLDERS_FILE_NAME: &str = "folders.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedInboxItem {
    pub id: String,
    #[serde(default = "default_target")]
    pub target: String,
    #[serde(default)]
    pub folder_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedFolderOption {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub path: Option<String>,
}

fn default_target() -> String {
    "memo".to_string()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

async fn inbox_dir(app: &tauri::AppHandle) -> Result<Option<PathBuf>, String> {
    #[cfg(target_os = "android")]
    {
        let base = app
            .path()
            .app_data_dir()
            .map_err(|error| error.to_string())?;
        Ok(Some(base.join(INBOX_DIR_NAME)))
    }
    #[cfg(target_os = "ios")]
    {
        let container = tauri_plugin_editor_menu::app_group_container(app).await?;
        Ok(container.map(|path| PathBuf::from(path).join(INBOX_DIR_NAME)))
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let _ = app;
        Ok(None)
    }
}

fn list_dir(dir: &Path) -> Result<Vec<SharedInboxItem>, String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };

    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        if path.file_name().and_then(|name| name.to_str()) == Some(FOLDERS_FILE_NAME) {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(mut item) = serde_json::from_str::<SharedInboxItem>(&raw) else {
            continue;
        };
        if !valid_id(&item.id) {
            continue;
        }
        if item.target != "memo" && item.target != "note" {
            item.target = default_target();
        }
        items.push(item);
    }

    items.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(items)
}

fn ack_dir(dir: &Path, ids: &[String]) -> Result<(), String> {
    let wanted: HashSet<&str> = ids
        .iter()
        .map(String::as_str)
        .filter(|id| valid_id(id))
        .collect();
    if wanted.is_empty() {
        return Ok(());
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        if path.file_name().and_then(|name| name.to_str()) == Some(FOLDERS_FILE_NAME) {
            continue;
        }
        let stem = path.file_stem().and_then(|name| name.to_str());
        let matches_stem = stem.is_some_and(|name| wanted.contains(name));
        let matches_body = if matches_stem {
            true
        } else {
            fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str::<SharedInboxItem>(&raw).ok())
                .is_some_and(|item| wanted.contains(item.id.as_str()))
        };
        if matches_body {
            let _ = fs::remove_file(&path);
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn share_inbox_list(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Vec<SharedInboxItem>, String> {
    if window.label() != "main" {
        return Ok(Vec::new());
    }
    let Some(dir) = inbox_dir(&app).await? else {
        return Ok(Vec::new());
    };
    tauri::async_runtime::spawn_blocking(move || list_dir(&dir))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn share_inbox_ack(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    ids: Vec<String>,
) -> Result<(), String> {
    if window.label() != "main" || ids.is_empty() {
        return Ok(());
    }
    let Some(dir) = inbox_dir(&app).await? else {
        return Ok(());
    };
    tauri::async_runtime::spawn_blocking(move || ack_dir(&dir, &ids))
        .await
        .map_err(|error| error.to_string())?
}

fn write_folders(dir: &Path, folders: &[SharedFolderOption]) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    let json = serde_json::to_string(folders).map_err(|error| error.to_string())?;
    let tmp = dir.join(format!("{FOLDERS_FILE_NAME}.tmp"));
    let target = dir.join(FOLDERS_FILE_NAME);
    fs::write(&tmp, json).map_err(|error| error.to_string())?;
    fs::rename(&tmp, &target).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn share_inbox_sync_folders(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    folders: Vec<SharedFolderOption>,
) -> Result<(), String> {
    if window.label() != "main" {
        return Ok(());
    }
    let Some(dir) = inbox_dir(&app).await? else {
        return Ok(());
    };
    tauri::async_runtime::spawn_blocking(move || write_folders(&dir, &folders))
        .await
        .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_items_in_chronological_order_and_acks_by_id() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("002-second.json"),
            r#"{"id":"second","target":"note","title":"文章","text":"摘录内容","url":"https://example.com/2","createdAt":2000}"#,
        )
        .unwrap();
        fs::write(
            temp.path().join("001-first.json"),
            r#"{"id":"first","target":"memo","text":"随手想法","createdAt":1000}"#,
        )
        .unwrap();
        fs::write(temp.path().join("partial.tmp"), "not ready").unwrap();
        fs::write(temp.path().join("corrupt.json"), "{broken").unwrap();

        let items = list_dir(temp.path()).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "first");
        assert_eq!(items[0].target, "memo");
        assert_eq!(items[1].id, "second");
        assert_eq!(items[1].target, "note");
        assert_eq!(items[1].title.as_deref(), Some("文章"));

        ack_dir(temp.path(), &["first".to_string()]).unwrap();
        let remaining = list_dir(temp.path()).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, "second");
    }

    #[test]
    fn rejects_invalid_ids_and_normalizes_unknown_target() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("bad.json"),
            r#"{"id":"../escape","target":"memo","text":"x","createdAt":1}"#,
        )
        .unwrap();
        fs::write(
            temp.path().join("ok.json"),
            r#"{"id":"ok-1","target":"unknown","text":"hello","createdAt":2}"#,
        )
        .unwrap();

        let items = list_dir(temp.path()).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "ok-1");
        assert_eq!(items[0].target, "memo");
    }

    #[test]
    fn syncs_folders_without_appearing_in_inbox_items() {
        let temp = tempfile::tempdir().unwrap();
        write_folders(
            temp.path(),
            &[
                SharedFolderOption {
                    id: "default".into(),
                    name: "笔记库顶层".into(),
                    path: None,
                },
                SharedFolderOption {
                    id: "f1".into(),
                    name: "工作".into(),
                    path: Some("工作".into()),
                },
            ],
        )
        .unwrap();
        assert!(temp.path().join(FOLDERS_FILE_NAME).exists());
        assert!(list_dir(temp.path()).unwrap().is_empty());
    }
}
