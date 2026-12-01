use super::*;

#[test]
fn permanently_deletes_only_selected_trashed_notes_and_their_history() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("Trash")).unwrap();
    fs::write(root.join("purge.md"), "before editing").unwrap();
    fs::write(root.join("keep.md"), "live note").unwrap();
    fs::write(root.join("Trash/keep.md"), "different trashed note").unwrap();
    let mut store = DiskLibrary::open(root.into(), None).unwrap();
    let id = store
        .data
        .notes
        .iter()
        .find(|note| note.path == "purge.md")
        .unwrap()
        .id
        .clone();
    let live_id = store
        .data
        .notes
        .iter()
        .find(|note| note.path == "keep.md")
        .unwrap()
        .id
        .clone();
    let mut next = store.data.clone();
    next.notes
        .iter_mut()
        .find(|note| note.id == id)
        .unwrap()
        .source = "after editing".into();
    store.commit(next, "edit").unwrap();
    assert_eq!(history::purge_operations(root, &id).unwrap().len(), 1);
    let mut next = store.data.clone();
    next.notes
        .iter_mut()
        .find(|note| note.id == id)
        .unwrap()
        .trashed = true;
    store.commit(next, "edit").unwrap();
    assert!(store.purge_notes(&[id.clone(), live_id]).is_err());
    assert!(root.join("Trash/purge.md").exists());
    store.purge_notes(&[id.clone()]).unwrap();
    assert!(history::purge_operations(root, &id).unwrap().is_empty());
    assert!(!root.join("Trash/purge.md").exists());
    assert!(!root.join(JOURNAL).exists());
    let reopened = DiskLibrary::open(root.into(), None).unwrap();
    assert!(reopened.data.notes.iter().all(|note| note.id != id));
    assert_eq!(reopened.data.notes.len(), 2);
}

#[test]
fn interrupted_permanent_delete_restores_the_uncommitted_trash_file() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("Trash/.folders/Archive")).unwrap();
    let from = "Trash/.folders/Archive/note.md";
    let bytes = b"keep until deletion commits".to_vec();
    fs::write(root.join(from), &bytes).unwrap();
    let store = DiskLibrary::open(root.into(), None).unwrap();
    let note_id = store.data.notes[0].id.clone();
    let stage = format!(".qingyu/staged-{}", id());
    let operation = Operation::Purge {
        from: from.into(),
        staged: stage.clone(),
        bytes,
    };
    let txn = Transaction {
        generation: store.revision + 1,
        operations: vec![operation],
        asset_sync: false,
    };
    fs::write(root.join(JOURNAL), serde_json::to_vec(&txn).unwrap()).unwrap();
    txn.operations[0].apply(root).unwrap();
    drop(store);
    let reopened = DiskLibrary::open(root.into(), None).unwrap();
    assert!(reopened
        .data
        .notes
        .iter()
        .any(|note| note.id == note_id && note.trashed));
    assert!(root.join(from).is_file());
    assert!(!root.join(stage).exists());
    assert!(!root.join(JOURNAL).exists());
}

#[test]
fn blocked_directory_access_times_out_without_writing_files() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("keep.md"), "original").unwrap();
    let (release, wait) = std::sync::mpsc::channel();
    let (finished, done) = std::sync::mpsc::channel();
    let result = check_directory_access(
        root.path().into(),
        Some(std::time::Duration::from_millis(20)),
        move |_| {
            wait.recv().unwrap();
            finished.send(()).unwrap();
            Ok(())
        },
    );
    assert!(result.unwrap_err().contains("读取笔记目录超时"));
    assert!(!root.path().join(META).exists());
    release.send(()).unwrap();
    done.recv_timeout(std::time::Duration::from_secs(1))
        .unwrap();
    assert_eq!(
        fs::read_to_string(root.path().join("keep.md")).unwrap(),
        "original"
    );
    assert!(!root.path().join(META).exists());
}

#[test]
fn untimed_directory_access_waits_for_permission_result() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_path_buf();
    let (started, waiting) = std::sync::mpsc::channel();
    let (decide, decision) = std::sync::mpsc::channel();
    let probe = std::thread::spawn(move || {
        check_directory_access(path, None, move |_| {
            started.send(()).unwrap();
            decision.recv().unwrap()
        })
    });
    waiting.recv().unwrap();
    assert!(!probe.is_finished());
    decide.send(Ok(())).unwrap();
    assert!(probe.join().unwrap().is_ok());
    let error = check_directory_access(root.path().into(), None, |_| {
        Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"))
    })
    .unwrap_err();
    assert!(error.contains("denied"));
    assert!(!root.path().join(META).exists());
}

#[test]
fn directory_access_checks_parents_without_creating_a_missing_library() {
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("new/notes");
    check_directory_access(
        missing.clone(),
        Some(std::time::Duration::from_secs(1)),
        read_library_directory,
    )
    .unwrap();
    assert!(!missing.exists());
    let file = root.path().join("note.md");
    fs::write(&file, "keep").unwrap();
    assert!(check_directory_access(
        file,
        Some(std::time::Duration::from_secs(1)),
        read_library_directory
    )
    .unwrap_err()
    .contains("无法读取笔记目录"));
}

#[test]
fn default_library_directory_uses_qingyu_folder() {
    let documents = tempfile::tempdir().unwrap();
    let current = documents.path().join("QingYu");
    assert_eq!(default_library_directory(documents.path().into()), current);
}

#[test]
fn write_lock_excludes_other_handles_and_releases_on_close() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("write.lock");
    let first = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    let second = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    try_lock_file(&first).unwrap();
    assert!(matches!(
        try_lock_file(&second),
        Err(fs::TryLockError::WouldBlock)
    ));
    drop(first);
    try_lock_file(&second).unwrap();
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn write_lock_releases_while_child_is_still_in_pre_exec() {
    use std::io::Read;
    use std::net::Shutdown;
    use std::os::unix::{net::UnixStream, process::CommandExt};
    use std::process::Command;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("write.lock");
    let lock = fs::File::create(&path).unwrap();
    let lock = try_lock(lock).unwrap();

    let (mut parent, mut child) = UnixStream::pair().unwrap();
    let timeout = Some(Duration::from_secs(5));
    parent.set_read_timeout(timeout).unwrap();
    child.set_read_timeout(timeout).unwrap();
    let worker = std::thread::spawn(move || {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "exit 0"]);
        // Only shutdown and read on an existing socket between fork and exec.
        unsafe {
            cmd.pre_exec(move || {
                child.shutdown(Shutdown::Write)?;
                child.read(&mut [0])?;
                Ok(())
            });
        }
        cmd.status().unwrap()
    });

    assert_eq!(parent.read(&mut [0]).unwrap(), 0);
    drop(lock);
    let next = fs::File::options().write(true).open(path).unwrap();
    let result = try_lock(next);
    parent.shutdown(Shutdown::Write).unwrap();
    assert!(worker.join().unwrap().success());
    let _next = result.unwrap();
}

