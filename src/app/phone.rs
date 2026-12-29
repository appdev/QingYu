//! A phone's folder pages from the window's side: the gestures, the drawer and the drawing are the
//! phone's (`phone`, `phone_nav`); the window gives it the page's rows and the folder page's cards
//! and does what its controls ask.
use super::Workspace;
use crate::l10n::display_title;
use crate::shell::RowMenu;
use std::rc::Rc;
use crate::theme;
use gpui::{prelude::FluentBuilder, *};

impl Workspace {
    pub(crate) fn phone(&self, window: &Window) -> bool { theme::compact(f32::from(window.viewport_size().width)) }

    /// A phone's page was drawn last frame: its cards' long presses are menus first.
    pub(crate) fn phone_paged(&self) -> bool { self.phone.paged }

    /// A phone's cards scroll in its column: a carried card scrolls that (`folder_card.rs`).
    pub(crate) fn phone_grid_scroll(&self) -> Option<ScrollHandle> { self.phone.paged.then(|| self.phone.scroll.clone()) }

    /// How far the drawer is out, of its width `w`.
    pub(crate) fn drawer_out(&self, w: f32) -> f32 { self.phone.drawer_out(w, self.sidebar_open) }

    /// ☰ and the scrim: the drawer slides out or back rather than appearing.
    pub(crate) fn slide_drawer(&mut self, open: bool, window: &Window, cx: &mut Context<Self>) {
        let w = self.sidebar_w(window);
        self.phone.slide_drawer(open, w, &mut self.sidebar_open);
        cx.notify();
    }

    /// How far a row is pulled over its actions (`Phone::swiped`).
    pub(crate) fn swiped(&self, id: &str, drawer: bool) -> f32 { self.phone.swiped(id, drawer) }

    /// Each frame: a let-go row settles; the drawer's goes with the drawer.
    pub(crate) fn phone_tick(&mut self, window: &mut Window) { self.phone.tick(&mut self.sidebar_open, window) }

    /// The window has the list: 批量管理, a rename.
    fn phone_busy(&self, cx: &App) -> bool { self.batch.read(cx).on() || self.rename.is_some() }

    fn phone_actions_of(&self) -> impl Fn(&str) -> &'static [crate::phone::Action] + '_ {
        |id| self.entries.iter().find(|e| e.id == id).map_or(&[][..], crate::phone::actions)
    }

    fn close_swipe(&mut self, cx: &mut Context<Self>) { if self.phone.close_swipe() { cx.notify(); } }

    fn phone_act(&mut self, id: &str, a: crate::phone::Action, window: &mut Window, cx: &mut Context<Self>) {
        self.close_swipe(cx);
        let doc = self.note_or(id);
        match a {
            crate::phone::Action::Pin => self.toggle_pin(&doc, cx),
            crate::phone::Action::Delete => self.ask_delete(id, window, cx),
        }
    }

    /// A row's pan (`Phone::pan`); a full swipe deletes.
    fn phone_pan(&mut self, ev: &ScrollEvent, row: Option<(String, f32)>, drawer: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let busy = self.phone_busy(cx);
        let mut phone = std::mem::take(&mut self.phone);
        let pan = phone.pan(ev, row, drawer, busy, self.phone_actions_of());
        self.phone = phone;
        if let Some(id) = pan.delete { self.phone_act(&id, crate::phone::Action::Delete, window, cx); }
        cx.notify();
        pan.taken
    }

