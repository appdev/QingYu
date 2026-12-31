//! The open page as the window holds it: its mode (编辑 / 阅读), its 锁定 and the meta shown
//! with it. The features that change them (`modes`, `lock_ui`, the info row) ask the window here.
use crate::app::Workspace;
use crate::docmenu::{Act, Page, Shown};
use crate::store::PageWidth;
use crate::ui::ToastKind;
use gpui::*;

impl Workspace {
    /// The open document is in 阅读模式.
    pub fn reading(&self) -> bool {
        self.current.as_ref().and_then(|id| self.entries.iter().find(|e| &e.id == id)).is_some_and(|e| e.meta.reading || e.meta.only_read())
    }

    pub fn set_mode(&mut self, reading: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.mode_menu = false;
        cx.notify();
        // Window shortcuts also reach settings (with a parked editor) and version previews.
        // Neither shows the live page whose reading preference would be changed.
        if self.view != crate::shell::View::Doc || self.previewing(cx) { return }
        let Some(id) = self.current.clone() else { return };
        // A PDF is only read, and offers no editing (#715).
        if !reading && self.entries.iter().any(|e| e.id == id && e.meta.pdf()) { return }
        // An HTML page is only read (#438).
        if !reading && self.entries.iter().any(|e| e.id == id && e.meta.html()) { self.show_toast_kind(ToastKind::Info, crate::l10n::tr("HTML 文件只能阅读", "HTML files are read-only"), cx); return }
        // 锁定: read-only until unlocked (lock_ui.rs)
        if !reading && crate::lock_ui::refuse(&self.store, &id, self.window, cx) { return }
        if self.reading() == reading {
            return;
        }
        // Ctrl+Alt+V bypasses the editor action guard. Never flush the primary
        // caret's temporary preedit along with an earlier unsaved change.
        if reading && let Some(ed) = &self.editor {
            ed.update(cx, |e, cx| if e.restore_multi_ime() { cx.notify(); });
        }
        // The snapshot reading mode keeps must be what is on disk.
        if !self.save_before(cx, move |w, window, cx| w.set_mode(reading, window, cx)) {
            return;
        }
        if let Some(e) = self.entries.edit().iter_mut().find(|e| e.id == id) {
            e.meta.reading = reading;
        }
        let _ = self.store.update_meta(&id, |m| m.reading = reading);
        if let Some(ed) = &self.editor {
            ed.update(cx, |e, cx| { let locked = e.locked; e.set_read_only(reading || locked, cx) });
            if !self.search_open { let f = ed.read(cx).focus.clone(); window.focus(&f, cx); }
        }
        self.show_toast_kind(ToastKind::Info, if reading { crate::l10n::text("已切换为阅读模式") } else { crate::l10n::text("已切换为编辑模式") }, cx);
    }

    pub fn set_info_row(&mut self, info: crate::store::InfoRow) {
        let Some(id) = self.current.clone() else { return };
        if let Some(e) = self.entries.edit().iter_mut().find(|e| e.id == id) {
            e.meta.info = info;
        }
        let _ = self.store.update_meta(&id, |m| m.info = info);
    }

    /// The open page is locked, itself or by a folder it is in.
    pub(crate) fn current_locked(&self) -> bool { self.current.as_deref().is_some_and(|id| self.store.lock_of(id).is_some()) }

    /// 锁定 / 解锁 `id`. The open page's edits are written first: what is locked is what is on disk.
    pub(crate) fn set_locked(&mut self, id: &str, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.row_menu = None;
        self.doc_menu = false;
        self.doc_sub = None;
        self.phone.drop_held();
        let later = id.to_string();
        if on && self.current.is_some() && !self.save_before(cx, move |w, window, cx| w.set_locked(&later, on, window, cx)) { return }
        match self.store.set_locked(id, on) {
            Ok(()) => {
                if let Some(e) = self.entries.edit().iter_mut().find(|e| e.id == id) { e.meta.locked = on; }
                self.follow_lock(cx);
                crate::platform::haptic(crate::platform::Haptic::Selection);
                self.show_toast(if on { crate::l10n::tr("已锁定", "Locked") } else { crate::l10n::tr("已解锁", "Unlocked") }, cx);
            }
            Err(e) => self.show_toast_kind(ToastKind::Error, &crate::lock_ui::message(&e).unwrap_or_else(|| crate::l10n::diagnostic(&e.to_string())), cx),
        }
        let _ = window;
        cx.notify();
    }