fn open(root: &Path) -> DiskLibrary {
    DiskLibrary::open(root.into(), None).unwrap()
}
fn draft(title: Option<&str>, body: &str) -> Note {
    Note {
        id: id(),
        folder_id: "default".into(),
        source: body.into(),
        created_at: now(),
        updated_at: now(),
        title: title.map(str::to_owned),
        pinned: false,
        trashed: false,
        conflict_of: None,
        path: String::new(),
        read_only: false,
        filename: None,
        share: None,
        follow_title: None,
    }
}
fn create(store: &mut DiskLibrary, title: Option<&str>, body: &str) -> Note {
    let note = draft(title, body);
    let mut next = store.data.clone();
    next.active_id = note.id.clone();
    next.notes.push(note);
    store.commit(next, "create").unwrap();
    store.data.notes.last().unwrap().clone()
}

#[test]
fn a_title_edit_renames_the_file_and_saves_link_updates_together() {
    let directory = tempfile::tempdir().unwrap();
    let mut store = open(directory.path());
    let note = create(&mut store, Some("旧标题"), "# 旧标题\n");
    let link = create(&mut store, Some("引用"), "[[旧标题]]\n");
    let occupied = create(&mut store, Some("新标题"), "同名原文");
    let mut next = store.data.clone();
    let renamed = next.notes.iter_mut().find(|n| n.id == note.id).unwrap();
    renamed.title = Some("新标题 2".into());
    renamed.follow_title = Some("新标题".into());
    renamed.source = "# 新标题\n".into();
    next.notes
        .iter_mut()
        .find(|n| n.id == link.id)
        .unwrap()
        .source = "[[新标题 2]]\n".into();
    store.commit(next, "title-edit").unwrap();
    assert!(!directory.path().join(&note.path).exists());
    let store = open(directory.path());
    let renamed = store.data.notes.iter().find(|n| n.id == note.id).unwrap();
    assert_eq!(renamed.path, "新标题 2.md");
    assert_eq!(renamed.source, "# 新标题\n");
    assert_eq!(renamed.follow_title.as_deref(), Some("新标题"));
    assert_eq!(
        fs::read_to_string(directory.path().join(link.path)).unwrap(),
        "[[新标题 2]]\n"
    );
    assert_eq!(
        fs::read_to_string(directory.path().join(occupied.path)).unwrap(),
        "同名原文"
    );
}

#[test]
fn saving_a_note_body_preserves_other_notes_and_the_active_selection() {
    let directory = tempfile::tempdir().unwrap();
    let mut store = open(directory.path());
    let first = create(&mut store, Some("第一篇"), "一\r\n");
    let second = create(&mut store, Some("第二篇"), "二\n");
    let root = store.snapshot().root;

    store
        .save_note_body(
            &root,
            &second.id,
            &second.source,
            "第二篇其他窗口\n".into(),
            "edit",
        )
        .unwrap();
    store
        .save_note_body(
            &root,
            &first.id,
            &first.source,
            "第一篇窗口\n".into(),
            "edit",
        )
        .unwrap();
    let latest = store.snapshot();
    assert_eq!(latest.library.active_id, second.id);
    assert_eq!(latest.library.notes[0].source, "第一篇窗口\n");
    assert_eq!(latest.library.notes[1].source, "第二篇其他窗口\n");
    assert_eq!(
        fs::read_to_string(directory.path().join(&first.path)).unwrap(),
        "第一篇窗口\n"
    );
    assert_eq!(
        fs::read_to_string(directory.path().join(&second.path)).unwrap(),
        "第二篇其他窗口\n"
    );

    store
        .save_note_body(
            &root,
            &first.id,
            &first.source,
            "第一篇窗口\n".into(),
            "edit",
        )
        .unwrap();
    assert_eq!(store.revision, latest.revision);
    let conflict = store.save_note_body(
        &root,
        &first.id,
        &first.source,
        "同一篇旧草稿".into(),
        "edit",
    );
    assert!(matches!(conflict, Err(NoteSaveError::Conflict(_))));
    let wrong_root = store.save_note_body(
        "/another-library",
        &first.id,
        "第一篇窗口\n",
        "旧笔记库内容".into(),
        "edit",
    );
    assert!(matches!(wrong_root, Err(NoteSaveError::Failure(_))));
    assert_eq!(store.data, latest.library);
}

#[test]
fn saving_a_note_body_checks_disk_bytes_even_on_retry() {
    let directory = tempfile::tempdir().unwrap();
    let mut store = open(directory.path());
    let note = create(&mut store, Some("笔记"), "初稿");
    let path = directory.path().join(note.path);
    let root = store.snapshot().root;
    let revision = store.revision;
    fs::write(&path, "外部文件改写").unwrap();

    for source in ["当前窗口草稿", note.source.as_str()] {
        let saved = store.save_note_body(&root, &note.id, &note.source, source.into(), "edit");
        assert!(matches!(saved, Err(NoteSaveError::Conflict(_))));
    }
    assert_eq!(fs::read_to_string(path).unwrap(), "外部文件改写");
    assert_eq!(store.revision, revision);
    assert_eq!(store.data.notes[0].source, note.source);
}

