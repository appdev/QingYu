// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
// jsdom 没有 matchMedia，preferences 在导入时就会用到。
vi.hoisted(() => { Object.assign(globalThis, { matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {}, addListener() {} }) }); });
import { readFileSync } from 'node:fs';
import { firstLocalImage } from '../src/document-text';
import { Notebook } from '../src/notebook';
import { createSidebar } from '../src/sidebar';

beforeEach(() => {
  document.body.innerHTML = readFileSync('index.html', 'utf8').match(/<body[^>]*>([\s\S]*)<\/body>/)![1];
  localStorage.clear(); vi.stubGlobal('CSS', { escape: (text: string) => text });
});
afterEach(() => { document.body.replaceChildren(); vi.unstubAllGlobals(); });

it('finds the first local picture outside code blocks', () => {
  expect(firstLocalImage('# 标题\n\n文字\n\n![日落](assets/sunset.png)\n\n![第二张](b.jpg)')).toBe('assets/sunset.png');
  expect(firstLocalImage('![空格](<my photos/a b.jpeg>)')).toBe('my photos/a b.jpeg');
  expect(firstLocalImage('<img alt="x" src="assets/c.webp">')).toBe('assets/c.webp');
  expect(firstLocalImage('```md\n![代码里](a.png)\n```\n\n![正文](real.png)')).toBe('real.png');
  expect(firstLocalImage('![网络](https://example.com/a.png)\n\n[附件](report.pdf)')).toBeUndefined();
  expect(firstLocalImage('---\ncover: x.png\n---\n没有图片')).toBeUndefined();
});

it('shows the first picture at the end of a note row and drops it when it cannot load', () => {
  const book = new Notebook({ getItem: () => null, setItem: () => undefined }, '# 带图笔记\n\n![](pic.png)');
  const plain = { ...book.current!, id: 'plain', title: '纯文字', source: '# 纯文字\n\n没有图片' };
  book.data.notes.push(plain);
  const thumbnail = vi.fn((note: { id: string; source: string }) => {
    const image = firstLocalImage(note.source);
    return image ? `qingyu-asset://${note.id}?path=${image}` : undefined;
  });
  createSidebar(() => book, { async select() { return true; }, async create() { return true; }, async save() { return true; }, reload() {}, error: vi.fn(), thumbnail });
  const row = (id: string) => document.querySelector<HTMLElement>(`.note-row[data-note-id="${id}"]`)!;
  const image = row(book.current!.id).querySelector<HTMLImageElement>('.note-row-thumbnail')!;
  expect(image.getAttribute('src')).toBe(`qingyu-asset://${book.current!.id}?path=pic.png`);
  expect(image.alt).toBe('');
  expect(row(book.current!.id).hasAttribute('data-thumbnail')).toBe(true);
  expect(row('plain').querySelector('.note-row-thumbnail')).toBeNull();
  image.dispatchEvent(new Event('error'));
  expect(row(book.current!.id).querySelector('.note-row-thumbnail')).toBeNull();
  expect(row(book.current!.id).hasAttribute('data-thumbnail')).toBe(false);
});

it('omits hidden summaries from the list and restores them when the preference changes in another window', () => {
  const key = 'qingyu.list.hideSummary';
  localStorage.setItem(key, 'true');
  const book = new Notebook({ getItem: () => null, setItem: () => undefined }, '# 标题\n\n仅正文可见');
  createSidebar(() => book, { async select() { return true; }, async create() { return true; }, async save() { return true; }, reload() {}, error: vi.fn() });
  const list = document.querySelector('#notes-list')!;
  expect(list.querySelector('.note-row-title')?.textContent).toBe('标题');
  expect(list.textContent).not.toContain('仅正文可见');
  localStorage.removeItem(key);
  window.dispatchEvent(new StorageEvent('storage', { key }));
  expect(list.querySelector('.note-row-summary')?.textContent).toBe('仅正文可见');
});

