//! 设置 › 账号 › 你的资料: the picture (picked and cut round here) and the name.
use crate::settings::view::SettingsView;
use crate::design::{color, Avatar, Button, ButtonSize, Dialog};
use crate::design::rows::row; use crate::l10n::tr;
use crate::settings::{Page, phone, phone_group_mixed, phone_sheet};
use crate::profile_ui::*;
use gpui::{prelude::FluentBuilder, *};

// GPUI has no picture picker on iOS yet (nor a file on the web): the account's, or the initial, there
const CAN_PICK: bool = !cfg!(any(target_os = "ios", target_family = "wasm"));

impl SettingsView {
    /// The account whose profile the page shows, and whether it still has to be signed in to again.
    fn cloud_profile(&self, _cx: &App) -> (Option<fdl_core::remote::qingyu::model::Profile>, bool) {
        #[cfg(any(not(target_family = "wasm"), feature = "web-library"))]
        { let v = crate::qingyu::QingYu::view(_cx); (v.profile.clone().or_else(|| v.expired.clone()), v.profile.is_none() && v.expired.is_some()) }
        #[cfg(all(target_family = "wasm", not(feature = "web-library")))]
        { (None, false) }
    }

    /// 昵称's field shows the account's name while signed in, the one kept here otherwise.
    fn sync_name_field(&self, cloud: Option<&fdl_core::remote::qingyu::model::Profile>, cx: &mut Context<Self>) {
        #[cfg(not(target_family = "wasm"))]
        let pending_name = self.profile_name_save.is_some();
        #[cfg(target_family = "wasm")]
        let pending_name = false;
        if let Some(p) = cloud {
            let target = (p.id.clone(), p.display_name.clone());
            if self.profile_name_synced.borrow().as_ref() != Some(&target) && !pending_name {
                *self.profile_name_synced.borrow_mut() = Some(target);
                self.profile_name_field.update(cx, |t, cx| t.set_text(&p.display_name, cx));
            }
        } else if self.profile_name_synced.borrow().is_some() {
            *self.profile_name_synced.borrow_mut() = None;
            let local = crate::prefs::prefs().profile_name;
            self.profile_name_field.update(cx, |t, cx| t.set_text(&local, cx));
        }
        let fallback = cloud.and_then(|p| [&p.name, &p.email].into_iter().find(|s| !s.is_empty()).cloned()).unwrap_or_else(fdl_core::comments::system_author);
        if self.profile_name_field.read(cx).placeholder().as_ref() != fallback {
            self.profile_name_field.update(cx, |t, cx| t.set_placeholder(fallback, cx));
        }
    }

    /// The name and picture the page shows: the account's (an expired one's too), else the ones here.
    fn shown_person(&self, cloud: Option<&fdl_core::remote::qingyu::model::Profile>, _cx: &App) -> (String, Option<String>) {
        #[cfg(any(not(target_family = "wasm"), feature = "web-library"))]
        if let Some(p) = cloud {
            let who = [&p.display_name, &p.name, &p.email].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_default();
            return (who, crate::qingyu::QingYu::view(_cx).avatar_path.clone());
        }
        let _ = cloud;
        (crate::profile::name(), crate::profile::picture())
    }

