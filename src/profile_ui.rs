//! 设置 › 通用 › 你的资料: the picture and the name (`profile`), and the dialog a picked picture
//! is cut round in — dragged to place, zoomed by the slider or the wheel, the circle what is kept.

use crate::app::Workspace;
use crate::design::{color, Avatar, Button, ButtonSize, Dialog};
use crate::settings::{row, tr};
use gpui::*;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

/// The cutting box and the circle in it.
const VIEW: f32 = 280.;
const CIRCLE: f32 = 232.;
/// How far in the slider zooms (from the picture just covering the circle).
const ZOOM_MAX: f32 = 4.;

/// A picture being cut: its size in pixels, the zoom (1: it just covers the circle), the point of
/// it under the circle's centre (pixels), and a drag's start (pointer, centre then).
pub struct AvatarCrop { pub path: PathBuf, w: f32, h: f32, zoom: f32, cx: f32, cy: f32, drag: Option<(Point<Pixels>, f32, f32)>, slide: bool, slider: Rc<Cell<Bounds<Pixels>>> }

impl AvatarCrop {
    pub fn new(path: PathBuf, w: f32, h: f32) -> Self { AvatarCrop { path, w, h, zoom: 1., cx: w / 2., cy: h / 2., drag: None, slide: false, slider: Rc::default() } }
    /// Points on screen a pixel of the picture takes.
    fn scale(&self) -> f32 { CIRCLE / self.w.min(self.h) * self.zoom }
    /// The circle stays on the picture.
    fn clamp(&mut self) {
        let half = CIRCLE / 2. / self.scale();
        self.cx = self.cx.clamp(half, (self.w - half).max(half));
        self.cy = self.cy.clamp(half, (self.h - half).max(half));
    }
    fn set_zoom(&mut self, z: f32) { self.zoom = z.clamp(1., ZOOM_MAX); self.clamp() }
    /// The square kept: its corner and side, in the picture's pixels.
    pub fn square(&self) -> (f32, f32, f32) { let side = CIRCLE / self.scale(); (self.cx - side / 2., self.cy - side / 2., side) }
}

impl Workspace {
    /// 你的资料's card: 头像 (synced with QingYu Cloud when signed in, else local) and 昵称.
    pub(crate) fn profile_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        #[cfg(any(not(target_family = "wasm"), feature = "web-library"))]
        let qy_profile = crate::qingyu::QingYu::view(cx).profile.clone();
        #[cfg(all(target_family = "wasm", not(feature = "web-library")))]
        let qy_profile: Option<fdl_core::remote::qingyu::model::Profile> = None;
        let signed_in = qy_profile.is_some();
        #[cfg(not(target_family = "wasm"))]
        let pending_name = self.profile_name_save.is_some();
        #[cfg(target_family = "wasm")]
        let pending_name = false;
        if let Some(ref p) = qy_profile {
            let target = (p.id.clone(), p.display_name.clone());
            if self.profile_name_synced.borrow().as_ref() != Some(&target) && !pending_name {
                *self.profile_name_synced.borrow_mut() = Some(target);
                self.profile_name_field.update(cx, |t, cx| t.set_text(&p.display_name, cx));
            }
        } else if self.profile_name_synced.borrow().is_some() {
            *self.profile_name_synced.borrow_mut() = None;
            let local = crate::settings::prefs().profile_name;
            self.profile_name_field.update(cx, |t, cx| t.set_text(&local, cx));
        }

        let name = crate::profile::name();
        let own = crate::profile::own_picture();
        let picture = crate::profile::picture();
        let about = if signed_in {
            tr("用在评论、版本历史和轻羽云账号。修改会同步到轻羽云。", "Shown on your comments, version history, and QingYu Cloud. Changes sync to your account.")
        } else {
            tr("用在评论、版本历史等处。没有设置时显示名字的首字。", "Shown on your comments and in version history. Without one, the first letter of your name.")
        };
        let fallback = if let Some(ref p) = qy_profile {
            [&p.name, &p.email].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_else(fdl_core::comments::system_author)
        } else {
            fdl_core::comments::system_author()
        };
        if self.profile_name_field.read(cx).placeholder().as_ref() != fallback {
            let f = fallback.clone();
            self.profile_name_field.update(cx, |t, cx| t.set_placeholder(f, cx));
        }
        let name_about = if signed_in {
            tr("用在评论、版本历史和轻羽云账号。修改会同步到轻羽云。", "Shown on your comments, version history, and QingYu Cloud. Changes sync to your account.")
        } else {
            tr("评论和版本历史里显示的名字。留空则用系统账户的名字。", "The name on your comments and in version history. Empty uses your system account’s.")
        };
        // GPUI has no picture picker on iOS yet (nor a file on the web): the account's, or the initial, there
        let can_pick = !cfg!(any(target_os = "ios", target_family = "wasm"));
        let avatar = Avatar::new(&name).tinted(&name).picture(picture).sized(40.);
        let mut pic = div().flex().items_center().gap(px(8.));
        pic = if can_pick {
            pic.child(div().id("profile-avatar").relative().cursor_pointer().rounded_full().child(avatar)
                    .on_click(cx.listener(|w, _, window, cx| w.pick_avatar(window, cx)))
                    .children(crate::devtools::anchor_probe("profile-avatar")))
                .child(Button::outline("profile-pick").sized(ButtonSize::Sm).label(tr("选择图片…", "Choose Picture…"))
                    .on_click(cx.listener(|w, _, window, cx| w.pick_avatar(window, cx))))
        } else { pic.child(avatar) };
        let show_remove = if signed_in { qy_profile.as_ref().is_some_and(|p| p.custom_avatar) } else { own.is_some() };
        if show_remove && can_pick {
            let remove_label = if signed_in { tr("恢复默认", "Reset") } else { tr("移除", "Remove") };
            pic = pic.child(div().relative().child(Button::ghost("profile-remove").sized(ButtonSize::Sm).label(remove_label)
                .on_click(cx.listener(|w, _, _, cx| w.remove_avatar(cx))))
                .children(crate::devtools::anchor_probe("profile-remove")));
        }
        vec![
            row(tr("头像", "Picture"), Some(about.into()), pic).into_any_element(),
            row(tr("昵称", "Name"), Some(name_about.into()),
                crate::design::Field::new("pref-profile-name").sized(crate::design::FieldSize::Sm).w(px(200.))
                    .child(div().relative().flex_1().min_w_0().child(self.profile_name_field.clone()).children(crate::devtools::anchor_probe("profile-name")))).into_any_element(),
        ]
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
        let release = |w: &mut Workspace, cx: &mut Context<Workspace>| if let Some(c) = w.avatar_crop.as_mut() { c.drag = None; c.slide = false; cx.notify() };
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
            .child(dialog)).with_priority(3).into_any_element())
    }
}