    /// The listener for the drawer's pans (`Phone::drawer_pan`): on a top-level folder's page
    /// (`page`), the content under the bar; over the open drawer, all of it but rows swiped for their actions.
    pub(crate) fn drawer_gesture(&self, page: bool, cx: &mut Context<Self>) -> AnyElement {
        let ws = cx.entity();
        canvas(|b, _, _| b, move |_, b, window, _| {
            window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture { return }
                if ev.touch_phase == TouchPhase::Started {
                    if !b.contains(&ev.position) { return }
                    // Android's gesture navigation keeps the screen's edges for its back swipe
                    let edge = window.insets().gestures;
                    if page && (f32::from(ev.position.x) < f32::from(edge.left) || f32::from(ev.position.x) > f32::from(b.right() - edge.right)) { return }
                }
                let taken = ws.update(cx, |w, cx| {
                    if ev.source != ScrollSource::Touch || !w.drawer(window) { return false }
                    let (width, busy) = (w.sidebar_w(window), w.phone_busy(cx));
                    let taken = w.phone.drawer_pan(ev, page, width, &mut w.sidebar_open, busy);
                    if taken { cx.notify(); }
                    taken
                });
                if taken { cx.stop_propagation(); }
            });
        }).absolute().inset_0().into_any_element()
    }

    /// A drawer row's sideways pan (the row's own listener: the tree has no one column of rows).
    pub(crate) fn drawer_row_swipe(&self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let (id, ws) = (id.to_string(), cx.entity());
        canvas(|b, window, _| (window.insert_hitbox(b, HitboxBehavior::Normal), b), move |_, (hitbox, b), window, _| {
            window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture { return }
                let on = hitbox.is_hovered(window);
                let taken = ws.update(cx, |w, cx| match ev.touch_phase {
                    TouchPhase::Started if on => w.phone_pan(ev, Some((id.clone(), f32::from(b.size.width))), true, window, cx),
                    TouchPhase::Started => false,
                    _ if w.phone.swipe.as_ref().is_some_and(|s| s.drawer && s.id == id) => w.phone_pan(ev, None, true, window, cx),
                    _ => false,
                });
                if taken { cx.stop_propagation(); }
            });
        }).absolute().inset_0().into_any_element()
    }

    /// The actions behind a pulled row (`phone::swipe_strip`).
    pub(crate) fn swipe_strip(&self, e: &crate::store::Entry, x: f32, ends: (bool, bool), cx: &mut Context<Self>) -> Div {
        let full = self.phone.swipe.as_ref().map_or(f32::MAX, |s| s.full);
        let ws = cx.entity();
        crate::phone::swipe_strip(e, x, full, ends, Rc::new(move |id, a, window, cx| ws.update(cx, |w, cx| w.phone_act(id, a, window, cx))))
    }

    /// A long press on a drawer row: its menu, as on a list's row. The finger still
    /// down and moving carries the row instead (`held_moved`).
    pub(crate) fn hold_drawer_row(&mut self, id: &str, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.close_swipe(cx);
        crate::platform::haptic(crate::platform::Haptic::Medium);
        self.row_menu = None;
        self.phone.hold(id, Some(at), false);
        cx.notify();
    }

    /// The same for a document's card on a phone's page.
    /// `at`: where the finger is, to carry the card when it moves on (None: the menu only).
    pub(crate) fn hold_card(&mut self, id: &str, at: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        crate::platform::haptic(crate::platform::Haptic::Medium);
        self.row_menu = None;
        self.phone.hold(id, at, true);
        cx.notify();
    }

    /// The rest of that long press (`Phone::held_moved`).
    pub(crate) fn held_moved(&mut self, ev: &LongPressEvent, cx: &mut Context<Self>) -> Result<String, bool> {
        let r = self.phone.held_moved(ev);
        if r.is_ok() { cx.notify(); }
        r
    }

    /// A long press on a list row: it lifts over its menu; moving on, the finger carries it.
    /// Returns whether the press was a row's.
    fn phone_hold(&mut self, at: Point<Pixels>, window: &Window, cx: &mut Context<Self>) -> bool {
        if self.batch.read(cx).on() { return false }
        let Some(id) = self.phone.row_at(at) else { return false };
        let Some(e) = self.entries.iter().find(|e| e.id == id).cloned() else { return false };
        self.close_swipe(cx);
        crate::platform::haptic(crate::platform::Haptic::Medium);
        // Rows with menus of their own (a top-level folder, a file outside the library): that menu, at the finger.
        if crate::shared_store::top_of_row(&e.id).is_some() || e.meta.local() {
            self.row_menu = Some(self.row_menu_at(id, at, false, window));
        } else {
            // The finger moving on carries the row, as a card's (`folder_card.rs`).
            self.phone.hold(&id, Some(at), true);
        }
        cx.notify();
        true
    }

    /// The rest of a long press that opened a menu with the finger still down.
    fn held_follow(&mut self, ev: &LongPressEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.phone.held.as_ref().is_some_and(|h| h.card) { return self.on_row_long_press(ev, window, cx) }
        if let Ok(id) = self.held_moved(ev, cx) { self.lift_card(&id, ev.position, cx); }
    }

    /// The listeners a list hangs on its column: sideways pans and long presses, taken before the rows see them.
    fn phone_gestures(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let ws = cx.entity();
        canvas(|b, window, _| window.insert_hitbox(b, HitboxBehavior::Normal), move |_, hitbox, window, _| {
            let (w1, h1) = (ws.clone(), hitbox.clone());
            window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture { return }
                if ev.touch_phase == TouchPhase::Started && !h1.is_hovered(window) { return }
                let vw = f32::from(window.viewport_size().width);
                if w1.update(cx, |w, cx| { let row = w.phone.row_at(ev.position).map(|id| (id, vw)); w.phone_pan(ev, row, false, window, cx) }) { cx.stop_propagation(); }
            });
            window.on_mouse_event(move |ev: &LongPressEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || ev.phase != TouchPhase::Started || !hitbox.is_hovered(window) { return }
                if ws.update(cx, |w, cx| w.phone_hold(ev.position, window, cx)) { window.prevent_default(); cx.stop_propagation(); }
            });
        }).absolute().inset_0()
    }

    /// A list row on a phone's page (`Phone::row`), or its gap while it is carried.
    /// `ends`: the group's first and last row.
    fn phone_row(&self, e: &crate::store::Entry, ends: (bool, bool), cx: &mut Context<Self>) -> AnyElement {
        let aim = self.record_card(&e.id, cx).into_any_element();
        if self.card_dragging(&e.id, cx) { return self.phone.row_gap(&e.id, ends, aim) }
        let n = self.entries.iter().filter(|c| c.meta.parent.as_deref() == Some(e.id.as_str())).count();
        let x = self.swiped(&e.id, false);
        let strip = (x > 0.).then(|| self.swipe_strip(e, x, ends, cx));
        let (id, open) = (e.id.clone(), self.phone.swipe.is_some());
        let check = self.batch.read(cx).card_check(e);
        // An open row's tap closes it; otherwise it opens the page, or in 批量管理 checks the row.
        self.phone.row(e, crate::phone::row_aux(e, n), ends, self.card_drop_over(&e.id, cx), check, aim, strip,
            cx.listener(move |w, _, window, cx| if open { w.close_swipe(cx) } else { w.card_click(&id, window, cx) }))
    }

    /// A folder's page: iOS 26 glass bar, grouped rows or cards, and bottom search capsule + 新建.
    /// 批量管理 is the same page, scrolled where it was: checkboxes on what it lists, 全选 · the count ·
    /// 完成 in the bar, and what acts on the checked in the search's place.
    pub(crate) fn render_phone_list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        use crate::design::mobile::{self, GlassButton, ListGroup, SearchPill, tone};
        use crate::platform::{Haptic, haptic};
        const TOP_GAP: f32 = 10.;
        let insets = window.insets();
        let (top, bottom) = (f32::from(insets.safe_area.top), f32::from(insets.safe_area.bottom));
        let (left, right) = if cfg!(mobile) { (f32::from(insets.safe_area.left).max(0.), f32::from(insets.safe_area.right).max(0.)) } else { (0., 0.) };
        let (vw, vh) = ((f32::from(window.viewport_size().width) - left - right).max(0.), f32::from(window.viewport_size().height));
        let head = mobile::bar_room(top);
        let fid = self.folder_current.clone().unwrap_or_default();
        // 移动端根文档库不可重命名，统一显示「文档库」而非磁盘目录名
        let title = if cfg!(mobile) && crate::shared_store::top_of_row(&fid).is_some() {
            crate::l10n::tr("文档库", "Documents").to_string()
        } else {
            self.entries.iter().find(|e| e.id == fid).map(|e| display_title(&e.title)).unwrap_or_else(|| crate::l10n::tr("文件夹", "Folder").to_string())
        };
        let root = crate::phone_nav::at_root(&crate::phone_nav::Place::Folder(fid.clone()));
        let entries = self.level_entries(Some(&fid), cx);
        // A top-level folder's page puts its pinned pages first, wherever in it they live, in the
        // drawer's 置顶 order (#645: they showed only in the drawer).
        let entries: Rc<Vec<crate::store::Entry>> = if root {
            let pins: Vec<crate::store::Entry> = fdl_core::pins::sorted(self.entries.iter()).into_iter()
                .filter(|e| e.id != fid && (e.meta.parent.as_deref() == Some(fid.as_str()) || self.ancestors(&e.id).iter().any(|a| a.id == fid))).cloned().collect();
            if pins.is_empty() { entries } else {
                let first: std::collections::HashSet<String> = pins.iter().map(|e| e.id.clone()).collect();
                Rc::new(pins.into_iter().chain(entries.iter().filter(|e| !first.contains(&e.id)).cloned()).collect())
            }
        } else { entries };
        let (y, _shown) = self.phone.begin_page(&fid, window);
        let n = entries.len();
        let count = crate::localized_count!(n, "{} 项", "{} item", "{} items", n);
        #[cfg(any(not(target_family = "wasm"), feature = "web-library"))]
        let top_sub = {
            let v = crate::qingyu::QingYu::view(cx);
            let top_key = self.entries.iter().find(|e| e.id == fid).map(|e| e.top.as_str()).unwrap_or("");
            if v.folder.as_ref().is_some_and(|f| f.key == top_key)
                && matches!(v.sync, crate::qingyu::SyncPhase::Syncing)
                && let Some((done, total)) = v.progress
                && total > 0
            {
                format!("{} {done}/{total}", crate::l10n::tr("同步中", "Syncing"))
            } else {
                count.clone()
            }
        };
        #[cfg(not(any(not(target_family = "wasm"), feature = "web-library")))]
        let top_sub = count.clone();
        let mut column = div().id("phone-page-rows").relative().flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.phone.scroll)
            .on_scroll(cx.listener(|w, ev: &ScrollEvent, _, cx| { w.phone.scrolled(ev); cx.notify(); }))
            .child(div().h(px(head + TOP_GAP)).flex_none());
        if entries.is_empty() {
            column = column.child(div().h(px(vh - head - TOP_GAP - mobile::dock_room(bottom))).flex().child(crate::trash::empty_state("illus/empty-list.svg", crate::l10n::tr("这个文件夹还是空的", "This folder is empty"))));
        }
        let (rows, rows_h) = if self.phone_list(cx) {
            let mut rows = ListGroup::new("phone-rows").relative().child(self.phone_gestures(cx));
            for (i, e) in entries.iter().enumerate() { rows = rows.child(self.phone_row(e, (i == 0, i + 1 == n), cx)); }
            (rows.into_any_element(), n as f32 * crate::phone::row_h())
        } else {
            self.folder_page.read(cx).thumb_deferred.set(true);
            let cards = crate::phone::cards(&entries, y, vh - head, vw, |e, col_w, card_h| if e.meta.folder.is_some() && e.note.is_none() {
                self.render_folder_card(e, col_w, card_h, window, cx).into_any_element()
            } else {
                self.render_doc_card(e, card_h, cx).into_any_element()
            });
            self.folder_page.read(cx).thumb_deferred.set(false);
            (cards.0.into_any_element(), cards.1)
        };
        self.pump_thumbs(cx);
        let fill = (vh - head - TOP_GAP - rows_h).max(mobile::dock_room(bottom));
        column = column.child(rows).child(div().h(px(fill)).flex_none());
        // A top-level folder's page is the root: on mobile, top-left opens Settings directly (no sidebar drawer).
        let lead = match self.back_button(cx) {
            Some(back) if !root => back,
            _ if cfg!(mobile) => GlassButton::new("open-settings", "settings-gear")
                .on_click(cx.listener(|w, _, _, cx| { haptic(Haptic::Light); w.show_view(crate::shell::View::Settings, cx); })).into_any_element(),
            _ => GlassButton::new("open-sidebar", crate::sidebar::toggle_glyph(false))
                .on_click(cx.listener(|w, _, window, cx| w.slide_drawer(true, window, cx))).into_any_element(),
        };
        #[cfg_attr(not(any(not(target_family = "wasm"), feature = "web-library")), allow(unused_mut))]
        let mut trail = self.phone_bar_buttons(&fid, cx);
        #[cfg(any(not(target_family = "wasm"), feature = "web-library"))]
        {
            let top_key = self.entries.iter().find(|e| e.id == fid).map(|e| e.top.clone()).unwrap_or_default();
            if let Some(mark) = self.qingyu_mark(&top_key, 36., cx) { trail.insert(0, mark); }
        }
        let pull = (root && !cfg!(mobile)).then(|| self.drawer_gesture(true, cx));
        let picked = self.batch.read(cx).ids.clone().map(|sel| {
            let ids: Vec<String> = entries.iter().filter(|e| self.batch.read(cx).accepts(e)).map(|e| e.id.clone()).collect();
            let all = !ids.is_empty() && ids.iter().all(|id| sel.contains(id));
            (sel.len(), all, ids, self.header_to(&fid, cx))
        });
        let parent = Some(fid);
        let search = SearchPill::new("phone-search", crate::l10n::tr("搜索", "Search"))
            .on_click(cx.listener(|w, _, window, cx| w.open_search(window, cx)));
        let compose = GlassButton::new("phone-new", "plus").sized(mobile::DOCK_H).relative().selected(self.create.read(cx).open.is_some())
            .hit_slop(if cfg!(mobile) { Edges { top: 8., right: 16., bottom: 10., left: 6. } } else { Edges::default() })
            .child(self.folder_page.read(cx).track("phone-new"))
            .on_click(cx.listener(move |w, ev: &ClickEvent, window, cx| {
                haptic(Haptic::Light);
                let pos = w.folder_page.read(cx).anchor("phone-new").map_or(ev.position(), |b| point(b.right(), b.top() - px(8.)));
                w.set_create_menu(if w.create.read(cx).open.is_some() { None } else { Some((parent.clone(), pos, "phone-new".into())) }, window, cx);
            }));
        let (bar, foot) = match picked {
            Some((n, all, ids, to)) => (crate::phone::batch_bar(n, all, ids, &to), mobile::dock(crate::phone::batch_actions(n, &to), None, bottom)),
            None => (trail.into_iter().fold(mobile::TopBar::new(title).subtitle(top_sub).lead(lead), |b, t| b.trail(t)), mobile::dock(search, Some(compose.into_any_element()), bottom)),
        };
        let scroll = self.phone.scroll.clone();
        mobile::page(tone::grouped(), top, bar, &scroll, div().relative().flex_1().min_h_0().flex().flex_col().children(pull).child(column))
            .when(!self.sidebar_open && !self.scrim_open(cx), |d| d.child(foot))
            .into_any_element()
    }

    /// The bar's right end, one glass capsule: 显示 (view and sort) and the folder's "…" (批量管理
    /// first). 搜索 and 新建 are at the foot, under the thumb.
    fn phone_bar_buttons(&self, folder: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        use crate::design::mobile::{GlassGroup, GlassItem};
        use crate::folder_page::header::TB_MORE;
        let view_open = self.folder_page.read(cx).view_menu;
        let ws_view = cx.entity();
        let display = GlassItem::new("page-view", if self.phone_list(cx) { "view-list" } else { "view-grid" }).relative().selected(view_open)
            .child(self.folder_page.read(cx).track("page-view"))
            .on_tap(move |_, cx| {
                ws_view.update(cx, |w, cx| {
                    w.folder_page.update(cx, |p, _| { p.view_menu = !view_open; p.sort_sub = false; });
                    w.row_menu = None;
                    cx.notify();
                });
            });
        let (id, open) = (folder.to_string(), self.row_menu.as_ref().is_some_and(|m| m.from.as_deref() == Some(TB_MORE)));
        let ws_more = cx.entity();
        let more = GlassItem::new("tb-more", "ellipsis").relative().selected(open).child(self.folder_page.read(cx).track("tb-more"))
            .on_tap(move |_, cx| {
                ws_more.update(cx, |w, cx| {
                    w.folder_page.update(cx, |p, _| { p.view_menu = false; p.sort_sub = false; });
                    let Some(b) = w.folder_page.read(cx).anchor("tb-more") else { return };
                    let (pos, corner) = crate::design::hang(b, crate::design::Align::End, None);
                    w.row_menu = (!open).then(|| RowMenu { id: id.clone(), pos, corner, sub: false, more: false, batch: false, from: Some(TB_MORE.into()) });
                    cx.notify();
                });
            });
        vec![GlassGroup::new("phone-bar-actions").child(display).child(more).into_any_element()]
    }

    /// A dialog over the page (its scrim): 恢复码, 登录, 确认, 移动, 导出, 导入, 文档信息, 头像, 搜索.
    fn scrim_open(&self, cx: &App) -> bool {
        self.confirm.is_some() || self.move_dlg.is_some()
            || self.export_md.is_some() || self.import_apps.is_some() || self.doc_info.is_some() || self.settings.read(cx).avatar_crop.is_some() || self.search_open
    }

    /// The long-pressed row over a dimmed page (`Phone::held_layer`): the page's first screen in
    /// miniature (a folder: its row), and its menu underneath, each row of it the window's to do.
    pub(crate) fn render_phone_held(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::design::{MenuItem, MenuSeparator};
        let held = self.phone.held.as_ref()?;
        // A drawer row's press, the finger still down: its movement is the row's (`sidebar_drag.rs`).
        let follow = held.press.is_some().then(|| { let ws = cx.entity(); canvas(|_, _, _| {}, move |_, _, window, _| {
            window.on_mouse_event(move |ev: &LongPressEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && ev.phase != TouchPhase::Started { ws.update(cx, |w, cx| w.held_follow(ev, window, cx)); }
            });
        }).absolute().size_0().into_any_element() });
        let Some(e) = self.entries.iter().find(|e| e.id == held.id).cloned() else { self.phone.held = None; return None };
        let folder = e.meta.folder.is_some() && e.note.is_none();
        let doc = self.note_or(&e.id);
        let pinned = self.entries.iter().find(|x| x.id == doc).is_some_and(|x| x.meta.pinned);
        let item = |id: &'static str, glyph: &'static str, label: &'static str| MenuItem::new(id).icon(glyph).label(label);
        let done = |f: fn(&mut Workspace, &str, &mut Window, &mut Context<Workspace>), id: &str| {
            let id = id.to_string();
            cx.listener(move |w: &mut Workspace, _: &ClickEvent, window, cx| { w.phone.held = None; f(w, &id, window, cx); cx.notify(); })
        };
        let mut rows: Vec<AnyElement> = vec![];
        rows.push(item("ph-pin", if pinned { "pin-off" } else { "pin" }, if pinned { crate::l10n::text("从“置顶”移除") } else { crate::l10n::text("添加到“置顶”") })
            .on_click(done(|w, id, _, cx| w.toggle_pin(id, cx), &doc)).into_any_element());
        rows.push(crate::lock_ui::lock_row("ph-lock", &e.id, &self.store, self.window).into_any_element());
        rows.push(MenuSeparator::new().into_any_element());
        if !folder {
            rows.push(item("ph-copy", "copy", crate::l10n::text("创建副本")).on_click(done(|w, id, window, cx| w.duplicate_doc(id, window, cx), &doc)).into_any_element());
        }
        if crate::templates::can_save_as(&self.entries, &e.id) {
            rows.push(item("ph-template", "template", crate::l10n::tr("存为模板", "Save as Template")).on_click(done(|w, id, _, cx| { w.close_doc_menu(cx); w.row_menu = None; crate::templates::save_as(&w.store, id, w.window, cx) }, &e.id)).into_any_element());
        }
        rows.push(item("ph-move", "folder-input", crate::l10n::text("移动到")).on_click(done(|w, id, window, cx| w.open_move(vec![id.to_string()], window, cx), &e.id)).into_any_element());
        rows.push(item("ph-rename", "pen-line", crate::l10n::text("重命名")).on_click(done(|w, id, window, cx| w.start_rename(id, window, cx), &e.id)).into_any_element());
        // 文件夹级排序, as a folder's row menu has it
        if folder { rows.push(item("ph-sort", "sort-down", crate::l10n::text("排序")).on_click(done(|w, id, _, cx| w.open_folder_sort(id, cx), &e.id)).into_any_element()); }
        rows.push(MenuSeparator::new().into_any_element());
        rows.push(item("ph-del", "bin", crate::l10n::text("删除")).destructive(true).on_click(done(|w, id, window, cx| w.ask_delete(id, window, cx), &e.id)).into_any_element());
        let n = self.entries.iter().filter(|c| c.meta.parent.as_deref() == Some(e.id.as_str())).count();
        let open = e.id.clone();
        let preview = crate::phone::held_preview(&e, n, f32::from(window.viewport_size().width), crate::phone::held_room(rows.len(), window), |r| self.thumb_page(&e, r, cx).into_any_element(),
            cx.listener(move |w, _, window, cx| { w.phone.held = None; w.open(&open, window, cx); }));
        self.phone.held_layer(preview, rows, follow, window, cx.listener(|w, _, _, cx| { cx.stop_propagation(); w.phone.held = None; cx.notify(); }))
    }

    /// A tap on the status bar: the list or the document goes back to its top.
    pub(crate) fn scroll_to_top(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.view {
            crate::shell::View::Doc => if let Some(e) = self.editor.clone() { e.update(cx, |e, cx| { e.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.) }); cx.notify(); }) },
            crate::shell::View::Folder if self.phone(window) => self.phone.to_top(),
            _ => {}
        }
        cx.notify();
    }
}