    /// Whether there is a picture of one's own to take away: 恢复默认 (the account's) or 移除.
    fn removable_picture(&self, cloud: Option<&fdl_core::remote::qingyu::model::Profile>) -> Option<&'static str> {
        match cloud {
            Some(p) => p.custom_avatar.then(|| tr("恢复默认", "Reset")),
            None => crate::profile::own_picture().map(|_| tr("移除", "Remove")),
        }
    }

    /// A phone's settings list starts with who is signed in, or 登录轻羽账号.
    pub(crate) fn account_entry(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::design::mobile::{ListGroup, tone, GROUP_R, ROW_PX};
        let t = crate::platform::text;
        let (cloud, expired) = self.cloud_profile(cx);
        #[cfg(target_family = "wasm")]
        let account = crate::web::server_library();
        #[cfg(not(target_family = "wasm"))]
        let account = true;
        let signed_out = account && cloud.is_none();
        let (who, picture) = self.shown_person(cloud.as_ref(), cx);
        let sub = cloud.as_ref().and_then(|p| if expired { Some(tr("登录已过期", "Session expired").to_string()) } else { (p.email != who && !p.email.is_empty()).then(|| p.email.clone()) });
        let face = if signed_out {
            div().size(px(48.)).flex_none().rounded_full().bg(color::muted()).flex().items_center().justify_center().child(crate::design::icon("ft-person", 24., tone::title())).into_any_element()
        } else { Avatar::new(&who).tinted(&who).picture(picture).sized(48.).into_any_element() };
        let title = if signed_out { tr("登录轻羽账号", "Sign in to QingYu").to_string() } else { who };
        ListGroup::new("settings-index-account").child(div().id("settings-index-account-row").w_full().px(px(ROW_PX)).py(px(14.)).flex().items_center().gap(px(14.))
            .rounded(px(GROUP_R)).cursor_pointer().active(|s| s.bg(tone::pressed()))
            .child(face)
            .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.))
                .child(div().text_size(px(t(17.))).line_height(px(t(22.))).font_weight(FontWeight::SEMIBOLD).text_color(tone::title()).truncate().child(title))
                .when_some(sub, |d, s| d.child(div().text_size(px(t(15.))).line_height(px(t(20.))).text_color(tone::caption()).truncate().child(s))))
            .child(crate::design::icon("chevron-right", 16., tone::chevron()).flex_none())
            .children(crate::devtools::anchor_probe("settings-index-account"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(crate::settings::view::SettingsAsk::Open(Page::Account))))).into_any_element()
    }

    /// A phone's 你的资料: 头像, 昵称 (a sheet to type it in) and 登录邮箱.
    pub(crate) fn profile_phone(&self, cx: &mut Context<Self>) -> Div {
        use crate::design::mobile::ListRow;
        let (cloud, expired) = self.cloud_profile(cx);
        self.sync_name_field(cloud.as_ref(), cx);
        let (who, picture) = self.shown_person(cloud.as_ref(), cx);
        let can_pick = CAN_PICK && !expired;
        let remove = self.removable_picture(cloud.as_ref()).filter(|_| can_pick);
        let mut rows = vec![ListRow::new("profile-avatar").title(tr("头像", "Picture")).ends(true, false)
            .child(Avatar::new(&who).tinted(&who).picture(picture).sized(36.))
            .when(!can_pick, |r| r.passive())
            .when(can_pick, |r| r.chevron().on_click(cx.listener(|w, _, window, cx| w.pick_avatar(window, cx)))).into_any_element()];
        if let Some(label) = remove {
            rows.push(ListRow::new("profile-remove").title(label).on_click(cx.listener(|w, _, _, cx| w.remove_avatar(cx))).into_any_element());
        }
        let email = cloud.as_ref().map(|p| p.email.clone()).filter(|e| !e.is_empty());
        rows.push(ListRow::new("pref-profile-name").title(tr("昵称", "Name")).ends(false, email.is_none())
            .child(div().max_w(px(180.)).truncate().text_size(px(crate::platform::text(17.))).text_color(crate::design::mobile::tone::caption()).child(who))
            .when(expired, |r| r.passive())
            .when(!expired, |r| r.chevron().on_click(cx.listener(|w, _, window, cx| {
                w.name_sheet = true;
                window.focus(&w.profile_name_field.focus_handle(cx), cx);
                cx.notify();
            }))).into_any_element());
        if let Some(email) = email {
            rows.push(ListRow::new("profile-email").passive().title(tr("登录邮箱", "Email"))
                .child(div().max_w(px(210.)).truncate().text_size(px(crate::platform::text(17.))).text_color(crate::design::mobile::tone::caption()).child(email)).into_any_element());
        }
        phone_group_mixed("group-profile", Some(tr("你的资料", "Profile")), expired.then(|| tr("重新登录后可以修改。", "Sign in again to make changes.")), rows)
    }

    pub(crate) fn close_name_sheet(&mut self, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.name_sheet) { return }
        crate::phone::sheet_closed("profile-name-sheet");
        self.commit_cloud_profile_name(cx);
        cx.notify();
    }

    /// A phone's 昵称, typed in a sheet; saved as it is typed, and for good when the sheet closes.
    pub(crate) fn render_name_sheet(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.name_sheet || self.settings_page != Page::Account || !phone(window) { return None }
        let field = crate::design::Field::new("pref-profile-name-field").w_full().focused(self.profile_name_field.read(cx).is_focused(window))
            .child(div().flex_1().min_w_0().child(self.profile_name_field.clone()));
        Some(phone_sheet("profile-name-sheet", tr("昵称", "Name").into(), false, div().px(px(crate::design::mobile::EDGE)).pt(px(8.)).pb(px(20.)).child(field).into_any_element(),
            |w: &mut SettingsView, window, cx| { w.close_name_sheet(cx); window.blur(cx); window.dismiss_virtual_keyboard(); }, window, cx))
    }

    /// 你的资料's card: 头像 (synced with QingYu Cloud when signed in, else local), 昵称 and, signed in, 登录邮箱.
    pub(crate) fn profile_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (cloud, expired) = self.cloud_profile(cx);
        self.sync_name_field(cloud.as_ref(), cx);
        let signed_in = cloud.is_some();
        let (name, picture) = self.shown_person(cloud.as_ref(), cx);
        let locked = expired.then(|| tr("重新登录后可以修改。", "Sign in again to make changes."));
        let about = locked.unwrap_or_else(|| if signed_in {
            tr("用在评论、版本历史和轻羽云账号。", "Shown on your comments, version history, and QingYu Cloud.")
        } else {
            tr("用在评论、版本历史等处。没有设置时显示名字的首字。", "Shown on your comments and in version history. Without one, the first letter of your name.")
        });
        let name_about = locked.unwrap_or_else(|| if signed_in {
            tr("用在评论、版本历史和轻羽云账号。", "Shown on your comments, version history, and QingYu Cloud.")
        } else {
            tr("评论和版本历史里显示的名字。留空则用系统账户的名字。", "The name on your comments and in version history. Empty uses your system account’s.")
        });
        let avatar = Avatar::new(&name).tinted(&name).picture(picture).sized(40.);
        let mut pic = div().flex().items_center().gap(px(8.));
        pic = if CAN_PICK {
            pic.child(div().id("profile-avatar").relative().rounded_full().child(avatar)
                    .when(!expired, |d| d.cursor_pointer().on_click(cx.listener(|w, _, window, cx| w.pick_avatar(window, cx))))
                    .children(crate::devtools::anchor_probe("profile-avatar")))
                .child(Button::outline("profile-pick").sized(ButtonSize::Sm).label(tr("选择图片…", "Choose Picture…")).disabled(expired)
                    .on_click(cx.listener(|w, _, window, cx| w.pick_avatar(window, cx))))
        } else { pic.child(avatar) };
        if let Some(label) = self.removable_picture(cloud.as_ref()).filter(|_| CAN_PICK && !expired) {
            pic = pic.child(div().relative().child(Button::ghost("profile-remove").sized(ButtonSize::Sm).label(label)
                .on_click(cx.listener(|w, _, _, cx| w.remove_avatar(cx))))
                .children(crate::devtools::anchor_probe("profile-remove")));
        }
        let field = crate::design::Field::new("pref-profile-name").sized(crate::design::FieldSize::Sm).w(px(200.)).disabled(expired);
        // an expired account's name reads only: the field itself would take the caret
        let field = if expired { field.child(div().flex_1().min_w_0().truncate().child(name)) }
            else { field.child(div().relative().flex_1().min_w_0().child(self.profile_name_field.clone()).children(crate::devtools::anchor_probe("profile-name"))) };
        let mut rows = vec![
            row(tr("头像", "Picture"), Some(about.into()), pic).into_any_element(),
            row(tr("昵称", "Name"), Some(name_about.into()), field).into_any_element(),
        ];
        if let Some(p) = cloud.filter(|p| !p.email.is_empty()) {
            rows.push(row(tr("登录邮箱", "Email"), None, div().text_size(px(crate::theme::ui_font())).text_color(color::muted_foreground()).child(p.email)).into_any_element());
        }
        rows
    }

    pub(crate) fn profile_name_changed(&mut self, text: String, cx: &mut Context<Self>) {
        #[cfg(any(not(target_family = "wasm"), feature = "web-library"))]
        if crate::qingyu::QingYu::view(cx).profile.is_some() {
            #[cfg(not(target_family = "wasm"))]
            {
                let task = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(800)).await;
                    let _ = this.update(cx, |w, cx| w.commit_cloud_profile_name(cx));
                });
                self.profile_name_save = Some(task);
            }
            #[cfg(target_family = "wasm")]
            let _ = text;
            return;
        }
        self.set_pref(|p| p.profile_name = text, cx);
        crate::profile::sync_person();
    }

    pub(crate) fn commit_cloud_profile_name(&mut self, cx: &mut Context<Self>) {
        #[cfg(not(target_family = "wasm"))]
        {
            self.profile_name_save = None;
            let Some(profile) = crate::qingyu::QingYu::view(cx).profile.clone() else { return };
            let next = self.profile_name_field.read(cx).text.trim().to_string();
            if next == profile.display_name.trim() { return }
            if next.chars().count() > 80 || next.chars().any(char::is_control) {
                self.show_toast_kind(crate::ui::ToastKind::Error, tr("昵称最多 80 个字符且不能包含控制字符", "Name must be at most 80 characters without control characters"), cx);
                return;
            }
            let rx = crate::qingyu::QingYu::update_profile(Some(next), None, cx);
            let task = cx.background_spawn(async move { rx.recv().unwrap_or_else(|_| Err(tr("同步服务未响应", "Sync service did not respond").into())) });
            cx.spawn(async move |this, cx| {
                if let Err(e) = task.await {
                    let _ = this.update(cx, |w, cx| {
                        w.show_toast_kind(crate::ui::ToastKind::Error, &format!("{}: {e}", tr("昵称保存失败", "Couldn’t save the name")), cx);
                    });
                }
            }).detach();
        }
        #[cfg(target_family = "wasm")]
        let _ = cx;
    }

    fn remove_avatar(&mut self, cx: &mut Context<Self>) {
        #[cfg(any(not(target_family = "wasm"), feature = "web-library"))]
        if crate::qingyu::QingYu::view(cx).profile.is_some() {
            #[cfg(not(target_family = "wasm"))]
            {
                let rx = crate::qingyu::QingYu::update_profile(None, Some(String::new()), cx);
                let task = cx.background_spawn(async move { rx.recv().unwrap_or_else(|_| Err(tr("同步服务未响应", "Sync service did not respond").into())) });
                cx.spawn(async move |this, cx| {
                    if let Err(e) = task.await {
                        let _ = this.update(cx, |w, cx| {
                            w.show_toast_kind(crate::ui::ToastKind::Error, &format!("{}: {e}", tr("头像恢复默认失败", "Couldn’t reset the picture")), cx);
                        });
                    }
                }).detach();
            }
            return;
        }
        self.set_pref(|p| p.profile_avatar.clear(), cx);
        crate::profile::remove_old(None);
        cx.notify();
    }

    /// 选择图片…: a picture from this computer, then the dialog to cut it round.
    pub(crate) fn pick_avatar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(not(target_family = "wasm"))]
        {
            let picked = crate::devtools::take_pick();
            let exts: Vec<SharedString> = ["png", "jpg", "jpeg", "gif", "webp", "heic", "tiff", "bmp"].map(SharedString::from).to_vec();
            let prompt = picked.is_none().then(|| cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(tr("选择", "Choose").into()), extensions: Some(exts) }));
            cx.spawn_in(window, async move |this, cx| {
                let paths = match prompt { Some(p) => p.await.ok().and_then(Result::ok).flatten(), None => picked };
                let Some(path) = paths.and_then(|p| p.into_iter().next()) else { return };
                let _ = this.update(cx, |w, cx| match crate::profile::image_size(&path) {
                    Some((iw, ih)) => { w.avatar_crop = Some(AvatarCrop::new(path, iw as f32, ih as f32)); cx.notify() }
                    None => w.show_toast_kind(crate::ui::ToastKind::Error, tr("无法读取这张图片", "Couldn’t read this picture"), cx),
                });
            }).detach();
        }
        #[cfg(target_family = "wasm")]
        { let _ = (window, cx); }
    }

    fn save_avatar(&mut self, cx: &mut Context<Self>) {
        let Some(c) = self.avatar_crop.take() else { return };
        #[cfg(not(target_family = "wasm"))]
        {
            let (x, y, side) = c.square();
            if crate::qingyu::QingYu::view(cx).profile.is_some() {
                match crate::profile::encode_avatar_data_url(&c.path, x, y, side) {
                    Ok(data_url) => {
                        let rx = crate::qingyu::QingYu::update_profile(None, Some(data_url), cx);
                        let task = cx.background_spawn(async move { rx.recv().unwrap_or_else(|_| Err(tr("同步服务未响应", "Sync service did not respond").into())) });
                        cx.spawn(async move |this, cx| {
                            if let Err(e) = task.await {
                                let _ = this.update(cx, |w, cx| {
                                    w.show_toast_kind(crate::ui::ToastKind::Error, &format!("{}: {e}", tr("头像保存失败", "Couldn’t save the picture")), cx);
                                });
                            }
                        }).detach();
                    }
                    Err(e) => self.show_toast_kind(crate::ui::ToastKind::Error, &format!("{}: {e}", tr("头像保存失败", "Couldn’t save the picture")), cx),
                }
            } else {
                match crate::profile::save_avatar(&c.path, x, y, side) {
                    Ok(name) => self.set_pref(|p| p.profile_avatar = name, cx),
                    Err(e) => self.show_toast_kind(crate::ui::ToastKind::Error, &format!("{}: {e}", tr("头像保存失败", "Couldn’t save the picture")), cx),
                }
            }
        }
        #[cfg(target_family = "wasm")]
        let _ = c;
        cx.notify();
    }

    /// The dialog a picked picture is cut round in.
    pub(crate) fn render_avatar_crop(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.avatar_crop.as_ref()?;
        let s = c.scale();
        let (left, top) = (VIEW / 2. - c.cx * s, VIEW / 2. - c.cy * s);
        // the window round the circle dimmed: a ring as wide as the box's corners are far
        let ring = (VIEW * std::f32::consts::SQRT_2 - CIRCLE) / 2. + 2.;
        let me = cx.entity().downgrade();
        let stage = div().id("avatar-stage").relative().size(px(VIEW)).flex_none().overflow_hidden().rounded(px(crate::design::R)).bg(color::muted()).cursor_grab()
            .child(img(c.path.clone()).absolute().left(px(left)).top(px(top)).w(px(c.w * s)).h(px(c.h * s)))
            .child(div().absolute().left(px((VIEW - CIRCLE) / 2. - ring)).top(px((VIEW - CIRCLE) / 2. - ring)).size(px(CIRCLE + 2. * ring)).rounded_full()
                .border(px(ring)).border_color(gpui::black().opacity(0.45)))
            .child(div().absolute().left(px((VIEW - CIRCLE) / 2.)).top(px((VIEW - CIRCLE) / 2.)).size(px(CIRCLE)).rounded_full().border_1().border_color(gpui::white().opacity(0.8)))
            .children(crate::devtools::anchor_probe("avatar-stage"))
            .child(canvas(|_, _, _| {}, move |_, _, window, _| {
                let me = me.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble || ev.pressed_button != Some(MouseButton::Left) { return }
                    let _ = me.update(cx, |w, cx| {
                        let Some(c) = w.avatar_crop.as_mut() else { return };
                        if c.slide {
                            let b = c.slider.get();
                            let t = ((f32::from(ev.position.x - b.left()) - crate::design::control::SLIDER_THUMB / 2.) / (f32::from(b.size.width) - crate::design::control::SLIDER_THUMB).max(1.)).clamp(0., 1.);
                            c.set_zoom(1. + t * (ZOOM_MAX - 1.));
                        } else if let Some((at, x, y)) = c.drag {
                            let s = c.scale();
                            c.cx = x - f32::from(ev.position.x - at.x) / s;
                            c.cy = y - f32::from(ev.position.y - at.y) / s;
                            c.clamp();
                        } else { return }
                        cx.notify();
                    });
                });
            }).absolute().inset_0())
            .on_mouse_down(MouseButton::Left, cx.listener(|w, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                if let Some(c) = w.avatar_crop.as_mut() { c.drag = Some((ev.position, c.cx, c.cy)) }
            }))
            .on_scroll(cx.listener(|w, ev: &ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(16.)).y);
                if let Some(c) = w.avatar_crop.as_mut() { c.set_zoom(c.zoom * (1. + dy * 0.004)); cx.notify() }
            }));
        let bounds = c.slider.clone();
        let t = (c.zoom - 1.) / (ZOOM_MAX - 1.);
        let slider = div().id("avatar-zoom").relative().w(px(VIEW)).py(px(2.))
            .child(crate::design::Slider::new("avatar-zoom-slider", t).keys(0.05, {
                let me = cx.entity().downgrade();
                move |v, _, cx| { let _ = me.update(cx, |w, cx| if let Some(c) = w.avatar_crop.as_mut() { c.set_zoom(1. + v * (ZOOM_MAX - 1.)); cx.notify() }); }
            }))
            .child(canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {}).absolute().inset_0())
            .on_mouse_down(MouseButton::Left, cx.listener(|w, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                let Some(c) = w.avatar_crop.as_mut() else { return };
                c.slide = true;
                let b = c.slider.get();
                let t = ((f32::from(ev.position.x - b.left()) - crate::design::control::SLIDER_THUMB / 2.) / (f32::from(b.size.width) - crate::design::control::SLIDER_THUMB).max(1.)).clamp(0., 1.);
                c.set_zoom(1. + t * (ZOOM_MAX - 1.));
                cx.notify();
            }));
        let release = |w: &mut SettingsView, cx: &mut Context<SettingsView>| if let Some(c) = w.avatar_crop.as_mut() { c.drag = None; c.slide = false; cx.notify() };
        let ws_esc = cx.entity().downgrade();
        let ws_ok = cx.entity().downgrade();
        let dialog = Dialog::new("avatar-crop").w(px(VIEW + 48.)).title(tr("设置头像", "Set Picture")).description(tr("拖动图片调整位置，滑块缩放。", "Drag the picture to place it; the slider zooms."))
            .keys(&self.dialog_focus, move |_, cx| { let _ = ws_esc.update(cx, |w, cx| { w.avatar_crop = None; cx.notify(); }); }, Some(move |_: &mut Window, cx: &mut App| { let _ = ws_ok.update(cx, |w, cx| w.save_avatar(cx)); }))
            .closable(cx.listener(|w, _, _, cx| { w.avatar_crop = None; cx.notify() }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, cx.listener(move |w, _, _, cx| release(w, cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(move |w, _, _, cx| release(w, cx)))
            .child(div().flex().flex_col().items_center().gap(px(16.)).child(stage)
                .child(div().flex().items_center().gap(px(10.)).child(crate::design::icon("image", 14., color::muted_foreground())).child(slider.w(px(VIEW - 52.))).child(crate::design::icon("image", 18., color::muted_foreground()))))
            .footer(div().flex().justify_end().gap(px(8.))
                .child(Button::outline("avatar-cancel").label(tr("取消", "Cancel")).on_click(cx.listener(|w, _, _, cx| { w.avatar_crop = None; cx.notify() })))
                .children(crate::devtools::anchor_probe("avatar-cancel"))
                .child(div().relative().child(Button::primary("avatar-save").label(tr("保存", "Save")).on_click(cx.listener(|w, _, _, cx| w.save_avatar(cx))))
                    .children(crate::devtools::anchor_probe("avatar-save"))));
        Some(deferred(crate::design::scrim().id("avatar-crop-mask")
            .on_mouse_down(MouseButton::Left, cx.listener(|w, _, _, cx| { w.avatar_crop = None; cx.notify() }))
            .child(dialog)).with_priority(crate::design::layer::DIALOG).into_any_element())
    }
}