it.each([false, true])('marks shared notes before the date (native=%s)', native => {
  if (native) vi.stubGlobal('__TAURI_INTERNALS__', {});
  const book = new Notebook({ getItem: () => null, setItem: () => undefined }, '# 已分享');
  const url = 'https://share.example.com/n/a';
  book.data.notes[0].share = { status: 'shared', url };
  book.data.notes.push({ ...book.current!, id: 'off', title: '未分享', share: { status: 'unshared', url } });
  const actions = { async select() { return true; }, async create() { return true; }, async save() { return true; }, reload() {}, error: vi.fn() };
  createSidebar(() => book, actions);
  const row = (id: string) => document.querySelector<HTMLElement>(`.note-row[data-note-id="${id}"]`)!;
  const shared = row(book.data.notes[0].id), date = shared.querySelector('.note-row-date')!;
  expect([...date.children].map(child => child.tagName.toLowerCase())).toEqual(['svg', 'time']);
  expect(date.querySelector('svg')!.classList).toContain('note-row-shared');
  expect(date.querySelector('svg')!.getAttribute('aria-hidden')).toBe('true');
  expect(shared.hasAttribute('data-shared')).toBe(true); expect(shared.getAttribute('aria-description')).toBe('已分享');
  expect(row('off').querySelector('.note-row-shared')).toBeNull(); expect(row('off').hasAttribute('data-shared')).toBe(false);
});

it('pins one date heading at a time and swaps it for the next one in place', async () => {
  const book = new Notebook({ getItem: () => null, setItem: () => undefined }, '# 今天的笔记');
  const oldDate = Date.now() - 40 * 864e5;
  book.data.notes.push({ ...book.current!, id: 'old', title: '旧笔记', source: '# 旧笔记', createdAt: oldDate, updatedAt: oldDate });
  createSidebar(() => book, { async select() { return true; }, async create() { return true; }, async save() { return true; }, reload() {}, error: vi.fn() });
  const list = document.querySelector<HTMLElement>('#notes-list')!, pane = document.querySelector<HTMLElement>('#notes-pane')!;
  const headings = [...list.querySelectorAll<HTMLElement>('.notes-year')];
  expect(headings).toHaveLength(2);
  // jsdom 没有布局：列表从 0 开始，内边距 56px；两个标题都停在吸顶位置（56 - 4 = 52）。
  list.style.paddingTop = '56px';
  const box = (top: number, height: number) => () => ({ top, bottom: top + height, left: 0, right: 300, width: 300, height, x: 0, y: top, toJSON() {} });
  list.getBoundingClientRect = box(0, 800); pane.getBoundingClientRect = box(0, 800);
  for (const heading of headings) { heading.style.top = '-4px'; heading.getBoundingClientRect = box(52, 40); }
  const settle = async () => { list.dispatchEvent(new Event('scroll')); await new Promise(resolve => requestAnimationFrame(resolve)); };

  list.scrollTop = 0; await settle();
  expect(headings.map(heading => [heading.hasAttribute('data-stuck'), heading.hasAttribute('data-covered')])).toEqual([[false, false], [false, false]]);
  expect(pane.style.getPropertyValue('--notes-edge')).toBe('');

  list.scrollTop = 300; await settle();
  // 后到顶的标题直接盖住前一个，前一个隐藏，不会被往上推。
  expect(headings.map(heading => [heading.hasAttribute('data-stuck'), heading.hasAttribute('data-covered')])).toEqual([[false, true], [true, false]]);
  // 模糊区延伸到吸顶标题下方 14px。
  expect(pane.style.getPropertyValue('--notes-edge')).toBe('106px');
});