    pub(crate) fn follow_page_meta(&mut self, old: Option<&crate::store::Meta>, cx: &mut Context<Self>) {
        if self.previewing(cx) { return }
        let (Some(id), Some(ed)) = (&self.current, &self.editor) else { return };
        let Some(m) = self.entries.iter().find(|e| e.id == *id).map(|e| &e.meta) else { return };
        let changed = old.is_some_and(|o| o.folds != m.folds || o.table_widths != m.table_widths || o.table_nowrap != m.table_nowrap
            || o.table_merges != m.table_merges || o.table_merge_keys != m.table_merge_keys || o.wraps != m.wraps || o.unwraps != m.unwraps || o.code_captions != m.code_captions);
        ed.update(cx, |e, cx| {
            e.page_width = m.width;
            e.cat_pinned = !m.catalogue_closed;
            e.info = m.info;
            if !e.board_file && !e.table_file { e.set_read_only(e.locked || m.reading || m.html(), cx); }
            if changed && m.markdown && !self.unsaved && let Ok(doc) = self.store.load(id) && doc.plain_text() == e.core.doc.plain_text() {
                let mut core = e.core.clone();
                core.doc = doc;
                e.receive_markdown(&core, cx);
            }
            cx.notify();
        });
        self.follow_lock(cx);
        self.sync_links(cx);
    }

    /// The open page as its lock says: read-only while locked (its board in view mode, its table
    /// taking no edits), as its mode says once unlocked.
    pub(crate) fn follow_lock(&mut self, cx: &mut Context<Self>) {
        let locked = self.current_locked();
        let reading = self.current.as_deref().and_then(|id| self.entries.iter().find(|e| e.id == id)).is_some_and(|e| e.meta.reading || e.meta.only_read());
        if let Some(ed) = &self.editor && ed.read(cx).locked != locked { ed.update(cx, |e, cx| e.set_locked(locked, reading, cx)); }
    }
}

impl Workspace {
    // The header's 「…」 (`docmenu`): drawn by the feature from what the window holds, its rows asking here.
    pub(crate) fn close_doc_menu(&mut self, cx: &mut Context<Self>) {
        self.doc_menu = false;
        self.doc_sub = None;
        cx.notify();
    }

    /// 下载为 › PNG / SVG… (the board's image export dialog) or Excalidraw (its 另存为…), for the open board.
    fn board_files(&mut self, scene: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_doc_menu(cx);
        let Some(view) = self.editor.as_ref().and_then(|e| e.read(cx).board_view()) else { return };
        view.update(cx, |v, cx| if scene { crate::board::chrome::export::save_scene(v, window, cx) } else { crate::board::chrome::export::open(v, window, cx) });
        cx.notify();
    }

    pub fn set_page_width(&mut self, width: PageWidth, cx: &mut Context<Self>) {
        let Some(id) = self.current.clone() else { return };
        if let Some(e) = self.entries.edit().iter_mut().find(|e| e.id == id) {
            e.meta.width = Some(width);
        }
        let _ = self.store.set_width(&id, width);
        if let Some(ed) = &self.editor {
            ed.update(cx, |e, cx| {
                e.page_width = Some(width);
                cx.notify();
            });
        }
        cx.notify();
    }

    /// 查找和替换 (also ⌘F / ⌘⇧H).
    pub fn find_in_doc(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_doc_menu(cx);
        // the document's text is hidden under an open board
        if self.editor.as_ref().is_some_and(|e| e.read(cx).board_open()) { return; }
        if let Some(ed) = &self.editor {
            ed.update(cx, |e, cx| e.open_find(replace, window, cx));
        }
    }

    pub(crate) fn render_doc_menu(&self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if !self.doc_menu { return vec![]; }
        let Some(id) = self.current.clone() else { return vec![] };
        let entry = self.entries.iter().find(|e| e.id == id);
        let page = self.editor.as_ref().map_or(Page::Doc, |e| { let e = e.read(cx); if e.pdf_file.is_some() { Page::Pdf } else if e.code_file.is_some() { Page::Code } else if e.table_file { Page::Table } else if e.board_file { Page::BoardFile } else if e.board_open() { Page::Board } else { Page::Doc } });
        let shown = Shown {
            title: entry.map(|e| crate::l10n::display_title(&e.title).to_string()).unwrap_or_default().into(),
            pinned: entry.is_some_and(|e| e.meta.pinned),
            width: entry.and_then(|e| e.meta.width).unwrap_or_else(crate::prefs::page_width),
            refs_shown: !entry.is_some_and(|e| e.meta.refs_hidden),
            read_only_file: entry.is_some_and(|e| e.meta.read_only_file()),
            takes_children: self.takes_children(&id),
            no_comments: self.editor.as_ref().is_some_and(|e| e.read(cx).no_comments),
            reading: self.reading(),
            on_top: self.on_top,
            focus: self.focus_mode.switch(),
            sub: self.doc_sub,
            sub_bounds: self.doc_sub_bounds.clone(),
            more: self.more_btn_bounds.get(),
            store: self.store.clone(),
            window: self.window,
            page,
            id,
        };
        let ws = cx.entity().downgrade();
        let to: crate::docmenu::OnAct = std::rc::Rc::new(move |a, window, cx| { let _ = ws.update(cx, |w, cx| w.doc_act(a, window, cx)); });
        if crate::theme::compact(f32::from(window.viewport_size().width)) {
            let title = shown.title.clone();
            return vec![crate::settings::phone_sheet("doc-sheet", title, false, crate::docmenu::sheet(&shown, &to), |w, _, cx| w.close_doc_menu(cx), window, cx)];
        }
        crate::docmenu::menu(&shown, &to)
    }

