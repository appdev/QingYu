//! Rust 原生同步引擎（S3 与轻羽云存储共用），供桌面 App 和 `qingyu-api` 服务端直接调用。

pub mod adapter;
pub mod cloud;
pub mod crypto;
pub mod protocol;
pub mod s3;

use crate::sync_profile::{self, Profile};
use adapter::{KeyCacheStore, PasswordAction, PasswordInfo, SyncOptions, SyncOutcome};
use s3::{ReqwestS3Store, S3Config};
use std::path::PathBuf;

/// 基于本机 `sync_profile` 的密钥缓存（与桌面端和服务端原有密钥缓存文件完全互通）。
pub struct ProfileKeyCache {
    pub config_dir: PathBuf,
    pub owner: Option<String>,
}

impl KeyCacheStore for ProfileKeyCache {
    fn get_key(&self, target: &str) -> Result<Option<String>, String> {
        let digest = crypto::sha256_hex(target.as_bytes());
        sync_profile::cached_key(&self.config_dir, &digest, None, self.owner.clone(), false)
    }

    fn set_key(&self, target: &str, key_b64: &str) -> Result<(), String> {
        let digest = crypto::sha256_hex(target.as_bytes());
        let _ = sync_profile::cached_key(
            &self.config_dir,
            &digest,
            Some(key_b64.to_owned()),
            self.owner.clone(),
            false,
        )?;
        Ok(())
    }
}

pub fn profile_to_s3_config(profile: &Profile) -> Result<S3Config, String> {
    S3Config {
        endpoint: profile.endpoint.clone(),
        region: profile.region.clone(),
        bucket: profile.bucket.clone(),
        prefix: profile.prefix.clone(),
        access_key_id: profile.access_key_id.clone(),
        secret_access_key: profile.secret_access_key.clone(),
        session_token: None,
        force_path_style: profile.force_path_style.unwrap_or(true),
        concurrency: profile.concurrency.unwrap_or(2) as usize,
        timeout_secs: profile.timeout.unwrap_or(45),
        tls_verify: profile.tls_verify.unwrap_or(true),
    }
    .normalize()
}

pub async fn test_profile_connection(profile: &Profile) -> Result<(), String> {
    let cfg = profile_to_s3_config(profile)?;
    let store = ReqwestS3Store::new(cfg)?;
    store.test_connection().await
}

pub async fn manage_profile_password(
    profile: &Profile,
    config_dir: PathBuf,
    action: Option<PasswordAction>,
) -> Result<PasswordInfo, String> {
    let cfg = profile_to_s3_config(profile)?;
    let repository = cfg.prefix.clone();
    let store = ReqwestS3Store::new(cfg)?;
    let cache = ProfileKeyCache {
        config_dir,
        owner: None,
    };
    adapter::manage_sync_password(&store, &cache, &repository, false, action).await
}

pub async fn sync_with_s3_profile<L: adapter::LibraryStore, F: Fn(&str) + Send + Sync>(
    store_lock: L,
    profile: &Profile,
    config_dir: PathBuf,
    require_password_v2: bool,
    progress: F,
) -> Result<SyncOutcome, String> {
    let cfg = profile_to_s3_config(profile)?;
    let store = ReqwestS3Store::new(cfg)?;
    let cache = ProfileKeyCache {
        config_dir,
        owner: None,
    };
    let on_demand = matches!(
        profile.asset_download,
        Some(sync_profile::AssetDownload::OnDemand)
    );
    let options = SyncOptions {
        on_demand,
        can_upload: true,
        is_cloud: false,
        cloud_binding: None,
        require_password_v2,
    };
    adapter::sync_library(store_lock, &store, &cache, options, progress).await
}

pub async fn sync_with_cloud<L: adapter::LibraryStore, F: Fn(&str) + Send + Sync>(
    store_lock: L,
    account: std::sync::Arc<crate::client_account::ClientAccount>,
    config_dir: PathBuf,
    account_id: String,
    on_demand: bool,
    progress: F,
) -> Result<SyncOutcome, String> {
    let session = crate::client_account::ClientAccount::session_path(&config_dir);
    let cloud_store = cloud::CloudV2Store::connect(account, session, account_id.clone()).await?;
    let cache = ProfileKeyCache {
        config_dir,
        owner: Some(account_id),
    };
    let options = SyncOptions {
        on_demand,
        can_upload: cloud_store.can_upload(),
        is_cloud: true,
        cloud_binding: Some(cloud_store.cloud_binding()),
        require_password_v2: true,
    };
    adapter::sync_library(store_lock, &cloud_store, &cache, options, progress).await
}

