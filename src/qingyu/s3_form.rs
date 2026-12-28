use super::{QingYu, SyncBackend, SyncPhase, View, runtime, ui::{SyncTab, qy_text}};
#[cfg(mobile)]
use super::ui::QingYuDialog;
use crate::app::Workspace;
use crate::design::{Button, ButtonSize, Card, Field, FieldGroup, Item, Label, Notice, Switch, geo};
use crate::design::rows::group;
use crate::input::TextField;
use crate::l10n::{diagnostic, tr};
use crate::ui::TipExt;
use fdl_core::remote::qingyu::s3::CustomS3Config;
use gpui::{prelude::FluentBuilder, *};

pub(crate) struct S3Form {
    endpoint: Entity<TextField>,
    region: Entity<TextField>,
    bucket: Entity<TextField>,
    prefix: Entity<TextField>,
    access: Entity<TextField>,
    secret: Entity<TextField>,
    path_style: bool,
    error: Option<String>,
}

impl S3Form {
    pub(super) fn new(cx: &mut Context<Workspace>) -> Self {
        Self {
            endpoint: cx.new(|cx| qy_text(TextField::new("https://s3.us-east-1.amazonaws.com", cx))),
            region: cx.new(|cx| {
                let mut field = qy_text(TextField::new("auto", cx));
                field.set_text("auto", cx);
                field
            }),
            bucket: cx.new(|cx| qy_text(TextField::new(tr("存储桶", "Bucket"), cx))),
            prefix: cx.new(|cx| qy_text(TextField::new(tr("可选，不同仓库使用不同前缀", "Optional, use a distinct prefix for each vault"), cx))),
            access: cx.new(|cx| qy_text(TextField::password("Access Key ID", cx))),
            secret: cx.new(|cx| qy_text(TextField::password("Secret Access Key", cx))),
            path_style: true,
            error: None,
        }
    }

    pub(super) fn render(&self, v: &View, window: &Window, cx: &mut Context<Workspace>) -> Div {
        let field = |id: &'static str, label: &'static str, input: &Entity<TextField>, password: bool| {
            div().w_full().flex().flex_col().gap(px(geo().label_gap))
                .child(Label::new(label))
                .child(Field::new(id).focused(input.read(cx).is_focused(window)).relative()
                    .children(crate::devtools::anchor_probe(id)).child(div().flex_1().min_w_0().child(input.clone()))
                    .when(password, |field| {
                        let visible = input.read(cx).password_visible();
                        let input = input.clone();
                        field.child(Button::ghost(("qy-s3-visibility", input.entity_id())).sized(ButtonSize::Xs)
                            .icon(if visible { "eye" } else { "eye-off" }).selected(visible)
                            .tip(if visible { tr("隐藏密钥", "Hide key") } else { tr("显示密钥", "Show key") }, None)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                input.update(cx, TextField::toggle_password_visibility);
                                cx.notify();
                            })))
                    }))
        };
        div().w_full().child(FieldGroup::new().nested()
            .child(field("qy-s3-endpoint", tr("服务地址", "Endpoint"), &self.endpoint, false))
            .when(self.endpoint.read(cx).text.trim_start().starts_with("http://"), |d| d.child(Notice::new(tr(
                "HTTP 仅用于局域网，连接未加密。", "HTTP is for local networks. The connection is unencrypted.")).plain()))
            .child(field("qy-s3-bucket", tr("存储桶", "Bucket"), &self.bucket, false))
            .child(field("qy-s3-region", tr("区域", "Region"), &self.region, false))
            .child(field("qy-s3-prefix", tr("同步前缀", "Sync prefix"), &self.prefix, false))
            .child(field("qy-s3-access", tr("访问密钥 ID", "Access Key ID"), &self.access, true))
            .child(field("qy-s3-secret", tr("访问密钥", "Secret Access Key"), &self.secret, true))
            .child(div().id("qy-s3-path-style").h(px(44.)).flex().items_center().justify_between().child(tr("路径样式寻址", "Path-style addressing"))
                .child(Switch::new("qy-s3-path-switch", self.path_style))
                .on_click(cx.listener(|w, _, _, cx| {
                    if let Some(form) = w.s3_form_mut() { form.path_style = !form.path_style; cx.notify(); }
                })))
            .children(self.error.clone().or(v.error.clone()).map(Notice::new))
            .child(Button::primary("qy-s3-connect").label(if v.busy { tr("正在连接…", "Connecting…") } else { tr("连接", "Connect") })
                .disabled(v.busy || !v.ready).relative().children(crate::devtools::anchor_probe("qy-s3-connect"))
                .on_click(cx.listener(|w, _, window, cx| { window.blur(cx); w.qy_submit_s3(cx); }))))
    }
}

