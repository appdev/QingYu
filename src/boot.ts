// 笔记库只存在 Rust 端：App 走 Tauri 命令，网页版由 Docker 或本机的 qingyu-api 提供页面和接口。
// 两者都没有时不加载编辑器主包，按需加载提示文案并说明怎么接上后端。
const hasBackend = '__TAURI_INTERNALS__' in window
  || document.querySelector('meta[name="qingyu-web-auth"][content="enabled"]') !== null;

if (hasBackend) {
  void import('./main');
} else {
  void (async () => {
    const [{ systemLanguage }, { uiText }] = await Promise.all([
      import('./preferences'),
      import('./ui-language'),
      import('./backend-required.css'),
    ]);
    const locale = systemLanguage(navigator.languages?.length ? navigator.languages : [navigator.language]);
    document.documentElement.lang = locale;
    const main = document.createElement('main');
    main.className = 'backend-required';
    const title = document.createElement('h1');
    title.textContent = uiText('backendRequiredTitle', locale);
    const body = document.createElement('p');
    body.textContent = uiText('backendRequiredBody', locale);
    main.append(title, body);
    document.body.replaceChildren(main);
    document.title = uiText('backendRequiredTitle', locale);
  })();
}

export {};