#[test]
fn matches_executed_swift_namehelper_for_unicode_slashes_and_numeric_suffixes() {
    #[derive(Deserialize)]
    struct Case {
        input: String,
        file: String,
    }
    let cases: Vec<Case> = serde_json::from_str(include_str!("namehelper-reference.json")).unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut store = open(root.path());
    for case in cases {
        assert_eq!(
            create(&mut store, Some(&case.input), "body").path,
            case.file,
            "Swift NameHelper input: {}",
            case.input
        );
    }
}
#[test]
fn creates_uuid_file_and_names_from_filename_not_markdown() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open(temp.path());
    let note = create(&mut store, None, "# 正文标题\r\n\r\n保留正文\r\n");
    assert!(Uuid::parse_str(Path::new(&note.path).file_stem().unwrap().to_str().unwrap()).is_ok());
    assert_eq!(note.title.as_deref(), Some("无标题"));
    assert!(note.path.ends_with(".md"));
    assert_eq!(
        fs::read(temp.path().join(&note.path)).unwrap(),
        note.source.as_bytes()
    );
    let index = fs::read_to_string(temp.path().join(INDEX)).unwrap();
    assert!(!index.contains("正文标题"));
    assert_eq!(open(temp.path()).data.notes[0].source, note.source);
}
#[test]
fn namehelper_conflicts_and_character_mapping_work() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open(temp.path());
    assert_eq!(
        create(&mut store, Some("  A:B/C  "), "one").path,
        "A-B:C.md"
    );
    for (title, file) in [
        ("同名", "同名.md"),
        ("同名", "同名 1.md"),
        ("同名 1", "同名 2.md"),
        ("同名 9", "同名 9.md"),
        ("同名 9", "同名 3.md"),
    ] {
        assert_eq!(create(&mut store, Some(title), "body").path, file);
    }
    assert_eq!(
        fs::read_to_string(temp.path().join("同名.md")).unwrap(),
        "body"
    );
}
#[test]
fn rename_rejects_collision_preserves_extension_bytes_and_date_allows_case_only() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("Note.markdown"), b"# title\r\n").unwrap();
    fs::write(temp.path().join("other.markdown"), b"other").unwrap();
    let mut store = open(temp.path());
    let position = store
        .data
        .notes
        .iter()
        .position(|n| n.path == "Note.markdown")
        .unwrap();
    let old = store.data.notes[position].clone();
    let mut next = store.data.clone();
    next.notes[position].title = Some("other".into());
    assert!(store.commit(next, "edit").is_err());
    assert_eq!(
        fs::read(temp.path().join(&old.path)).unwrap(),
        b"# title\r\n"
    );
    let mut next = store.data.clone();
    next.notes[position].title = Some("note".into());
    store.commit(next, "edit").unwrap();
    assert_eq!(store.data.notes[position].path, "note.markdown");
    assert_eq!(store.data.notes[position].updated_at, old.updated_at);
    let mut next = store.data.clone();
    next.notes[position].title = Some(" :/ ".into());
    store.commit(next, "edit").unwrap();
    assert_eq!(store.data.notes[position].path, "-:.markdown");
    assert_eq!(
        fs::read(temp.path().join("-:.markdown")).unwrap(),
        b"# title\r\n"
    );
}
#[test]
fn imports_files_and_directories_flattened_deduplicated_with_copy_conflicts_and_original_bytes() {
    let root = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    for dir in ["sub/deep", "i", "files", ".Trash", ".hidden"] {
        fs::create_dir_all(source.path().join(dir)).unwrap();
    }
    for file in [
        "one.MD",
        "sub/deep/two.markdown",
        "sub/three.txt",
        "i/skip.md",
        "files/skip.md",
        ".Trash/skip.md",
        ".hidden/skip.md",
        "skip.png",
    ] {
        fs::write(source.path().join(file), b"# imported\r\n\r\n").unwrap();
    }
    assert_eq!(
        collect_imports(&[source.path().into(), source.path().join("one.MD")])
            .unwrap()
            .len(),
        3
    );
    let mut store = open(root.path());
    assert_eq!(store.import(&[source.path().into()]).unwrap(), 3);
    assert_eq!(store.data.notes.len(), 3);
    assert!(store.data.notes.iter().all(|n| !n.path.contains('/')));
    store.import(&[source.path().join("one.MD")]).unwrap();
    assert!(root.path().join("one Copy.MD").exists());
    store.import(&[source.path().join("one.MD")]).unwrap();
    assert!(root.path().join("one Copy 2.MD").exists());
    assert_eq!(
        fs::read(root.path().join("one.MD")).unwrap(),
        fs::read(source.path().join("one.MD")).unwrap()
    );
    let count = store.data.notes.len();
    assert_eq!(store.import(&[root.path().join("one.MD")]).unwrap(), 0);
    assert_eq!(store.data.notes.len(), count);
}
#[test]
fn saves_fail_closed_for_external_changes_deletion_or_damaged_text() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open(temp.path());
    let note = create(&mut store, Some("笔记"), "old");
    fs::write(temp.path().join(&note.path), b"external").unwrap();
    let mut next = store.data.clone();
    next.notes[0].source = "local".into();
    assert!(store.commit(next, "edit").is_err());
    assert_eq!(fs::read(temp.path().join(&note.path)).unwrap(), b"external");
    if temp.path().join(JOURNAL).exists() {
        fs::remove_file(temp.path().join(JOURNAL)).unwrap();
    }
    fs::remove_file(temp.path().join(&note.path)).unwrap();
    let mut next = store.data.clone();
    next.notes[0].source = "resurrect".into();
    assert!(store.commit(next, "edit").is_err());
    assert!(!temp.path().join(&note.path).exists());
    let damaged = tempfile::tempdir().unwrap();
    let mut bytes = "# 中文正文\n".as_bytes().to_vec();
    bytes.push(0xff);
    fs::write(damaged.path().join("bad.md"), &bytes).unwrap();
    let mut store = open(damaged.path());
    assert!(store.data.notes[0].read_only);
    let mut next = store.data.clone();
    next.notes[0].source = "bad write".into();
    assert!(store.commit(next, "edit").is_err());
    assert_eq!(fs::read(damaged.path().join("bad.md")).unwrap(), bytes);
}
#[test]
fn move_and_trash_keep_real_files_and_restore_uses_conflict_rule() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open(temp.path());
    let note = create(&mut store, Some("保留"), "exact");
    let mut next = store.data.clone();
    next.folders.push(Folder {
        id: "travel".into(),
        name: "旅行".into(),
        path: String::new(),
    });
    store.commit(next, "edit").unwrap();
    let mut next = store.data.clone();
    next.notes[0].folder_id = "travel".into();
    store.commit(next, "edit").unwrap();
    assert!(temp.path().join("旅行/保留.md").exists());
    let mut next = store.data.clone();
    next.notes[0].trashed = true;
    store.commit(next, "edit").unwrap();
    assert!(temp.path().join("Trash/保留.md").exists());
    fs::write(temp.path().join("旅行/保留.md"), b"another").unwrap();
    let mut next = store.data.clone();
    next.notes[0].trashed = false;
    store.commit(next, "edit").unwrap();
    assert!(temp.path().join("旅行/保留 1.md").exists());
    assert_eq!(store.data.notes[0].id, note.id);
}
#[test]
fn migration_preserves_sources_and_does_not_overwrite_existing_files() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("迁移.md"), b"existing").unwrap();
    let seed = Library {
        version: 1,
        folders: vec![Folder {
            id: "default".into(),
            name: "备忘录".into(),
            path: String::new(),
        }],
        notes: vec![draft(Some("迁移"), "# exact\r\n")],
        active_id: String::new(),
        sync: None,
    };
    let store = DiskLibrary::open(temp.path().into(), Some(seed)).unwrap();
    assert_eq!(fs::read(temp.path().join("迁移.md")).unwrap(), b"existing");
    assert_eq!(
        fs::read(temp.path().join("迁移 1.md")).unwrap(),
        b"# exact\r\n"
    );
    assert_eq!(store.data.notes.len(), 2);
    assert!(temp
        .path()
        .join(".qingyu/localStorage-backup.json")
        .exists());
    assert_eq!(
        DiskLibrary::open(temp.path().into(), Some(store.data.clone()))
            .unwrap()
            .data
            .notes
            .len(),
        2
    );
}
#[test]
fn interrupted_creation_rolls_back_only_its_own_file() {
    let temp = tempfile::tempdir().unwrap();
    let store = open(temp.path());
    let stage_name = format!(".qingyu/staged-{}", id());
    let staged = stage_name.as_str();
    fs::write(temp.path().join(staged), b"pending").unwrap();
    let operation = Operation::Create {
        path: "pending.md".into(),
        bytes: b"pending".to_vec(),
        staged: staged.into(),
        modified: now(),
        identity: file_identity(&temp.path().join(staged)),
    };
    operation.apply(temp.path()).unwrap();
    // Android publishes by rename, so recovery cannot rely on a remaining hard link.
    if temp.path().join(staged).exists() {
        fs::remove_file(temp.path().join(staged)).unwrap();
    }
    atomic(
        &temp.path().join(JOURNAL),
        &serde_json::to_vec(&Transaction {
            generation: store.revision + 1,
            operations: vec![operation],
            asset_sync: false,
        })
        .unwrap(),
        false,
    )
    .unwrap();
    let store = open(temp.path());
    assert!(store.data.notes.is_empty());
    assert!(!temp.path().join("pending.md").exists());
    let staged = ".qingyu/foreign-stage";
    fs::write(temp.path().join(staged), b"same").unwrap();
    fs::write(temp.path().join("foreign.md"), b"same").unwrap();
    let operation = Operation::Create {
        path: "foreign.md".into(),
        bytes: b"same".to_vec(),
        staged: staged.into(),
        modified: now(),
        identity: file_identity(&temp.path().join(staged)),
    };
    operation.undo(temp.path()).unwrap();
    assert!(temp.path().join("foreign.md").exists());
}
#[test]
fn discovers_empty_folders_and_does_not_block_reload_after_external_edit() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir(temp.path().join("空文件夹")).unwrap();
    let mut store = open(temp.path());
    assert!(store.data.folders.iter().any(|f| f.path == "空文件夹"));
    let note = create(&mut store, Some("外部修改"), "old");
    fs::write(temp.path().join(&note.path), b"external").unwrap();
    let mut next = store.data.clone();
    next.notes[0].source = "local".into();
    assert!(store.commit(next, "edit").is_err());
    assert!(!temp.path().join(JOURNAL).exists());
    assert_eq!(open(temp.path()).data.notes[0].source, "external");
}
#[test]
fn duplicate_conflicts_include_files_created_by_another_editor() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open(temp.path());
    let original = create(&mut store, Some("原文"), "latest");
    fs::write(temp.path().join("原文 Copy.md"), b"foreign").unwrap();
    let mut next = store.data.clone();
    next.notes.push(draft(Some("原文 Copy"), "latest"));
    store
        .commit(next, &format!("duplicate:{}", original.id))
        .unwrap();
    assert_eq!(store.data.notes.last().unwrap().path, "原文 Copy 2.md");
    assert_eq!(
        fs::read(temp.path().join("原文 Copy.md")).unwrap(),
        b"foreign"
    );
}
#[test]
fn combined_rename_and_body_save_is_one_transaction_and_file_extension_survives() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open(temp.path());
    create(&mut store, Some("before"), "old");
    let mut next = store.data.clone();
    next.notes[0].title = Some("after".into());
    next.notes[0].source = "new".into();
    next.notes[0].updated_at = now();
    store.commit(next, "sync").unwrap();
    assert!(!temp.path().join("before.md").exists());
    assert_eq!(fs::read(temp.path().join("after.md")).unwrap(), b"new");
}

