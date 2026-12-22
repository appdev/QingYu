// 语言偏好。localStorage 的 language 与用户后台共用，cookie lang 留给服务端读提示语言。
// 英文页没有前缀，是缺省页；访客没选过语言时，按浏览器语言跳到对应目录。
(() => {
  const prefix = {en: "", zh: "/zh", "zh-Hant": "/zh-hant", ja: "/ja", ko: "/ko"};
  const htmlLang = document.documentElement.lang;
  const page = htmlLang === "zh-CN" ? "zh" : htmlLang in prefix ? htmlLang : "en";

  const supported = (value) => (value && value in prefix ? value : null);
  const match = (tag) => {
    tag = String(tag || "").toLowerCase();
    if (/^zh-(hant|tw|hk|mo)/.test(tag)) return "zh-Hant";
    if (tag === "zh" || tag.startsWith("zh-")) return "zh";
    return supported(tag.split("-")[0]);
  };
  const saved = () => {
    try {
      const value = localStorage.getItem("language");
      if (supported(value)) return value;
    } catch (_) { /* 隐私模式下读不到，按没选过处理 */ }
    const cookie = document.cookie.match(/(?:^|;\s*)lang=([^;]+)/);
    return cookie ? supported(decodeURIComponent(cookie[1])) : null;
  };
  const remember = (lang) => {
    try { localStorage.setItem("language", lang); } catch (_) { /* 同上 */ }
    // 线上写到主域，让 api.、share. 子域的服务端也能读到
    const domain = /(^|\.)qynotes\.com$/.test(location.hostname) ? "; domain=qynotes.com" : "";
    document.cookie = `lang=${encodeURIComponent(lang)}; path=/; max-age=31536000; samesite=lax${domain}`;
  };

  if (page === "en") {
    const browser = (navigator.languages && navigator.languages.length ? navigator.languages : [navigator.language])
      .map(match).find(Boolean);
    const want = saved() || browser || "en";
    if (want !== "en") {
      location.replace(prefix[want] + location.pathname + location.search + location.hash);
      return;
    }
  }

  document.addEventListener("click", (event) => {
    const link = event.target.closest && event.target.closest("a");
    if (!link) return;
    if (link.dataset.lang) remember(link.dataset.lang);
    // 去登录或后台时带上当前页面的语言
    else if (link.getAttribute("href") === "/login") remember(page);
  });

  // 点菜单外面或按 Esc 时收起语言菜单
  document.addEventListener("click", (event) => {
    document.querySelectorAll("details.lang-menu[open]").forEach((menu) => {
      if (!menu.contains(event.target)) menu.open = false;
    });
  });
  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    document.querySelectorAll("details.lang-menu[open]").forEach((menu) => {
      menu.open = false;
      menu.querySelector("summary").focus();
    });
  });
})();
