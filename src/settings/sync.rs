//! 设置 › 同步 and 网络与隐私 › 网络代理, on the settings page.
use crate::settings::view::SettingsView;
use crate::l10n::tr;
use gpui::*;
use crate::design::rows::group;

impl SettingsView {
    pub(crate) fn sync_page(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let more = (self.host.sync_sections)(window, cx);
        div().w_full().flex().flex_col().gap(px(crate::design::geo().section_gap)).children(more).into_any_element()
    }

    /// 网络代理 typed: kept, and used from the next request on, once empty or an address.
    pub(crate) fn proxy_typed(&mut self, text: String, cx: &mut Context<Self>) {
        #[cfg(not(any(target_family = "wasm", target_os = "ios")))]
        if text.is_empty() || fdl_core::remote::proxy::valid(&text) {
            fdl_core::remote::proxy::set_override(Some(text.clone()));
            self.set_pref(|p| p.sync_proxy = text, cx);
        }
        #[cfg(any(target_family = "wasm", target_os = "ios"))]
        let _ = text;
        cx.notify();
    }

    /// 设置 › 网络与隐私 › 网络代理: the proxy sync, signing in, update checks, 飞书 and downloads go through; empty follows the system's
    /// (its PAC script too). Saved as typed once it reads as an address; red until then.
    pub(crate) fn proxy_group(&self, cx: &mut Context<Self>) -> Div {
        let f = self.sync_proxy_field.read(cx);
        let text = f.text.trim().to_string();
        #[cfg(not(any(target_family = "wasm", target_os = "ios")))]
        let ok = text.is_empty() || fdl_core::remote::proxy::valid(&text);
        #[cfg(any(target_family = "wasm", target_os = "ios"))]
        let ok = { let _ = text; true };
        let field = crate::design::Field::new("sync-proxy").sized(crate::design::FieldSize::Sm).invalid(!ok).w(px(200.))
            .child(div().flex_1().min_w_0().child(self.sync_proxy_field.clone()));
        // a field: under the words on a phone, as `settings::row` lays one out
        group("privacy-proxy", None, vec![crate::design::rows::row(tr("网络代理", "Proxy"), Some(tr("留空则跟随系统代理。连不上时填代理地址，如 127.0.0.1:7890。", "Empty follows the system proxy. Can’t connect? Enter your proxy’s address, like 127.0.0.1:7890.").into()), field).into_any_element()])
    }
}