#[test]
fn sync_preserves_distinct_notes_with_the_same_logical_filename() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open(temp.path());
    let local = create(&mut store, Some("轻羽 Markdown 语法指南"), "local welcome");
    let mut peer = local.clone();
    peer.id = "peer-welcome".into();
    peer.source = "peer welcome".into();
    let checkpoint = serde_json::json!({ "version": 1, "target": "test", "state": {} });
    for text in ["peer welcome", "peer edited"] {
        let mut next = store.data.clone();
        peer.source = text.into();
        next.notes.retain(|n| n.id != peer.id);
        next.notes.push(peer.clone());
        next.sync = Some(checkpoint.clone());
        store.commit(next, "sync").unwrap();
        assert_eq!(
            fs::read_to_string(temp.path().join(&local.path)).unwrap(),
            "local welcome"
        );
        let imported = store.data.notes.iter().find(|n| n.id == peer.id).unwrap();
        assert_eq!(imported.path, "轻羽 Markdown 语法指南 1.md");
        assert_eq!(
            fs::read_to_string(temp.path().join(&imported.path)).unwrap(),
            text
        );
        let alias = &store.data.sync.as_ref().unwrap()["localNoteNames"][&peer.id];
        assert_eq!(alias["filename"], "轻羽 Markdown 语法指南.md");
        assert_eq!(alias["localFilename"], "轻羽 Markdown 语法指南 1.md");
        store = open(temp.path());
    }
}