    /// What a row of the 「…」 asks.
    fn doc_act(&mut self, a: Act, window: &mut Window, cx: &mut Context<Self>) {
        match a {
            Act::Close => self.close_doc_menu(cx),
            Act::Sub(s) => if self.doc_sub != s { self.doc_sub = s; cx.notify(); },
            Act::Read(on) => self.set_mode(on, window, cx),
            Act::FocusSwitch => { self.close_doc_menu(cx); self.focus_switch(cx) }
            Act::Refs(on) => self.ask_refs(on, cx),
            Act::Mark => { self.close_doc_menu(cx); if let Some(e) = self.editor.clone() { e.update(cx, |e, cx| e.mark_place(cx)) } }
            Act::OnTop(on) => self.set_on_top(on, window, cx),
            Act::Find => self.find_in_doc(false, window, cx),
            Act::Move(id) => { self.close_doc_menu(cx); self.open_move(vec![id], window, cx); }
            Act::Pin(id) => { self.toggle_pin(&id, cx); self.close_doc_menu(cx); }
            // locked through its folder: says so, and unlocks that
            Act::Lock(id) => {
                self.close_doc_menu(cx);
                match self.store.lock_of(&id) { None => self.set_locked(&id, true, window, cx), Some(crate::store::LockedBy::Own) => self.set_locked(&id, false, window, cx), Some(_) => { crate::lock_ui::refuse(&self.store, &id, self.window, cx); } }
            }
            Act::Child(id) => { self.close_doc_menu(cx); self.new_child(&id, window, cx); }
            // as the sidebar row's: from a main window a window of its own, sized and with the sidebar as
            // this one; from a document's own window, the window showing it comes forward (`show_document`)
            Act::Window(id) => {
                self.close_doc_menu(cx);
                let (opener, main) = (self.opener(window), self.frame == crate::quick_note::Frame::Main);
                cx.defer(move |cx| if main { crate::app::quick_note::open_document(Some(id), opener, cx) } else { crate::app::quick_note::show_document(id, None, cx) });
            }
            Act::Copy(id) => self.duplicate_doc(&id, window, cx),
            // 存为模板 (#603): a copy in the top-level folder's templates folder, for 新建 › 从模板新建
            Act::Template(id) => { self.close_doc_menu(cx); self.row_menu = None; crate::templates::save_as(&self.store, &id, self.window, cx) }
            Act::UploadPictures => {
                self.close_doc_menu(cx);
                #[cfg(not(any(mobile, target_family = "wasm")))]
                if let Some(ed) = self.editor.clone() {
                    ed.update(cx, |e, cx| e.upload_pictures(None, window, cx));
                }
            }
            Act::CopyMd => {
                self.close_doc_menu(cx);
                if let Some(ed) = self.editor.clone() {
                    ed.update(cx, |e, cx| e.copy_markdown(cx));
                    self.show_toast(crate::l10n::text("已复制为 Markdown"), cx);
                }
            }
            Act::CopyPath { id, rel } => { self.close_doc_menu(cx); crate::copy_path::copy(&id, rel, window, cx); }
            Act::Print(id) => { self.close_menus(); let d = self.print_page_now(&id, cx); crate::export::print(d, window, cx) }
            Act::Pdf(id) => { self.close_menus(); cx.notify(); let d = self.print_page_now(&id, cx); crate::export::pdf(d, window, cx) }
            Act::ExportMd(id) => self.open_export_md(&id, window, cx),
            Act::BoardFiles(scene) => self.board_files(scene, window, cx),
            Act::IndentAll => {
                self.close_doc_menu(cx);
                if let Some(ed) = self.editor.clone() { ed.update(cx, |e, cx| e.indent_all_paragraphs(window, cx)); }
            }
            Act::Info => self.open_doc_info(window, cx),
            Act::History => { self.close_doc_menu(cx); if let Some(id) = self.current.clone() { self.open_history(&id, window, cx) } }
            Act::PageComment => {
                self.close_doc_menu(cx);
                if let Some(ed) = self.editor.clone() { ed.update(cx, |e, cx| e.start_page_comment(window, cx)); }
            }
            Act::Comments => {
                self.close_doc_menu(cx);
                if let Some(ed) = self.editor.clone() { ed.update(cx, |e, cx| e.toggle_history(cx)); }
            }
            Act::Delete(id) => self.ask_delete(&id, window, cx),
            Act::Shortcuts => { self.close_doc_menu(cx); self.shortcuts = true; cx.notify(); }
            Act::Settings => { self.close_doc_menu(cx); self.show_view(crate::shell::View::Settings, cx); }
            Act::Width(w) => self.set_page_width(w, cx),
        }
    }
}