it('reuses untouched rows and thumbnail elements when saving a note reorders the list', async () => {
  localStorage.setItem('qingyu.note-order.v1', JSON.stringify({ key: 'updatedAt', reverse: false, grouped: true }));
  const day = 864e5;
  const now = Date.now();
  const book = new Notebook({ getItem: () => null, setItem: () => undefined }, '# 第一篇\n\n![](a.png)');
  book.data.notes[0].updatedAt = now - 2 * day;
  const second = { ...book.current!, id: 'second', title: '第二篇', source: '# 第二篇\n\n![](b.png)', updatedAt: now - 3 * day };
  const third = { ...book.current!, id: 'third', title: '第三篇', source: '# 第三篇\n\n![](c.png)', updatedAt: now - 4 * day };
  book.data.notes.push(second, third);
  const cleanups = new Map<string, ReturnType<typeof vi.fn>>();
  const mountThumbnail = vi.fn((note: { id: string }, image: HTMLImageElement, _row: HTMLElement, url: string) => {
    image.src = url;
    const cleanup = vi.fn();
    cleanups.set(note.id, cleanup);
    return cleanup;
  });
  const thumbnail = (note: { id: string; source: string }) => {
    const image = firstLocalImage(note.source);
    return image ? `qingyu-asset://${note.id}?path=${image}` : undefined;
  };
  const sidebar = createSidebar(() => book, {
    async select() { return true; }, async create() { return true; }, async save() { return true; },
    reload() {}, error: vi.fn(), thumbnail, mountThumbnail,
  });
  const rowOf = (id: string) => document.querySelector<HTMLElement>(`.note-row[data-note-id="${id}"]`)!;
  const imgOf = (id: string) => rowOf(id).querySelector<HTMLImageElement>('img.note-row-thumbnail')!;
  const firstRow = rowOf(book.data.notes[0].id), firstImg = imgOf(book.data.notes[0].id);
  const secondRow = rowOf('second'), secondImg = imgOf('second');
  const thirdRow = rowOf('third'), thirdImg = imgOf('third');
  expect(mountThumbnail).toHaveBeenCalledTimes(3);

  // 修改排在最后且跨分组的笔记：它移到最前，其余行与所有未变缩略图 DOM 元素保持原样不重建。
  await book.save('# 第三篇改了\n\n![](c.png)', 'third');
  sidebar.noteSaved('third');
  expect(document.querySelector<HTMLElement>('.note-row')!.dataset.noteId).toBe('third');
  expect(rowOf(book.data.notes[0].id)).toBe(firstRow);
  expect(imgOf(book.data.notes[0].id)).toBe(firstImg);
  expect(rowOf('second')).toBe(secondRow);
  expect(imgOf('second')).toBe(secondImg);
  expect(rowOf('third')).toBe(thirdRow);
  expect(imgOf('third')).toBe(thirdImg);
  expect(mountThumbnail).toHaveBeenCalledTimes(3);
  expect(cleanups.get(book.data.notes[0].id)).not.toHaveBeenCalled();
  expect(cleanups.get('second')).not.toHaveBeenCalled();
  expect(cleanups.get('third')).not.toHaveBeenCalled();

  // 只修改第三篇的缩略图：仅重建第三篇缩略图，其它行不受影响。
  const oldThirdCleanup = cleanups.get('third')!;
  await book.save('# 第三篇换图\n\n![](c2.png)', 'third');
  sidebar.noteSaved('third');
  expect(oldThirdCleanup).toHaveBeenCalledTimes(1);
  expect(imgOf('third')).not.toBe(thirdImg);
  expect(imgOf('third').getAttribute('src')).toBe('qingyu-asset://third?path=c2.png');
  expect(imgOf(book.data.notes[0].id)).toBe(firstImg);
  expect(imgOf('second')).toBe(secondImg);
  expect(mountThumbnail).toHaveBeenCalledTimes(4);
});

it('remounts pending thumbnail placeholders on refresh without touching loaded thumbnails', () => {
  const book = new Notebook({ getItem: () => null, setItem: () => undefined }, '# 已加载\n\n![](ready.png)');
  book.data.notes.push({ ...book.current!, id: 'pending', title: '待下载', source: '# 待下载\n\n![](wait.png)' });
  let downloaded = false;
  const mountThumbnail = vi.fn((note: { id: string }, image: HTMLImageElement, row: HTMLElement, url: string) => {
    if (note.id === 'pending' && !downloaded) {
      image.hidden = true;
      const placeholder = document.createElement('span');
      placeholder.className = 'asset-image-placeholder note-row-thumbnail';
      row.append(placeholder);
      return () => { placeholder.remove(); };
    }
    image.src = url;
    return () => {};
  });
  const thumbnail = (note: { id: string; source: string }) => {
    const image = firstLocalImage(note.source);
    return image ? `qingyu-asset://${note.id}?path=${image}` : undefined;
  };
  const sidebar = createSidebar(() => book, {
    async select() { return true; }, async create() { return true; }, async save() { return true; },
    reload() {}, error: vi.fn(), thumbnail, mountThumbnail,
  });
  const rowOf = (id: string) => document.querySelector<HTMLElement>(`.note-row[data-note-id="${id}"]`)!;
  const readyImg = rowOf(book.data.notes[0].id).querySelector<HTMLImageElement>('img.note-row-thumbnail')!;
  expect(rowOf('pending').querySelector('.asset-image-placeholder')).not.toBeNull();
  expect(mountThumbnail).toHaveBeenCalledTimes(2);

  downloaded = true;
  sidebar.refresh();
  expect(rowOf(book.data.notes[0].id).querySelector('img.note-row-thumbnail')).toBe(readyImg);
  expect(rowOf('pending').querySelector('.asset-image-placeholder')).toBeNull();
  expect(rowOf('pending').querySelector<HTMLImageElement>('img.note-row-thumbnail')!.getAttribute('src')).toBe('qingyu-asset://pending?path=wait.png');
  expect(mountThumbnail).toHaveBeenCalledTimes(3);
});