#[test]
fn sync_preserves_distinct_folders_and_files_with_the_same_path() {
    let temp = tempfile::tempdir().unwrap();
    // Simulate a user or third-party tool creating a folder with a markdown file and a file colliding with another folder name.
    fs::create_dir_all(temp.path().join("轻羽开发")).unwrap();
    fs::write(temp.path().join("轻羽开发/local.md"), "local note").unwrap();
    fs::write(temp.path().join("占用文件"), "not a directory").unwrap();
    let mut store = open(temp.path());
    let local_folder = store
        .data
        .folders
        .iter()
        .find(|f| f.path == "轻羽开发")
        .unwrap()
        .clone();
    let remote_folder = Folder {
        id: "remote-folder".into(),
        name: "轻羽开发".into(),
        path: "轻羽开发".into(),
    };
    let remote_child = Folder {
        id: "remote-child".into(),
        name: "子目录".into(),
        path: "轻羽开发/子目录".into(),
    };
    let file_colliding_folder = Folder {
        id: "remote-file-collision".into(),
        name: "占用文件".into(),
        path: "占用文件".into(),
    };
    let checkpoint = serde_json::json!({ "version": 1, "target": "test", "state": {} });
    for text in ["remote v1", "remote v2"] {
        let mut next = store.data.clone();
        next.folders.retain(|f| {
            f.id != remote_folder.id
                && f.id != remote_child.id
                && f.id != file_colliding_folder.id
        });
        next.folders.push(remote_folder.clone());
        next.folders.push(remote_child.clone());
        next.folders.push(file_colliding_folder.clone());
        next.notes.retain(|n| n.id != "remote-note" && n.id != "child-note");
        next.notes.push(Note {
            id: "remote-note".into(),
            folder_id: remote_folder.id.clone(),
            source: text.into(),
            created_at: 1.0,
            updated_at: now(),
            conflict_of: None,
            title: Some("remote".into()),
            pinned: false,
            trashed: false,
            path: String::new(),
            filename: Some("remote.md".into()),
            read_only: false,
            share: None,
            follow_title: None,
        });
        next.notes.push(Note {
            id: "child-note".into(),
            folder_id: remote_child.id.clone(),
            source: text.into(),
            created_at: 1.0,
            updated_at: now(),
            conflict_of: None,
            title: Some("child".into()),
            pinned: false,
            trashed: false,
            path: String::new(),
            filename: Some("child.md".into()),
            read_only: false,
            share: None,
            follow_title: None,
        });
        next.sync = Some(checkpoint.clone());
        store.commit(next, "sync").unwrap();

        // Local folder and colliding file remain intact.
        assert_eq!(
            fs::read_to_string(temp.path().join("轻羽开发/local.md")).unwrap(),
            "local note"
        );
        assert_eq!(
            fs::read_to_string(temp.path().join("占用文件")).unwrap(),
            "not a directory"
        );
        assert!(store.data.folders.iter().any(|f| f.id == local_folder.id && f.path == "轻羽开发"));

        // Remote folders are disambiguated cleanly, including nested child folders.
        let imported = store.data.folders.iter().find(|f| f.id == remote_folder.id).unwrap();
        assert_eq!(imported.path, "轻羽开发 1");
        assert_eq!(imported.name, "轻羽开发 1");
        let imported_child = store.data.folders.iter().find(|f| f.id == remote_child.id).unwrap();
        assert_eq!(imported_child.path, "轻羽开发 1/子目录");
        let imported_file_collision = store.data.folders.iter().find(|f| f.id == file_colliding_folder.id).unwrap();
        assert_eq!(imported_file_collision.path, "占用文件 1");
        assert_eq!(
            fs::read_to_string(temp.path().join("轻羽开发 1/remote.md")).unwrap(),
            text
        );
        assert_eq!(
            fs::read_to_string(temp.path().join("轻羽开发 1/子目录/child.md")).unwrap(),
            text
        );

        let aliases = &store.data.sync.as_ref().unwrap()["localFolderNames"];
        assert_eq!(aliases[&remote_folder.id]["path"], "轻羽开发");
        assert_eq!(aliases[&remote_folder.id]["localPath"], "轻羽开发 1");
        assert_eq!(aliases[&remote_child.id]["path"], "轻羽开发/子目录");
        assert_eq!(aliases[&remote_child.id]["localPath"], "轻羽开发 1/子目录");
        assert_eq!(aliases[&file_colliding_folder.id]["path"], "占用文件");
        assert_eq!(aliases[&file_colliding_folder.id]["localPath"], "占用文件 1");

        store = open(temp.path());
    }
}

#[test]
fn scan_reassigns_trashed_note_when_its_folder_is_deleted_externally() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join("临时目录")).unwrap();
    fs::write(temp.path().join("临时目录/note.md"), "hello").unwrap();
    let mut store = open(temp.path());
    let folder_id = store
        .data
        .folders
        .iter()
        .find(|f| f.path == "临时目录")
        .unwrap()
        .id
        .clone();
    // Move the note to Trash while keeping its original folder_id.
    let mut next = store.data.clone();
    let note = next.notes.iter_mut().find(|n| n.folder_id == folder_id).unwrap();
    let note_id = note.id.clone();
    note.trashed = true;
    store.commit(next, "trash").unwrap();
    // Delete the folder externally (e.g. via Finder / CLI).
    fs::remove_dir_all(temp.path().join("临时目录")).unwrap();
    let reopened = open(temp.path());
    let trashed = reopened.data.notes.iter().find(|n| n.id == note_id).unwrap();
    assert!(trashed.trashed);
    assert_eq!(trashed.folder_id, "default");
    assert!(reopened.data.folders.iter().any(|f| f.id == trashed.folder_id));
}