impl Workspace {
    pub(crate) fn open_s3_tab(&mut self, cx: &mut Context<Self>) {
        self.qingyu.tab = Some(SyncTab::CustomS3);
        if self.qingyu.s3_form.is_none() { self.qingyu.s3_form = Some(S3Form::new(cx)); }
        cx.notify();
    }

    fn s3_form_mut(&mut self) -> Option<&mut S3Form> {
        #[cfg(mobile)]
        if let Some(QingYuDialog::S3(form)) = &mut self.qingyu.dialog { return Some(form); }
        self.qingyu.s3_form.as_mut()
    }

    fn qy_submit_s3(&mut self, cx: &mut Context<Self>) {
        if QingYu::view(cx).busy || QingYu::view(cx).bucket.is_some() { return; }
        let Some(form) = self.s3_form_mut() else { return; };
        let mut config = CustomS3Config {
            endpoint: form.endpoint.read(cx).text.clone(), region: form.region.read(cx).text.clone(),
            bucket: form.bucket.read(cx).text.clone(), prefix: form.prefix.read(cx).text.clone(),
            access_key_id: form.access.read(cx).text.clone(), secret_access_key: form.secret.read(cx).text.clone(),
            force_path_style: form.path_style,
        };
        form.error = config.validate().err().map(|e| diagnostic(&e));
        if form.error.is_none() {
            #[cfg(mobile)]
            { self.qingyu.auto_bind = true; }
            runtime::connect_s3(config, cx);
        }
        cx.notify();
    }

    /// 手机上自定义 S3 页签的整块内容；桌面走 `qy_sync_page`
    #[cfg(mobile)]
    pub(crate) fn custom_s3_page(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let v = QingYu::view(cx).clone();
        let col = div().w_full().flex().flex_col().gap(px(geo().section_gap)).children(self.qy_messages(&v, cx));
        let col = if v.bucket.is_some() && v.sync_enabled { col.child(self.qy_sync_group(SyncBackend::S3, &v, cx)) } else { col };
        col.child(self.qy_s3_panel(&v, window, cx))
    }

    /// 自定义 S3 自己的部分：连上了是桶和断开，没连上是配置表单
    pub(super) fn qy_s3_panel(&self, v: &View, window: &Window, cx: &mut Context<Self>) -> Div {
        let col = div().w_full().flex().flex_col().gap(px(geo().section_gap));
        if let Some((bucket, endpoint)) = &v.bucket {
            let here = v.active == Some(SyncBackend::S3);
            let syncing = matches!(v.sync, SyncPhase::Syncing);
            return col.child(group("qy-s3-server", Some(tr("自定义 S3 服务器", "Custom S3 Server")), vec![div().w_full().child(Item::new(bucket.clone()).description(Some(endpoint.clone()))
                .child(Button::outline("qy-s3-disconnect").sized(ButtonSize::Sm).label(tr("断开连接", "Disconnect"))
                    .disabled(v.busy || here && syncing)
                    .on_click(cx.listener(|w, _, _, cx| { w.open_s3_tab(cx); QingYu::disconnect_s3(w.window, cx); })))).into_any_element()]))
                .when(here && !v.conditional_writes, |d| d.child(Notice::new(tr("这个存储不支持条件写入，多台设备同时改同一篇时可能互相覆盖。",
                    "This storage does not support conditional writes. Simultaneous edits may overwrite one another."))));
        }
        if let Some(form) = &self.qingyu.s3_form {
            return col.child(Card::new("qy-s3-config").w_full().px(px(geo().item_px)).py(px(geo().item_py)).child(form.render(v, window, cx)));
        }
        col.child(Button::outline("qy-s3-configure").label(tr("配置自定义 S3", "Configure custom S3"))
            .on_click(cx.listener(|w, _, _, cx| w.open_s3_tab(cx))))
    }
}
