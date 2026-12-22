(() => {
  // 套餐来自后台配置，这里只负责展示；接口取不到时保留页面上的说明文字
  const lang = document.documentElement.lang;
  const locale = { "zh-CN": "zh-CN", "zh-Hant": "zh-TW", ja: "ja-JP", ko: "ko-KR" }[lang] || "en-US";
  const list = document.querySelector("[data-plans]");
  const status = document.querySelector("[data-plans-status]");
  if (!list || !status) return;

  const texts = {
    "zh-CN": {
      loading: "正在读取套餐价格…", failed: "套餐价格暂时没有读取成功，请稍后刷新页面重试。", empty: "目前没有在售的轻羽云套餐。",
      retry: "重新读取", year: (n) => `${n} 年`, day: (n) => `${n} 天`, perYear: (p) => `约 ${p} / 年`,
      once: "一次性购买 · 不自动续费", storage: "存储空间", duration: "有效期", buy: "登录后购买",
    },
    "zh-Hant": {
      loading: "正在讀取方案價格…", failed: "方案價格暫時沒有讀取成功，請稍後重新整理頁面再試。", empty: "目前沒有販售中的輕羽雲方案。",
      retry: "重新讀取", year: (n) => `${n} 年`, day: (n) => `${n} 天`, perYear: (p) => `約 ${p} / 年`,
      once: "一次性購買 · 不自動續費", storage: "儲存空間", duration: "有效期", buy: "登入後購買",
    },
    ja: {
      loading: "プランの価格を読み込んでいます…", failed: "プランの価格を読み込めませんでした。しばらくしてからページを再読み込みしてください。", empty: "現在販売中の QingYu Cloud プランはありません。",
      retry: "再読み込み", year: (n) => `${n} 年`, day: (n) => `${n} 日`, perYear: (p) => `1 年あたり約 ${p}`,
      once: "買い切り · 自動更新なし", storage: "ストレージ", duration: "有効期間", buy: "ログインして購入",
    },
    ko: {
      loading: "요금제 가격을 불러오는 중…", failed: "요금제 가격을 불러오지 못했습니다. 잠시 후 페이지를 새로고침해 주세요.", empty: "현재 판매 중인 QingYu Cloud 요금제가 없습니다.",
      retry: "다시 불러오기", year: (n) => `${n}년`, day: (n) => `${n}일`, perYear: (p) => `연 약 ${p}`,
      once: "1회 구매 · 자동 갱신 없음", storage: "저장 공간", duration: "이용 기간", buy: "로그인 후 구매",
    },
  };
  const text = texts[lang] || {
    loading: "Loading plan prices…", failed: "Couldn't load plan prices right now. Please refresh the page to try again.", empty: "No QingYu Cloud plans are on sale right now.",
    retry: "Try again", year: (n) => `${n} year${n > 1 ? "s" : ""}`, day: (n) => `${n} day${n > 1 ? "s" : ""}`, perYear: (p) => `About ${p} / year`,
    once: "One-time purchase · No auto-renewal", storage: "Storage", duration: "Valid for", buy: "Sign in to buy",
  };

  const money = (value, currency) =>
    new Intl.NumberFormat(locale, {
      style: "currency",
      currency,
      minimumFractionDigits: Number.isInteger(value) ? 0 : 2,
      maximumFractionDigits: 2,
    }).format(value);

  // 后台用十进制单位（1 GB = 10^9 字节），和账号中心显示一致
  const size = (bytes) =>
    bytes >= 1e9 && bytes % 1e9 === 0 ? `${bytes / 1e9} GB`
      : bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB`
      : `${Math.round(bytes / 1e6)} MB`;

  const days = (plan) => plan.durationDays ?? plan.years * 365;
  const duration = (plan) => {
    const d = days(plan);
    return d % 365 === 0 ? text.year(d / 365) : text.day(d);
  };

  const el = (tag, className, content) => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (content !== undefined) node.textContent = content;
    return node;
  };

  function render(data) {
    const free = data.free;
    if (free) {
      document.querySelectorAll("[data-free-quota]").forEach((n) => { n.textContent = size(free.quotaBytes); });
      document.querySelectorAll("[data-free-days]").forEach((n) => { n.textContent = free.days; });
    }
    list.replaceChildren();
    if (!data.plans.length) {
      status.textContent = text.empty;
      status.hidden = false;
      return;
    }
    status.hidden = true;
    for (const plan of data.plans) {
      const card = el("article", "plan-card");
      card.append(el("h3", "", `${size(plan.quotaBytes)} · ${duration(plan)}`));
      const price = el("p", "plan-price");
      price.append(el("strong", "", money(plan.price, plan.currency)));
      card.append(price);
      const yearsLong = days(plan) / 365;
      card.append(el("p", "plan-note", yearsLong > 1 && Number.isInteger(yearsLong)
        ? `${text.perYear(money(Math.round((plan.price / yearsLong) * 100) / 100, plan.currency))} · ${text.once}`
        : text.once));
      const facts = el("dl", "plan-facts");
      for (const [k, v] of [[text.storage, size(plan.quotaBytes)], [text.duration, duration(plan)]]) {
        const row = el("div");
        row.append(el("dt", "", k), el("dd", "", v));
        facts.append(row);
      }
      card.append(facts);
      const buy = el("a", "button secondary-button button-regular button-wide", text.buy);
      buy.href = "/account";
      card.append(buy);
      list.append(card);
    }
  }

  function load() {
    status.textContent = text.loading;
    status.hidden = false;
    fetch("/api/public/v1/pricing", { headers: { Accept: "application/json" } })
      .then((r) => (r.ok ? r.json() : Promise.reject(r.status)))
      .then((body) => {
        if (body.status !== "ok" || !Array.isArray(body.data?.plans)) throw new Error("bad response");
        render(body.data);
      })
      .catch(() => {
        status.textContent = text.failed + " ";
        const retry = el("button", "button quiet-button", text.retry);
        retry.type = "button";
        retry.addEventListener("click", load);
        status.append(retry);
      });
  }

  load();
})();