#[test]
fn failed_sync_commit_does_not_leave_new_directories_behind_and_deleted_folder_notes_trash_cleanly() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join("待删目录")).unwrap();
    fs::write(temp.path().join("待删目录/bye.md"), "bye").unwrap();
    let mut store = open(temp.path());
    let old_folder = store
        .data
        .folders
        .iter()
        .find(|f| f.path == "待删目录")
        .unwrap()
        .clone();
    let old_note_id = store
        .data
        .notes
        .iter()
        .find(|n| n.folder_id == old_folder.id)
        .unwrap()
        .id
        .clone();

    // 1. A sync commit that fails validation after folder planning must not leave directories on disk.
    let mut failing = store.data.clone();
    failing.folders.push(Folder {
        id: "new-remote-folder".into(),
        name: "不应该残留".into(),
        path: "不应该残留".into(),
    });
    // Force a failure during commit by duplicating a note ID.
    let dup = failing.notes[0].clone();
    failing.notes.push(dup);
    assert!(store.commit(failing, "sync").is_err());
    assert!(!temp.path().join("不应该残留").exists());

    // 2. A sync commit that deletes both a folder and its note moves the local note to Trash cleanly.
    let mut deleting = store.data.clone();
    deleting.folders.retain(|f| f.id != old_folder.id);
    deleting.notes.retain(|n| n.id != old_note_id);
    deleting.active_id = deleting.notes.first().map_or(String::new(), |n| n.id.clone());
    store.commit(deleting, "sync").unwrap();
    let trashed = store.data.notes.iter().find(|n| n.id == old_note_id).unwrap();
    assert!(trashed.trashed);
    assert_eq!(trashed.folder_id, "default");
    assert!(temp.path().join("Trash/bye.md").exists());
    // The deleted folder became empty after its note moved to Trash, so sync removes it on disk.
    assert!(!temp.path().join("待删目录").exists());
    // Reopening must not resurrect the deleted folder.
    let reopened = open(temp.path());
    assert!(!reopened.data.folders.iter().any(|f| f.path == "待删目录"));
}

#[test]
fn sync_removes_deleted_empty_folders_but_keeps_non_empty_ones() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join("空目录/子目录")).unwrap();
    fs::write(temp.path().join("空目录/.DS_Store"), b"finder").unwrap();
    fs::create_dir_all(temp.path().join("有未知文件")).unwrap();
    fs::write(temp.path().join("有未知文件/extra.bin"), b"keep").unwrap();
    let mut store = open(temp.path());
    let mut next = store.data.clone();
    next.folders.retain(|f| f.path.is_empty());
    store.commit(next, "sync").unwrap();

    assert!(!temp.path().join("空目录/子目录").exists());
    assert!(!temp.path().join("空目录").exists());
    assert!(temp.path().join("有未知文件/extra.bin").exists());
}
#[test]
fn import_keeps_utf16_and_big5_bytes_and_modified_existing_file_is_not_recreated() {
    let root = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let text = "# 中文測試\r\n";
    let mut utf16 = vec![0xff, 0xfe];
    for c in text.encode_utf16() {
        utf16.extend(c.to_le_bytes());
    }
    fs::write(source.path().join("unicode.txt"), &utf16).unwrap();
    let (big5, _, _) = encoding_rs::BIG5.encode(text);
    fs::write(source.path().join("big5.txt"), big5.as_ref()).unwrap();
    let mut store = open(root.path());
    store.import(&[source.path().into()]).unwrap();
    assert_eq!(fs::read(root.path().join("unicode.txt")).unwrap(), utf16);
    assert_eq!(
        fs::read(root.path().join("big5.txt")).unwrap(),
        big5.as_ref()
    );
    assert_eq!(
        store
            .data
            .notes
            .iter()
            .find(|n| n.path == "unicode.txt")
            .unwrap()
            .source,
        text
    );
}
#[test]
fn migration_reuses_existing_directory_without_overwriting_its_notes() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("旅行")).unwrap();
    fs::write(root.path().join("旅行/路线.md"), b"existing").unwrap();
    let mut seed_note = draft(Some("路线"), "legacy");
    seed_note.folder_id = "old-travel".into();
    let seed = Library {
        version: 1,
        active_id: seed_note.id.clone(),
        notes: vec![seed_note],
        folders: vec![
            Folder {
                id: "default".into(),
                name: "备忘录".into(),
                path: String::new(),
            },
            Folder {
                id: "old-travel".into(),
                name: "旅行".into(),
                path: String::new(),
            },
        ],
        sync: None,
    };
    let store = DiskLibrary::open(root.path().into(), Some(seed)).unwrap();
    assert_eq!(store.data.notes.len(), 2);
    assert_eq!(
        fs::read(root.path().join("旅行/路线.md")).unwrap(),
        b"existing"
    );
    assert_eq!(
        fs::read(root.path().join("旅行/路线 1.md")).unwrap(),
        b"legacy"
    );
}
#[test]
fn unreadable_note_does_not_block_other_documents_and_invalid_metadata_is_not_rewritten() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open(root.path());
    create(&mut store, Some("不可读"), "keep");
    store.bytes.remove(&store.data.notes[0].id);
    store.data.notes[0].read_only = true;
    create(&mut store, Some("仍可创建"), "new");
    assert!(root.path().join("仍可创建.md").exists());
    let mut index: serde_json::Value =
        serde_json::from_slice(&fs::read(root.path().join(INDEX)).unwrap()).unwrap();
    index["library"]["version"] = 99.into();
    let damaged = serde_json::to_vec(&index).unwrap();
    fs::write(root.path().join(INDEX), &damaged).unwrap();
    assert!(DiskLibrary::open(root.path().into(), None).is_err());
    assert_eq!(fs::read(root.path().join(INDEX)).unwrap(), damaged);
}
#[test]
fn import_and_edit_preserve_file_metadata_and_special_names_move_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let source_path = source.path().join("attrs.md");
    fs::write(&source_path, b"body").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&source_path, fs::Permissions::from_mode(0o640)).unwrap();
    }
    let before = fs::metadata(&source_path).unwrap();
    let mut store = open(root.path());
    store.import(&[source_path]).unwrap();
    let imported = fs::metadata(root.path().join("attrs.md")).unwrap();
    #[cfg(target_vendor = "apple")]
    assert_eq!(imported.created().unwrap(), before.created().unwrap());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(imported.permissions().mode() & 0o777, 0o640);
    }
    let mut next = store.data.clone();
    next.notes[0].source = "edited".into();
    store.commit(next, "edit").unwrap();
    #[cfg(target_vendor = "apple")]
    assert_eq!(
        fs::metadata(root.path().join("attrs.md"))
            .unwrap()
            .created()
            .unwrap(),
        before.created().unwrap()
    );
    let special = create(&mut store, Some("A/B"), "special");
    let mut next = store.data.clone();
    next.folders.push(Folder {
        id: "folder".into(),
        name: "目标".into(),
        path: String::new(),
    });
    next.notes
        .iter_mut()
        .find(|n| n.id == special.id)
        .unwrap()
        .folder_id = "folder".into();
    store.commit(next, "edit").unwrap();
    assert!(root.path().join("目标/A:B.md").exists());
}
#[test]
fn import_keeps_legacy_bytes_and_symlink_scan_is_loop_free() {
    let root = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let (bytes, _, _) = encoding_rs::GBK.encode("# 中文测试\r\n");
    fs::write(source.path().join("legacy.txt"), bytes.as_ref()).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(source.path(), source.path().join("loop")).unwrap();
    let mut store = open(root.path());
    store.import(&[source.path().into()]).unwrap();
    assert_eq!(
        fs::read(root.path().join("legacy.txt")).unwrap(),
        bytes.as_ref()
    );
}

