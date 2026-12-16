(() => {
  // 套餐来自后台配置，这里只负责展示；接口取不到时保留页面上的说明文字
  const zh = document.documentElement.lang.startsWith("zh");
  const list = document.querySelector("[data-plans]");
  const status = document.querySelector("[data-plans-status]");
  if (!list || !status) return;

  const text = zh
    ? {
        loading: "正在读取套餐价格…",
        failed: "套餐价格暂时没有读取成功，请稍后刷新页面重试。",
        empty: "目前没有在售的轻羽云套餐。",
        retry: "重新读取",
        year: (n) => `${n} 年`,
        day: (n) => `${n} 天`,
        perYear: (p) => `约 ${p} / 年`,
        once: "一次性购买 · 不自动续费",
        storage: "存储空间",
        duration: "有效期",
        buy: "登录后购买",
      }
    : {
        loading: "Loading plan prices…",
        failed: "Couldn't load plan prices right now. Please refresh the page to try again.",
        empty: "No QingYu Cloud plans are on sale right now.",
        retry: "Try again",
        year: (n) => `${n} year${n > 1 ? "s" : ""}`,
        day: (n) => `${n} day${n > 1 ? "s" : ""}`,
        perYear: (p) => `About ${p} / year`,
        once: "One-time purchase · No auto-renewal",
        storage: "Storage",
        duration: "Valid for",
        buy: "Sign in to buy",
      };

  const money = (value, currency) =>
    new Intl.NumberFormat(zh ? "zh-CN" : "en-US", {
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