pub async fn manage_cloud_password(
    account: std::sync::Arc<crate::client_account::ClientAccount>,
    config_dir: PathBuf,
    account_id: String,
    action: Option<PasswordAction>,
) -> Result<PasswordInfo, String> {
    let session = crate::client_account::ClientAccount::session_path(&config_dir);
    let cloud_store = cloud::CloudV2Store::connect(account, session, account_id.clone()).await?;
    let repository = cloud_store.repository().to_owned();
    let cache = ProfileKeyCache {
        config_dir,
        owner: Some(account_id),
    };
    adapter::manage_sync_password(&cloud_store, &cache, &repository, true, action).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn sync_engine_test(profile: Profile) -> Result<(), String> {
    profile.validate()?;
    if profile.cloud() {
        return Err("请先切换至 S3 同步".into());
    }
    test_profile_connection(&profile).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn sync_engine_password(
    app: tauri::AppHandle,
    account: tauri::State<'_, crate::client_account::ClientAccount>,
    profile: Option<Profile>,
    account_id: Option<String>,
    action: Option<PasswordAction>,
) -> Result<PasswordInfo, String> {
    use tauri::Manager;
    let config_dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    match account_id.filter(|id| !id.is_empty()) {
        Some(id) => {
            manage_cloud_password(
                std::sync::Arc::new(account.inner().clone()),
                config_dir,
                id,
                action,
            )
            .await
        }
        None => {
            let profile = profile.ok_or("请先填写 S3 连接配置")?;
            profile.validate()?;
            manage_profile_password(&profile, config_dir, action).await
        }
    }
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn sync_engine_run(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    library: tauri::State<'_, crate::file_library::FileLibrary>,
    account: tauri::State<'_, crate::client_account::ClientAccount>,
    profile: Option<Profile>,
    account_id: Option<String>,
    on_demand: Option<bool>,
) -> Result<SyncOutcome, String> {
    use tauri::{Emitter, Manager};
    let config_dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    let progress_window = window.clone();
    let progress = move |msg: &str| {
        let _ = progress_window.emit("sync-progress", msg);
    };
    let outcome = match account_id.filter(|id| !id.is_empty()) {
        Some(id) => {
            let acc = std::sync::Arc::new(account.inner().clone());
            let out = sync_with_cloud(
                library.0.clone(),
                acc.clone(),
                config_dir.clone(),
                id.clone(),
                on_demand.unwrap_or(false),
                progress,
            )
            .await?;
            let _ = acc
                .refresh_storage_usage(
                    crate::client_account::ClientAccount::session_path(&config_dir),
                    &id,
                    None,
                )
                .await;
            out
        }
        None => {
            let mut profile = profile.ok_or("请先填写 S3 连接配置")?;
            profile.validate()?;
            if let Some(true) = on_demand {
                profile.asset_download = Some(sync_profile::AssetDownload::OnDemand);
            }
            sync_with_s3_profile(library.0.clone(), &profile, config_dir, true, progress).await?
        }
    };
    if let Ok(guard) = library.0.lock() {
        if let Some(store) = guard.as_ref() {
            let root = store.root.to_string_lossy().into_owned();
            crate::file_library::workspace::library_changed(
                window.app_handle(),
                &root,
                Some(window.label()),
            );
        }
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_library::{commands::NoteCommand, DiskLibrary};
    use s3::{BoxFuture, GetResult, ObjectStore};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct MemS3 {
        objects: Mutex<HashMap<String, (Vec<u8>, u64)>>,
        next_etag: Mutex<u64>,
    }

    impl ObjectStore for MemS3 {
        fn identity(&self) -> String {
            "s3|https://mem.invalid|us-east-1|test|vault".into()
        }
        fn get<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, String>> {
            Box::pin(async move {
                Ok(self.objects.lock().unwrap().get(path).map(|(b, _)| b.clone()))
            })
        }
        fn get_if_changed<'a>(
            &'a self,
            path: &'a str,
            etag: Option<&'a str>,
        ) -> BoxFuture<'a, Result<GetResult, String>> {
            Box::pin(async move {
                let guard = self.objects.lock().unwrap();
                match guard.get(path) {
                    None => Ok(GetResult::Absent),
                    Some((b, ver)) => {
                        let tag = format!("\"v{ver}\"");
                        if etag == Some(tag.as_str()) {
                            Ok(GetResult::Unchanged)
                        } else {
                            Ok(GetResult::Found {
                                body: b.clone(),
                                etag: Some(tag),
                            })
                        }
                    }
                }
            })
        }
        fn put<'a>(&'a self, path: &'a str, body: Vec<u8>) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                let mut n = self.next_etag.lock().unwrap();
                *n += 1;
                self.objects.lock().unwrap().insert(path.to_owned(), (body, *n));
                Ok(())
            })
        }
        fn put_if_absent<'a>(
            &'a self,
            path: &'a str,
            body: Vec<u8>,
        ) -> BoxFuture<'a, Result<bool, String>> {
            self.put_if_match(path, body, None)
        }
        fn put_if_match<'a>(
            &'a self,
            path: &'a str,
            body: Vec<u8>,
            etag: Option<&'a str>,
        ) -> BoxFuture<'a, Result<bool, String>> {
            Box::pin(async move {
                let mut guard = self.objects.lock().unwrap();
                match (guard.get(path), etag) {
                    (Some(_), None) => Ok(false),
                    (None, Some(_)) => Ok(false),
                    (Some((_, ver)), Some(expected)) if format!("\"v{ver}\"") != expected => {
                        Ok(false)
                    }
                    _ => {
                        let mut n = self.next_etag.lock().unwrap();
                        *n += 1;
                        guard.insert(path.to_owned(), (body, *n));
                        Ok(true)
                    }
                }
            })
        }
        fn exists<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<bool, String>> {
            Box::pin(async move { Ok(self.objects.lock().unwrap().contains_key(path)) })
        }
        fn delete<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                self.objects.lock().unwrap().remove(path);
                Ok(())
            })
        }
    }

    #[derive(Default)]
    struct MemCache(Mutex<HashMap<String, String>>);
    impl KeyCacheStore for MemCache {
        fn get_key(&self, target: &str) -> Result<Option<String>, String> {
            Ok(self.0.lock().unwrap().get(target).cloned())
        }
        fn set_key(&self, target: &str, key_b64: &str) -> Result<(), String> {
            self.0
                .lock()
                .unwrap()
                .insert(target.to_owned(), key_b64.to_owned());
            Ok(())
        }
    }

    #[tokio::test]
    async fn two_devices_sync_merge_and_preserve_conflicts_with_v2_password() {
        let remote = Arc::new(MemS3::default());
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let cache_a = MemCache::default();
        let cache_b = MemCache::default();

        // Setup v2 password on device A, unlock on device B
        let info = adapter::manage_sync_password(&remote, &cache_a, "vault", false, None)
            .await
            .unwrap();
        assert_eq!(info.state, "new");
        adapter::manage_sync_password(
            &remote,
            &cache_a,
            "vault",
            false,
            Some(PasswordAction {
                state: info.state,
                etag: info.etag,
                password: "secret-vault-password".into(),
            }),
        )
        .await
        .unwrap();

        let info_b = adapter::manage_sync_password(&remote, &cache_b, "vault", false, None)
            .await
            .unwrap();
        assert_eq!(info_b.state, "locked");
        adapter::manage_sync_password(
            &remote,
            &cache_b,
            "vault",
            false,
            Some(PasswordAction {
                state: info_b.state,
                etag: info_b.etag,
                password: "secret-vault-password".into(),
            }),
        )
        .await
        .unwrap();

        let mut store_a = DiskLibrary::open(dir_a.path().to_path_buf(), None).unwrap();
        let note_id = store_a
            .apply_note_command(NoteCommand::CreateNote {
                id: None,
                folder_id: "default".into(),
                title: "共享笔记".into(),
                source: "# 共享笔记\n\n第一段\n\n第二段\n\n第三段\n".into(),
                created_at: Some(1000.0),
                activate: true,
            })
            .unwrap()
            .note_id
            .unwrap();
        let lock_a = Arc::new(Mutex::new(Some(store_a)));
        let lock_b = Arc::new(Mutex::new(Some(
            DiskLibrary::open(dir_b.path().to_path_buf(), None).unwrap(),
        )));

        let opts = || SyncOptions {
            on_demand: false,
            can_upload: true,
            is_cloud: false,
            cloud_binding: None,
            require_password_v2: true,
        };

        // Initial push from A -> pull to B
        let out_a = adapter::sync_library(lock_a.clone(), &remote, &cache_a, opts(), |_| {})
            .await
            .unwrap();
        assert_eq!(out_a.notes, 1);
        let out_b = adapter::sync_library(lock_b.clone(), &remote, &cache_b, opts(), |_| {})
            .await
            .unwrap();
        assert_eq!(out_b.notes, 1);

        // Non-overlapping concurrent edits on A and B -> auto 3-way merge!
        {
            let mut ga = lock_a.lock().unwrap();
            let disk = ga.as_mut().unwrap();
            let mut next = disk.data.clone();
            next.notes.iter_mut().find(|n| n.id == note_id).unwrap().source =
                "# 共享笔记\n\nA修改第一段\n\n第二段\n\n第三段\n".into();
            disk.commit_bytes(next, "edit", &HashMap::new(), None).unwrap();
        }
        {
            let mut gb = lock_b.lock().unwrap();
            let disk = gb.as_mut().unwrap();
            let mut next = disk.data.clone();
            next.notes.iter_mut().find(|n| n.id == note_id).unwrap().source =
                "# 共享笔记\n\n第一段\n\n第二段\n\nB修改第三段\n".into();
            disk.commit_bytes(next, "edit", &HashMap::new(), None).unwrap();
        }
        adapter::sync_library(lock_a.clone(), &remote, &cache_a, opts(), |_| {})
            .await
            .unwrap();
        let merge_b = adapter::sync_library(lock_b.clone(), &remote, &cache_b, opts(), |_| {})
            .await
            .unwrap();
        assert_eq!(merge_b.conflicts, 0);
        let merged_source = lock_b
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .data
            .notes
            .iter()
            .find(|n| n.id == note_id)
            .unwrap()
            .source
            .clone();
        assert!(merged_source.contains("A修改第一段"));
        assert!(merged_source.contains("B修改第三段"));
    }

    fn list_attachments(dir: &std::path::Path) -> Vec<(String, Vec<u8>)> {
        let base = dir.join(".attachments");
        let mut out: Vec<_> = std::fs::read_dir(&base)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                (e.file_name().into_string().unwrap(), std::fs::read(e.path()).unwrap())
            })
            .collect();
        out.sort();
        out
    }

    #[tokio::test]
    async fn pulled_and_conflicting_attachments_are_committed_from_stage_files() {
        let remote = Arc::new(MemS3::default());
        let (cache_a, cache_b) = (MemCache::default(), MemCache::default());
        let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let file_a = dir_a.path().join(".attachments/a.pdf");
        std::fs::create_dir_all(file_a.parent().unwrap()).unwrap();
        std::fs::write(&file_a, [1u8, 2, 3]).unwrap();
        let open = |dir: &tempfile::TempDir| {
            Arc::new(Mutex::new(Some(DiskLibrary::open(dir.path().to_path_buf(), None).unwrap())))
        };
        let (lock_a, lock_b) = (open(&dir_a), open(&dir_b));
        let opts = || SyncOptions {
            on_demand: false,
            can_upload: true,
            is_cloud: false,
            cloud_binding: None,
            require_password_v2: false,
        };
        adapter::sync_library(lock_a.clone(), &remote, &cache_a, opts(), |_| {}).await.unwrap();
        adapter::sync_library(lock_b.clone(), &remote, &cache_b, opts(), |_| {}).await.unwrap();
        assert_eq!(list_attachments(dir_b.path()), vec![("a.pdf".into(), vec![1, 2, 3])]);

        // 两边改同一个附件：后同步的一方保留自己的版本，远端版本落成冲突副本。
        std::fs::write(&file_a, [4u8, 5, 6, 7]).unwrap();
        adapter::sync_library(lock_a.clone(), &remote, &cache_a, opts(), |_| {}).await.unwrap();
        std::fs::write(dir_b.path().join(".attachments/a.pdf"), [8u8, 9]).unwrap();
        let outcome = adapter::sync_library(lock_b.clone(), &remote, &cache_b, opts(), |_| {})
            .await
            .unwrap();
        assert_eq!(outcome.conflicts, 1);
        let on_b = list_attachments(dir_b.path());
        assert_eq!(on_b.len(), 2);
        assert!(on_b.contains(&("a.pdf".into(), vec![8, 9])));
        assert!(on_b.iter().any(|(name, bytes)| name.contains("冲突") && bytes == &[4, 5, 6, 7]));

        adapter::sync_library(lock_a.clone(), &remote, &cache_a, opts(), |_| {}).await.unwrap();
        assert_eq!(list_attachments(dir_a.path()), on_b);
        // 提交后暂存文件都已清理。
        for dir in [dir_a.path(), dir_b.path()] {
            let leftover = std::fs::read_dir(dir.join(".qingyu"))
                .unwrap()
                .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("asset-stage-"))
                .count();
            assert_eq!(leftover, 0);
        }
    }

    fn checkpoint_state(lock: &Arc<Mutex<Option<DiskLibrary>>>) -> serde_json::Value {
        lock.lock().unwrap().as_ref().unwrap().data.sync.as_ref().unwrap()["state"].clone()
    }

    #[tokio::test]
    async fn unchanged_attachments_reuse_cached_hashes_and_stale_entries_are_recomputed() {
        let remote = Arc::new(MemS3::default());
        let cache = MemCache::default();
        let dir = tempfile::tempdir().unwrap();
        let attachment = dir.path().join(".attachments/a.pdf");
        std::fs::create_dir_all(attachment.parent().unwrap()).unwrap();
        std::fs::write(&attachment, [1u8, 2, 3]).unwrap();
        let lock = Arc::new(Mutex::new(Some(
            DiskLibrary::open(dir.path().to_path_buf(), None).unwrap(),
        )));
        let opts = || SyncOptions {
            on_demand: false,
            can_upload: true,
            is_cloud: false,
            cloud_binding: None,
            require_password_v2: false,
        };
        let key = adapter::asset_path(".attachments/a.pdf");
        let real = crypto::sha256_hex(&[1, 2, 3]);

        let first = adapter::sync_library(lock.clone(), &remote, &cache, opts(), |_| {})
            .await
            .unwrap();
        assert_eq!(first.assets, 1);
        assert_eq!(checkpoint_state(&lock)["hashCache"][&key]["hash"], real.as_str());

        // 文件读不了也能同步，说明没变的附件没有再读盘。
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&attachment, std::fs::Permissions::from_mode(0o000)).unwrap();
            let readable = std::fs::read(&attachment).is_ok();
            let result = adapter::sync_library(lock.clone(), &remote, &cache, opts(), |_| {}).await;
            std::fs::set_permissions(&attachment, std::fs::Permissions::from_mode(0o644)).unwrap();
            if !readable {
                result.unwrap();
            }
        }

        // 记录里的哈希和实际内容不符（比如旧版本留下的坏记录）时，重算后正常完成，不上传错误对象。
        {
            let mut guard = lock.lock().unwrap();
            let sync = guard.as_mut().unwrap().data.sync.as_mut().unwrap();
            sync["state"]["hashCache"][&key]["hash"] = "0".repeat(64).into();
        }
        let outcome = adapter::sync_library(lock.clone(), &remote, &cache, opts(), |_| {})
            .await
            .unwrap();
        assert_eq!(outcome.assets, 1);
        let state = checkpoint_state(&lock);
        assert_eq!(state["hashCache"][&key]["hash"], real.as_str());
        assert_eq!(state["baseline"]["files"][&key]["hash"], real.as_str());
        assert!(!remote
            .objects
            .lock()
            .unwrap()
            .contains_key(&format!("objects/{}", "0".repeat(64))));
    }

    /// 模拟用户在同步途中继续打字：第一次落盘前先改一遍磁盘上的笔记。
    struct TypingDuringSync {
        inner: Arc<Mutex<Option<DiskLibrary>>>,
        typing: Mutex<Vec<(String, String)>>,
    }

    impl adapter::LibraryStore for TypingDuringSync {
        fn snapshot_for_sync(
            &self,
        ) -> Result<
            (
                crate::file_library::Library,
                std::path::PathBuf,
                u64,
                Vec<crate::file_library::assets::AssetStat>,
                crate::file_library::assets::placeholders::Placeholders,
            ),
            String,
        > {
            self.inner.snapshot_for_sync()
        }
        fn commit_sync(
            &self,
            root: &std::path::Path,
            expected_revision: u64,
            merged: crate::file_library::Library,
            asset_sync: &crate::file_library::assets::AssetSync,
        ) -> Result<(), String> {
            let edits = std::mem::take(&mut *self.typing.lock().unwrap());
            if !edits.is_empty() {
                edit_notes(&self.inner, &edits);
            }
            self.inner.commit_sync(root, expected_revision, merged, asset_sync)
        }
        fn record_sync_state(
            &self,
            root: &std::path::Path,
            expected: Option<&serde_json::Value>,
            next: serde_json::Value,
        ) -> Result<(), String> {
            self.inner.record_sync_state(root, expected, next)
        }
        fn materialize_placeholder(
            &self,
            rel_path: &str,
            expected_hash: &str,
            bytes: &[u8],
        ) -> Result<(), String> {
            self.inner.materialize_placeholder(rel_path, expected_hash, bytes)
        }
    }

    fn typing(lock: &Arc<Mutex<Option<DiskLibrary>>>, edits: &[(&str, &str)]) -> TypingDuringSync {
        TypingDuringSync {
            inner: lock.clone(),
            typing: Mutex::new(edits.iter().map(|(id, s)| (id.to_string(), s.to_string())).collect()),
        }
    }

    fn edit_notes(lock: &Arc<Mutex<Option<DiskLibrary>>>, edits: &[(String, String)]) {
        let mut guard = lock.lock().unwrap();
        let disk = guard.as_mut().unwrap();
        let mut next = disk.data.clone();
        for (id, source) in edits {
            next.notes.iter_mut().find(|n| n.id == *id).unwrap().source = source.clone();
        }
        disk.commit_bytes(next, "edit", &HashMap::new(), None).unwrap();
    }

    fn source_of(lock: &Arc<Mutex<Option<DiskLibrary>>>, id: &str) -> String {
        let guard = lock.lock().unwrap();
        guard.as_ref().unwrap().data.notes.iter().find(|n| n.id == id).unwrap().source.clone()
    }

    fn conflict_copies(lock: &Arc<Mutex<Option<DiskLibrary>>>) -> usize {
        let guard = lock.lock().unwrap();
        guard.as_ref().unwrap().data.notes.iter().filter(|n| n.conflict_of.is_some()).count()
    }

    fn create_note(lock: &Arc<Mutex<Option<DiskLibrary>>>, title: &str, source: &str, at: f64) -> String {
        let mut guard = lock.lock().unwrap();
        guard
            .as_mut()
            .unwrap()
            .apply_note_command(NoteCommand::CreateNote {
                id: None,
                folder_id: "default".into(),
                title: title.into(),
                source: source.into(),
                created_at: Some(at),
                activate: true,
            })
            .unwrap()
            .note_id
            .unwrap()
    }

    fn plain_opts() -> SyncOptions {
        SyncOptions {
            on_demand: false,
            can_upload: true,
            is_cloud: false,
            cloud_binding: None,
            require_password_v2: false,
        }
    }

    #[tokio::test]
    async fn typing_during_sync_keeps_new_text_without_conflict_copies() {
        let remote = Arc::new(MemS3::default());
        let cache = MemCache::default();
        let dir = tempfile::tempdir().unwrap();
        let lock = Arc::new(Mutex::new(Some(DiskLibrary::open(dir.path().to_path_buf(), None).unwrap())));
        let id = create_note(&lock, "本周完成", "# 本周完成\n\n登录修复", 1000.0);
        adapter::sync_library(lock.clone(), &remote, &cache, plain_opts(), |_| {}).await.unwrap();

        // 每次同步时都在同一行接着打字，以前会把自己刚发上去的版本存成冲突副本。
        let mut text = String::from("# 本周完成\n\n登录修复");
        for round in 0..4 {
            text.push_str("，分享流程");
            edit_notes(&lock, &[(id.clone(), text.clone())]);
            let typed = format!("{text}，第{round}轮还在写");
            let outcome = adapter::sync_library(
                typing(&lock, &[(&id, &typed)]),
                &remote,
                &cache,
                plain_opts(),
                |_| {},
            )
            .await
            .unwrap();
            assert_eq!(outcome.conflicts, 0);
            assert_eq!(source_of(&lock, &id), typed);
            text = typed;
        }
        let outcome = adapter::sync_library(lock.clone(), &remote, &cache, plain_opts(), |_| {})
            .await
            .unwrap();
        assert_eq!(outcome.conflicts, 0);
        assert_eq!(conflict_copies(&lock), 0);
        assert_eq!(source_of(&lock, &id), text);

        // 另一台设备拿到的是最后打完的那一版。
        let dir_b = tempfile::tempdir().unwrap();
        let lock_b = Arc::new(Mutex::new(Some(DiskLibrary::open(dir_b.path().to_path_buf(), None).unwrap())));
        adapter::sync_library(lock_b.clone(), &remote, &MemCache::default(), plain_opts(), |_| {})
            .await
            .unwrap();
        assert_eq!(source_of(&lock_b, &id), text);
    }

    #[tokio::test]
    async fn unrebaseable_commit_still_remembers_published_versions() {
        let remote = Arc::new(MemS3::default());
        let (cache_a, cache_b) = (MemCache::default(), MemCache::default());
        let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let open = |dir: &tempfile::TempDir| {
            Arc::new(Mutex::new(Some(DiskLibrary::open(dir.path().to_path_buf(), None).unwrap())))
        };
        let (lock_a, lock_b) = (open(&dir_a), open(&dir_b));
        let shared = create_note(&lock_a, "共享", "# 共享\n\n第一段\n\n第二段\n\n第三段\n", 1000.0);
        let mine = create_note(&lock_a, "周报", "# 周报\n\n进展", 2000.0);
        adapter::sync_library(lock_a.clone(), &remote, &cache_a, plain_opts(), |_| {}).await.unwrap();
        adapter::sync_library(lock_b.clone(), &remote, &cache_b, plain_opts(), |_| {}).await.unwrap();

        // B 改了共享笔记的第三段。
        edit_notes(&lock_b, &[(shared.clone(), "# 共享\n\n第一段\n\n第二段\n\nB改第三段\n".into())]);
        adapter::sync_library(lock_b.clone(), &remote, &cache_b, plain_opts(), |_| {}).await.unwrap();

        // A 改了周报并开始同步；同步途中 A 又改了共享笔记第一段和周报同一行。
        // 共享笔记两边都动了，这次只能放弃落盘，但周报已经发上去的版本要记住。
        edit_notes(&lock_a, &[(mine.clone(), "# 周报\n\n进展A".into())]);
        let error = adapter::sync_library(
            typing(
                &lock_a,
                &[
                    (&shared, "# 共享\n\nA改第一段\n\n第二段\n\n第三段\n"),
                    (&mine, "# 周报\n\n进展AB"),
                ],
            ),
            &remote,
            &cache_a,
            plain_opts(),
            |_| {},
        )
        .await
        .unwrap_err();
        assert_eq!(error, adapter::SNAPSHOT_CHANGED);

        let outcome = adapter::sync_library(lock_a.clone(), &remote, &cache_a, plain_opts(), |_| {})
            .await
            .unwrap();
        assert_eq!(outcome.conflicts, 0);
        assert_eq!(conflict_copies(&lock_a), 0);
        assert_eq!(source_of(&lock_a, &mine), "# 周报\n\n进展AB");
        let merged = source_of(&lock_a, &shared);
        assert!(merged.contains("A改第一段") && merged.contains("B改第三段"));
    }
}