#[test]
fn share_state_round_trips_and_stays_out_of_untouched_notes() {
    let mut note = draft(Some("分享"), "# 分享");
    let plain = serde_json::to_value(&note).unwrap();
    assert!(plain.get("share").is_none());
    note.share = Some(NoteShare {
        status: ShareStatus::Shared,
        url: Some("https://share.example.com/n/a".into()),
    });
    let value = serde_json::to_value(&note).unwrap();
    assert_eq!(
        value["share"],
        serde_json::json!({ "status": "shared", "url": "https://share.example.com/n/a" })
    );
    assert_eq!(serde_json::from_value::<Note>(value).unwrap(), note);
    let legacy: Note = serde_json::from_value(plain).unwrap();
    assert_eq!(legacy.share, None);
}

#[test]
fn share_state_survives_a_disk_commit_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    let note = create(&mut store, Some("分享"), "# 分享");
    let mut next = store.data.clone();
    next.notes
        .iter_mut()
        .find(|n| n.id == note.id)
        .unwrap()
        .share = Some(NoteShare {
        status: ShareStatus::Shared,
        url: Some("https://share.example.com/n/a".into()),
    });
    store.commit(next, "share").unwrap();
    let reopened = open(dir.path());
    let saved = reopened
        .data
        .notes
        .iter()
        .find(|n| n.id == note.id)
        .unwrap();
    assert_eq!(
        saved.share.as_ref().map(|s| s.status),
        Some(ShareStatus::Shared)
    );
}

#[test]
fn selecting_a_note_only_rewrites_the_index() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("a.md"), "甲").unwrap();
    fs::write(root.join("b.md"), "乙").unwrap();
    let mut store = DiskLibrary::open(root.into(), None).unwrap();
    let target = store
        .data
        .notes
        .iter()
        .find(|n| n.path == "b.md")
        .unwrap()
        .id
        .clone();
    let revision = store.revision;
    let bodies_before = (
        fs::read(root.join("a.md")).unwrap(),
        fs::read(root.join("b.md")).unwrap(),
    );
    store.select_note(&target).unwrap();
    assert_eq!(store.data.active_id, target);
    assert_eq!(store.revision, revision, "换当前笔记不算内容变化");
    assert!(!root.join(JOURNAL).exists());
    assert_eq!(
        (
            fs::read(root.join("a.md")).unwrap(),
            fs::read(root.join("b.md")).unwrap()
        ),
        bodies_before
    );
    assert!(store.select_note("missing").is_err());
    let index: Index = serde_json::from_slice(&fs::read(root.join(INDEX)).unwrap()).unwrap();
    assert_eq!(index.library.active_id, target);
    assert!(index.library.notes.iter().all(|n| n.source.is_empty()));
    // 选过之后普通提交照常进行
    let mut next = store.data.clone();
    next.notes
        .iter_mut()
        .find(|n| n.id == target)
        .unwrap()
        .pinned = true;
    store.commit(next, "edit").unwrap();
    assert_eq!(
        DiskLibrary::open(root.into(), None).unwrap().data.active_id,
        target
    );
}

#[test]
fn refuses_to_write_after_another_instance_changed_the_index() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("a.md"), "甲").unwrap();
    fs::write(root.join("b.md"), "乙").unwrap();
    let mut first = DiskLibrary::open(root.into(), None).unwrap();
    let mut second = DiskLibrary::open(root.into(), None).unwrap();
    let ids: Vec<_> = first.data.notes.iter().map(|n| n.id.clone()).collect();
    // 两个实例的版本号一样，只靠指纹发现索引已被换掉
    let mut next = second.data.clone();
    next.notes[0].pinned = true;
    second.commit(next, "edit").unwrap();
    assert!(first.select_note(&ids[1]).unwrap_err().contains("另一实例"));
    let mut next = first.data.clone();
    next.notes[1].pinned = true;
    assert!(first.commit(next, "edit").unwrap_err().contains("另一实例"));
    // 对方只换了当前笔记、版本号没变时，读出来比对后照常写入
    let mut third = DiskLibrary::open(root.into(), None).unwrap();
    let mut fourth = DiskLibrary::open(root.into(), None).unwrap();
    third.select_note(&ids[0]).unwrap();
    fourth.select_note(&ids[1]).unwrap();
    let mut next = fourth.data.clone();
    next.notes[1].pinned = true;
    fourth.commit(next, "edit").unwrap();
    assert!(third.select_note(&ids[1]).unwrap_err().contains("另一实例"));
}

