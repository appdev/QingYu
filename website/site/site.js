(() => {
  const REPO = "appdev/QingYu";
  const MIRROR = "https://ghfast.top/";
  const lang = document.documentElement.lang;
  const locale = { "zh-CN": "zh-CN", "zh-Hant": "zh-TW", ja: "ja-JP", ko: "ko-KR" }[lang] || "en-US";

  // 滚动后给顶栏加一条细线
  const nav = document.querySelector(".nav");
  const onScroll = () => nav.classList.toggle("scrolled", window.scrollY > 8);
  onScroll();
  window.addEventListener("scroll", onScroll, { passive: true });

  // 区块进入视口时淡入
  const io = new IntersectionObserver((entries) => {
    for (const e of entries) {
      if (e.isIntersecting) { e.target.classList.add("in"); io.unobserve(e.target); }
    }
  }, { rootMargin: "0px 0px -8% 0px" });
  document.querySelectorAll(".reveal").forEach((el) => io.observe(el));

  // 安装包文件名规则，和 scripts/release.sh、CI 的命名保持一致
  const patterns = {
    "mac-arm": /-macos-arm64\.dmg$/,
    "mac-x64": /-macos-x86_64\.dmg$/,
    "win": /-windows-x64-setup\.exe$/,
    "linux-appimage": /-x86_64\.AppImage$/,
    "android": /-android-arm64\.apk$/,
  };

  const setLinks = (key, url) => {
    document.querySelectorAll(`[data-asset="${key}"]`).forEach((a) => { a.href = url; });
    document.querySelectorAll(`[data-mirror="${key}"]`).forEach((a) => { a.href = MIRROR + url; });
  };

  // 页面里写死的是发布时的版本。再去 GitHub 取一次最新版：
  // 只有里面确实有新客户端的安装包才换链接和版本号，旧版的发布不动页面
  fetch(`https://api.github.com/repos/${REPO}/releases/latest`, { headers: { Accept: "application/vnd.github+json" } })
    .then((r) => (r.ok ? r.json() : Promise.reject(r.status)))
    .then((release) => {
      let found = 0;
      for (const [key, re] of Object.entries(patterns)) {
        const asset = release.assets.find((a) => re.test(a.name));
        if (asset) { setLinks(key, asset.browser_download_url); found++; }
      }
      if (!found) return;
      const tag = release.tag_name;
      const date = new Date(release.published_at).toLocaleDateString(locale, { year: "numeric", month: "long", day: "numeric" });
      document.querySelectorAll("[data-version]").forEach((el) => { el.textContent = tag; });
      document.querySelectorAll("[data-release-date]").forEach((el) => { el.textContent = date; });
      document.querySelectorAll("[data-release-notes]").forEach((el) => { el.href = release.html_url; });
      pickPrimary();
    })
    .catch(() => {});

  // 首屏主按钮按访客系统换成对应安装包
  const ua = navigator.userAgent;
  const platform = (navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || "";
  let os = "";
  if (/android/i.test(ua)) os = "android";
  else if (/iphone|ipad|ipod/i.test(ua) || (platform === "MacIntel" && navigator.maxTouchPoints > 1)) os = "ios";
  else if (/mac/i.test(platform)) os = "mac";
  else if (/win/i.test(platform)) os = "win";
  else if (/linux/i.test(platform)) os = "linux";

  const labels = {
    "zh-CN": { mac: "下载 Mac 版", win: "下载 Windows 版", linux: "下载 Linux 版", android: "下载 Android 版" },
    "zh-Hant": { mac: "下載 Mac 版", win: "下載 Windows 版", linux: "下載 Linux 版", android: "下載 Android 版" },
    ja: { mac: "Mac 版をダウンロード", win: "Windows 版をダウンロード", linux: "Linux 版をダウンロード", android: "Android 版をダウンロード" },
    ko: { mac: "Mac용 다운로드", win: "Windows용 다운로드", linux: "Linux용 다운로드", android: "Android용 다운로드" },
  }[lang] || { mac: "Download for Mac", win: "Download for Windows", linux: "Download for Linux", android: "Download for Android" };

  let macKey = "mac-arm";
  const pickPrimary = () => {
    const btn = document.querySelector("[data-primary-download]");
    // Mac 推荐 Homebrew，主按钮留在下载区，让访客先看到安装命令
    if (!btn || !labels[os] || os === "mac") return;
    const key = { mac: macKey, win: "win", linux: "linux-appimage", android: "android" }[os];
    const source = document.querySelector(`[data-asset="${key}"]`);
    // 这一版没有对应的安装包时（链接只是发布页），主按钮仍然跳到下载区
    if (!source || !/\.(dmg|exe|AppImage|apk)$/.test(source.href)) return;
    btn.href = source.href;
    btn.querySelector("span").textContent = labels[os];
  };

  if (os && os !== "ios") {
    const card = document.querySelector(os === "mac" ? ".brew" : `.dl[data-os="${os}"]`);
    if (card) card.classList.add("current");
  }

  // 复制安装命令
  document.querySelectorAll("[data-copy]").forEach((button) => {
    const label = button.textContent;
    const done = () => {
      button.textContent = button.dataset.done;
      setTimeout(() => { button.textContent = label; }, 1600);
    };
    // 剪贴板接口不可用时（非 HTTPS、权限被拒）退回到旧的 execCommand
    const fallback = () => {
      const area = document.createElement("textarea");
      area.value = button.dataset.copy;
      area.setAttribute("readonly", "");
      area.style.cssText = "position:fixed;opacity:0";
      document.body.append(area);
      area.select();
      const ok = document.execCommand("copy");
      area.remove();
      if (ok) done();
    };
    button.addEventListener("click", () => {
      if (navigator.clipboard) navigator.clipboard.writeText(button.dataset.copy).then(done, fallback);
      else fallback();
    });
  });

  // Chromium 能拿到 CPU 架构，Intel Mac 给 x86_64 包；其他浏览器默认 Apple 芯片
  if (os === "mac" && navigator.userAgentData && navigator.userAgentData.getHighEntropyValues) {
    navigator.userAgentData.getHighEntropyValues(["architecture"]).then((v) => {
      if (v.architecture === "x86") macKey = "mac-x64";
      pickPrimary();
    }).catch(() => {});
  }
  pickPrimary();
})();
