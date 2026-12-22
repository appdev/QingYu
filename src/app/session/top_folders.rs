//! The single workspace folder from the library session's side: switching, renaming,
//! and answering its row menu (`folder_tops::Act`); the feature draws it (`folder_tops`),
//! `local_folders` picks the folder.
#![allow(dead_code)]
use crate::app::Workspace; use crate::shell::{RowMenu, View};
use crate::l10n::tr;
use crate::ui::ToastKind;
use fdl_core::top_folders::{AddError, RenameError};
use fdl_core::shown::Survey;
use gpui::*;
use std::path::PathBuf;
use std::rc::Rc;
use crate::local_folders::pick;

impl Workspace {
    /// 选择笔记库…: pick a folder and switch the single workspace to it.
    pub fn open_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.row_menu = None;
        if self.still_loading(cx) { return }
        if cfg!(target_family = "wasm") { return self.new_folder_dialog(window, cx) }
        let paths = pick(cx);
        cx.spawn_in(window, async move |this, cx| {
            let Some(paths) = paths.await else { return };
            let _ = this.update_in(cx, |w, window, cx| w.add_folders(&paths, window, cx));
        })
        .detach();
    }

    /// 选择其他位置…: initialize a library in the picked folder and switch to it.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn pick_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = crate::devtools::take_pick();
        let prompt = picked.is_none().then(|| cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(tr("在这里创建文档库", "Create Library Here").into()), extensions: None }));
        let chinese = crate::guides::language(crate::prefs::prefs().lang());
        cx.spawn_in(window, async move |this, cx| {
            let picked = match prompt { Some(p) => p.await.ok().and_then(Result::ok).flatten(), None => picked };
            let Some(dir) = picked.and_then(|d| d.into_iter().next()) else { return };
            let empty = std::fs::read_dir(&dir).map(|mut r| r.next().is_none()).unwrap_or(false);
            let lib = if empty || crate::store::Store::is_library(&dir) || dir.file_name().is_some_and(|n| n == crate::store::DEFAULT_NAME) { dir } else { dir.join(crate::store::DEFAULT_NAME) };
            let at = lib.clone();
            let made = cx.background_spawn(async move { crate::guides::initialize(&at, chinese).and_then(|_| crate::store::Store::remember_dir(at)) }).await;
            let _ = this.update_in(cx, |w, window, cx| match made {
                Ok(()) => w.add_folders(&[lib], window, cx),
                Err(err) => { w.show_toast_kind(crate::ui::ToastKind::Error, &crate::l10n::diagnostic(&format!("{err:#}")), cx); }
            });
        })
        .detach();
    }
    #[cfg(target_family = "wasm")]
    pub(crate) fn pick_library(&mut self, _: &mut Window, _: &mut Context<Self>) {}

    fn new_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = cx.new(|cx| crate::design::Input::new(tr("文件夹名称", "Folder name"), window, cx));
        cx.subscribe_in(&field, window, |w, _, ev: &crate::input::TextFieldEvent, window, cx| match ev {
            crate::input::TextFieldEvent::Submit => w.confirm_ok(window, cx),
            crate::input::TextFieldEvent::Cancel => w.dismiss_confirm(cx),
            _ => {}
        }).detach();
        self.confirm = Some(crate::app::Confirm::NewFolder(field));
        cx.notify();
    }

    pub(crate) fn make_top_folder(&mut self, name: &str) {
        let _ = name;
    }

    /// Switch the workspace to `dirs[0]` after surveying a new folder off the main thread.
    pub(crate) fn add_folders(&mut self, dirs: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let mut refused = None;
        let dirs: Vec<PathBuf> = dirs.iter().take(1).filter(|d| match self.store.check_folder(d) { Err(e @ (AddError::TooBroad | AddError::System)) => { refused = Some(e); false } _ => true }).cloned().collect();
        if let Some(e) = refused { self.add_failed(e, cx); }
        let task = cx.background_executor().spawn(async move {
            dirs.into_iter().map(|d| { let s = if d.join(fdl_core::library_paths::INTERNAL).exists() { Survey::Plain } else { fdl_core::shown::survey(&d) }; (d, s) }).collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let looked = task.await;
            let _ = this.update_in(cx, |w, window, cx| {
                let (plain, ask): (Vec<_>, Vec<_>) = looked.into_iter().partition(|(_, s)| *s == Survey::Plain);
                if let Some((dir, _)) = plain.into_iter().next() { w.change_workspace(dir, window, cx); }
                if !ask.is_empty() { w.confirm = Some(crate::app::Confirm::AddFolder(ask)); cx.notify(); }
            });
        }).detach();
    }

    pub(crate) fn add_asked_folder(&mut self, mut ask: Vec<(PathBuf, Survey)>, window: &mut Window, cx: &mut Context<Self>) {
        if ask.is_empty() { return }
        let (dir, _) = ask.remove(0);
        self.change_workspace(dir, window, cx);
    }

    fn change_workspace(&self, dir: PathBuf, window: &Window, cx: &mut Context<Self>) {
        let origin = crate::app::Win::of(window.window_handle(), cx).expect("workspace window");
        cx.defer(move |cx| switch_workspace(dir, origin, cx));
    }

    fn add_failed(&mut self, e: AddError, cx: &mut Context<Self>) {
        match e {
            AddError::Open(_) => { cx.notify(); }
            AddError::TooBroad => self.show_toast_kind(ToastKind::Error, tr("请分别添加文稿、桌面等文件夹", "Add Documents, Desktop and other folders one at a time"), cx),
            AddError::System => self.show_toast_kind(ToastKind::Error, tr("请添加存放笔记的文件夹", "Add the folder your notes are in"), cx),
            AddError::Other(e) => self.show_toast_with(crate::design::Toast::new(ToastKind::Error, tr("添加文件夹失败", "Adding the folder failed")).description(crate::l10n::diagnostic(&e)), cx),
        }
    }

    /// 重命名 the workspace folder on disk.
    pub(crate) fn rename_folder_top(&mut self, key: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (k, n) = (key.to_string(), name.to_string());
        if !self.save_before(cx, move |w, window, cx| w.rename_folder_top(&k, &n, window, cx)) { return; }
        self.flush_view_state();
        self.settle_tree_writes(cx);
        for peer in Self::other_workspaces(cx) { peer.update(cx, |w, cx| w.settle_tree_writes(cx)); }
        match self.store.rename_folder_top(key, name) {
            Ok(_path) => {
                self.top_renamed(key, cx);
                let me = window.window_handle().window_id();
                for h in cx.windows().into_iter().filter(|w| w.window_id() != me).filter_map(|w| crate::app::Win::of(w, cx)).collect::<Vec<_>>().into_iter() {
                    let _ = h.update(cx, |ws, _, cx| ws.top_renamed(key, cx));
                }
            }
            Err(e) => {
                let msg = match e {
                    RenameError::Taken(n) => crate::localized_format!("已经有一个叫「{}」的文件夹", "There is already a folder named “{}”", n),
                    RenameError::Empty => tr("请输入文件夹名", "Enter a folder name").to_string(),
                    RenameError::Denied => tr("改名需要这个文件夹的写入权限", "Renaming needs write access to this folder").to_string(),
                    RenameError::Unavailable | RenameError::Fixed => tr("这个文件夹的名字是固定的", "This folder's name is fixed").to_string(),
                    RenameError::Other(e) => crate::localized_format!("文件夹改名失败：{}", "Renaming the folder failed: {}", crate::l10n::diagnostic(&e)),
                };
                self.show_toast_kind(ToastKind::Error, &msg, cx);
                let row = crate::shared_store::top_row(key);
                if self.rename.is_none() && self.entries.iter().any(|e| e.id == row) {
                    self.start_rename(&row, window, cx);
                    if let Some(field) = self.rename.as_ref().map(|r| r.field.clone()) { field.update(cx, |f, cx| { f.set_text(name, cx); f.select_all_text(cx); }); }
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn top_renamed(&mut self, key: &str, cx: &mut Context<Self>) {
        let row = crate::shared_store::top_row(key);
        if let Some(name) = self.store.top_folders().into_iter().find(|r| r.0 == key).map(|r| r.1) && let Some(e) = self.entries.edit().iter_mut().find(|e| e.id == row) {
            e.meta.folder = Some(name.clone());
            e.title = name;
        }
        self.sort(cx);
        if !self.store.file_task_busy() && !self.store.loading() { self.relist(vec![key.to_string()], cx); }
        cx.notify();
    }

    /// The "…" menu of the workspace folder's row.
    pub(crate) fn top_row_menu(&self, key: &str, m: RowMenu, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let open = self.store.top_folders().into_iter().find(|r| r.0 == key);
        let (path, missing) = open.map(|r| (r.2, r.3.is_some())).unwrap_or_default();
        let page = m.from.as_deref() == Some(crate::folder_page::header::TB_MORE);
        let sub = crate::app::session::row_sort_sub();
        let shown = crate::folder_tops::Menu {
            key: key.to_string(), id: m.id.clone(), path, missing, create: m.from.is_none(), page,
            open_inside: self.entries.iter().any(|e| e.top == key && e.id != m.id && self.sidebar.read(cx).expanded.contains(&e.id)),
            can_rename: self.store.can_rename_folder_top(key), keeps_name: self.store.folder_top_keeps_name(key),
            sort_row: (!page && !missing).then(|| self.folder_sort_row("rr-sort", crate::l10n::text("排序"), m.sub, sub.clone(), cx)),
            copy: if missing { vec![] } else { crate::copy_path::items(&m.id, false, self.closes_row_menu(cx)) },
            lock: crate::lock_ui::lock_row("rr-lock", &m.id, &self.store, self.window),
            pos: m.pos, corner: m.corner,
        };
        let mut out = vec![crate::folder_tops::menu(shown, self.sort_sub_shut(sub.clone(), cx), &self.tops_to(cx))];
        out.extend(self.folder_sort_sub(&m.id, m.sub && !missing, sub, cx));
        out
    }

    pub(crate) fn empty_sidebar(&self, cx: &mut Context<Self>) -> Div { crate::folder_tops::empty_sidebar(&self.tops_to(cx)) }

    pub(crate) fn empty_main(&self, cx: &mut Context<Self>) -> Div { crate::folder_tops::empty_main(&self.tops_to(cx)) }

    fn tops_to(&self, cx: &Context<Self>) -> crate::folder_tops::OnAct {
        let ws = cx.entity().downgrade();
        Rc::new(move |a, window, cx| { let _ = ws.update(cx, |w, cx| w.tops_act(a, window, cx)); })
    }

    fn tops_act(&mut self, a: crate::folder_tops::Act, window: &mut Window, cx: &mut Context<Self>) {
        use crate::folder_tops::Act;
        let close = |w: &mut Self| w.row_menu = None;
        match a {
            Act::Close => { close(self); cx.notify(); }
            Act::Retry(k) => {
                close(self);
                self.store.retry_folder(&k);
                self.entries.set(self.store.list());
                self.sort(cx);
                cx.notify();
            }
            Act::NewDoc(doc) => { close(self); let md = self.quick_markdown(Some(&doc)); self.create_doc(md, Some(doc), window, cx); }
            Act::NewFolder(f) => { close(self); self.new_folder(Some(f), window, cx); }
            Act::Batch { row, top } => {
                close(self);
                self.folder_page.update(cx, |p, _| p.view_menu = false);
                let page = top.is_none();
                window.focus(&self.focus, cx);
                self.batch.update(cx, |b, _| { b.tree_focus = !page; (b.ids, b.top) = (Some(Default::default()), top); });
                if !page { self.sidebar.update(cx, |s, _| { s.cursor = Some(row.clone()); s.expanded.insert(row); }); }
                cx.notify();
            }
            Act::CollapseAll { key, row } => {
                close(self);
                let inside: Vec<String> = self.entries.iter().filter(|e| e.top == key && e.id != row).map(|e| e.id.clone()).collect();
                for id in inside { self.sidebar.update(cx, |s, _| s.expanded.remove(&id)); }
                cx.notify();
            }
            Act::Open(id, crate::shell::OpenIn::Window) => { self.open_in(&id, crate::shell::OpenIn::Window, window, cx); }
            Act::Open(id, how) => { close(self); self.open_in(&id, how, window, cx); }
            Act::Comments(id) => self.open_comments_page(Some(id), window, cx),
            Act::Assets(k) => self.open_assets_page(k, window, cx),
            Act::Rename(id) => { close(self); self.start_rename(&id, window, cx); }
            Act::Reveal(path) => { close(self); cx.reveal_path(&path); cx.notify(); }
            Act::Zip(dir) => { close(self); cx.notify(); crate::folder_zip::export(&self.store, dir, window, cx) }
            Act::AddFolder => self.open_folder_dialog(window, cx),
        }
    }

    pub(crate) fn front_top_name(&self) -> String {
        self.store.top_folders().into_iter().next().map(|r| r.1).unwrap_or_else(|| tr("我的文档", "My documents").to_string())
    }

    pub(crate) fn folder_name(&self, key: &str) -> String {
        self.store.top_folders().into_iter().find(|r| r.0 == key).map(|r| r.1).unwrap_or_default()
    }
}

fn switch_workspace(dir: PathBuf, origin: crate::app::Win, cx: &mut App) {
    let store = cx.global::<crate::shared_store::SharedStore>().clone();
    let tell = |message: &str, cx: &mut App| {
        let _ = origin.update(cx, |w, _, cx| w.show_toast_kind(ToastKind::Error, message, cx));
    };
    if store.workspace_busy() {
        tell(tr("笔记库正在处理文件，请稍后再试", "The library is processing files. Try again shortly."), cx);
        return;
    }
    let dir = match store.check_folder(&dir) {
        Ok(dir) => dir,
        Err(AddError::Open(key)) if store.top_folders().iter().any(|r| r.0 == key && r.3.is_some()) => dir,
        Err(AddError::Open(_)) => return,
        Err(e) => { let _ = origin.update(cx, |w, _, cx| w.add_failed(e, cx)); return; }
    };
    let windows = crate::app::workspaces(cx);
    let mut saved = true;
    for h in &windows {
        saved &= h.update(cx, |w, _, cx| {
            if !w.save_before(cx, |_, _, _| {}) { return false; }
            w.settle_tree_writes(cx);
            let view = w.view;
            if w.view == View::Settings { w.view = w.settings_from; }
            w.save_tabs();
            w.view = view;
            w.flush_view_state();
            if let Some(id) = &w.current { w.store.forget_loaded(id); }
            for id in w.tabs.parked_pages() { w.store.forget_loaded(&id); }
            true
        }).unwrap_or(true);
    }
    if !saved { return; }
    if !crate::table::flush_all(cx) {
        tell(tr("有数据库尚未保存，无法切换笔记库", "A database could not be saved. The library was not changed."), cx);
        return;
    }
    if let Err(e) = store.switch_workspace(&dir) {
        tell(&crate::localized_format!("无法切换笔记库：{}", "Could not change the note library: {}", crate::l10n::diagnostic(&e.to_string())), cx);
        return;
    }
    #[cfg(not(target_family = "wasm"))]
    if let Some((key, name, path, _)) = store.top_folders().into_iter().find(|(_, _, _, err)| err.is_none()) {
        crate::qingyu::QingYu::set_workspace(key, name, path, cx);
    }

    // Discard old editors before any new window opens a note. Workspaces can contain the same IDs.
    for h in &windows {
        let _ = h.update(cx, |w, _, _| { w.current = None; w.editor = None; w.editor_sub = None; w.tabs = Default::default(); });
    }
    if cx.has_global::<crate::loading::Load>() { cx.remove_global::<crate::loading::Load>(); }
    crate::app::settings::top_switched(cx);
    for h in windows {
        let _ = h.update(cx, |w, window, cx| {
            let requested = h == origin;
            if !requested && w.frame != crate::quick_note::Frame::Main { window.remove_window(); return; }
            let sync = w.view == View::Settings && w.settings.read(cx).settings_page == crate::settings::Page::Sync;
            #[cfg(not(target_family = "wasm"))]
            let sync_tab = w.qingyu.tab;
            crate::design::kit::replace(window, cx, |window, cx| {
                let mut next = Workspace::new(window, cx);
                #[cfg(not(target_family = "wasm"))]
                {
                    next.qingyu.tab = sync_tab;
                    if sync_tab == Some(crate::qingyu::ui::SyncTab::CustomS3) { next.open_s3_tab(cx); }
                }
                if sync { next.open_settings(crate::settings::Page::Sync, cx); }
                next
            });
        });
    }
}