#[cfg(unix)]
#[test]
fn own_saves_do_not_look_like_external_changes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("项目")).unwrap();
    fs::write(root.join("a.md"), "甲").unwrap();
    fs::write(root.join("项目/b.md"), "乙").unwrap();
    let mut store = DiskLibrary::open(root.into(), None).unwrap();
    assert!(store.disk_unchanged());
    let id = store
        .data
        .notes
        .iter()
        .find(|n| n.path == "a.md")
        .unwrap()
        .id
        .clone();
    let at = store.root.to_string_lossy().into_owned();
    store
        .save_note_body(&at, &id, "甲", "甲改".into(), "edit")
        .unwrap();
    assert!(store.disk_unchanged(), "自己保存后不应触发对账");
    let mut next = store.data.clone();
    next.notes.iter_mut().find(|n| n.id == id).unwrap().trashed = true;
    store.commit(next, "edit").unwrap();
    assert!(store.disk_unchanged(), "自己移到废纸篓后也不应触发对账");
    assert!(store.reconcile(None).unwrap().snapshot.is_none());

    // 外部改了内容，即使长度一样、修改时间被改回去，也要发现
    let b = root.join("项目/b.md");
    let modified = fs::metadata(&b).unwrap().modified().unwrap();
    fs::write(&b, "丙").unwrap();
    fs::File::options()
        .write(true)
        .open(&b)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert!(!store.disk_unchanged());
    let snapshot = store.reconcile(None).unwrap().snapshot.unwrap();
    assert!(snapshot.library.notes.iter().any(|n| n.source == "丙"));
    assert!(store.disk_unchanged(), "完整对账后重新记下指纹");

    fs::write(root.join("c.md"), "新").unwrap();
    assert!(!store.disk_unchanged());
    store.reconcile(None).unwrap();
    fs::create_dir(root.join("空目录")).unwrap();
    assert!(!store.disk_unchanged());
    store.reconcile(None).unwrap();
    fs::remove_file(root.join("c.md")).unwrap();
    assert!(!store.disk_unchanged());
    store.reconcile(None).unwrap();
    assert!(store.disk_unchanged());
}

#[test]
fn sync_commit_keeps_local_note_and_folder_aliases_after_concurrent_edits() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = DiskLibrary::open(dir.path().into(), None).unwrap();
    // 首次同步写入两个同逻辑路径的文件夹与两篇同逻辑名的笔记，触发本地后缀并记录 localFolderNames / localNoteNames。
    let mut initial = store.data.clone();
    initial.folders.push(Folder {
        id: "f1".into(),
        name: "项目".into(),
        path: "项目".into(),
    });
    initial.folders.push(Folder {
        id: "f2".into(),
        name: "项目".into(),
        path: "项目".into(),
    });
    initial.notes = vec![
        Note {
            id: "n1".into(),
            folder_id: "default".into(),
            title: Some("日报".into()),
            filename: Some("日报.md".into()),
            source: "第一篇".into(),
            created_at: 1.0,
            updated_at: 1.0,
            conflict_of: None,
            pinned: false,
            trashed: false,
            path: String::new(),
            read_only: false,
            share: None,
            follow_title: None,
        },
        Note {
            id: "n2".into(),
            folder_id: "default".into(),
            title: Some("日报".into()),
            filename: Some("日报.md".into()),
            source: "第二篇旧正文".into(),
            created_at: 2.0,
            updated_at: 2.0,
            conflict_of: None,
            pinned: false,
            trashed: false,
            path: String::new(),
            read_only: false,
            share: None,
            follow_title: None,
        },
    ];
    initial.active_id = "n1".into();
    initial.sync = Some(serde_json::json!({ "version": 1, "target": "t", "state": {} }));
    store.commit(initial, "sync").unwrap();
    let n2_local_filename = store.data.notes.iter().find(|n| n.id == "n2").unwrap().filename.clone().unwrap();
    let f2_local_path = store.data.folders.iter().find(|f| f.id == "f2").unwrap().path.clone();
    assert_ne!(n2_local_filename, "日报.md");
    assert_ne!(f2_local_path, "项目");
    assert!(store.data.sync.as_ref().unwrap()["localNoteNames"].get("n2").is_some());
    assert!(store.data.sync.as_ref().unwrap()["localFolderNames"].get("f2").is_some());

    // 同步期间本地仅修改了 n2 的正文。
    let at = store.root.to_string_lossy().into_owned();
    store
        .save_note_body(&at, "n2", "第二篇旧正文", "第二篇新正文".into(), "edit")
        .unwrap();

    // 合并后的 sync 提交：n2 与 f2 均保留逻辑名（由 mergeConcurrentSync 还原），next.sync 为不含别名表的 checkpoint。
    let mut next = store.data.clone();
    let f2 = next.folders.iter_mut().find(|f| f.id == "f2").unwrap();
    f2.name = "项目".into();
    f2.path = "项目".into();
    let n2 = next.notes.iter_mut().find(|n| n.id == "n2").unwrap();
    n2.title = Some("日报".into());
    n2.filename = Some("日报.md".into());
    let n1 = next.notes.iter_mut().find(|n| n.id == "n1").unwrap();
    n1.source = "第一篇远端更新".into();
    next.sync = Some(serde_json::json!({ "version": 1, "target": "t", "state": {} }));
    store.commit(next, "sync").unwrap();

    let saved_n2 = store.data.notes.iter().find(|n| n.id == "n2").unwrap();
    assert_eq!(saved_n2.source, "第二篇新正文");
    assert_eq!(saved_n2.filename.as_deref(), Some(n2_local_filename.as_str()));
    let note_alias = &store.data.sync.as_ref().unwrap()["localNoteNames"]["n2"];
    assert_eq!(note_alias["filename"].as_str(), Some("日报.md"));
    assert_eq!(note_alias["localFilename"].as_str(), Some(n2_local_filename.as_str()));

    let saved_f2 = store.data.folders.iter().find(|f| f.id == "f2").unwrap();
    assert_eq!(saved_f2.path, f2_local_path);
    let folder_alias = &store.data.sync.as_ref().unwrap()["localFolderNames"]["f2"];
    assert_eq!(folder_alias["path"].as_str(), Some("项目"));
    assert_eq!(folder_alias["localPath"].as_str(), Some(f2_local_path.as_str()));
}
