// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
// jsdom 没有 matchMedia，preferences 在导入时就会用到。
vi.hoisted(() => { Object.assign(globalThis, { matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {}, addListener() {} }) }); });
import { readFileSync } from 'node:fs';
import { Notebook, type Note } from '../src/notebook';
import { buildGalleryRows, coverWidth, galleryMetrics, galleryNeighbor, galleryTier, rowIndexAt } from '../src/note-gallery';
import { createSidebar } from '../src/sidebar';

const note = (id: string): Note => ({ id, folderId: 'default', source: `# ${id}`, createdAt: 0, updatedAt: 0 });

describe('gallery layout', () => {
  it('uses the same three widths as the popup menu', () => {
    expect(galleryTier(779)).toBe('phone');
    expect(galleryTier(780)).toBe('tablet');
    expect(galleryTier(900)).toBe('tablet');
    expect(galleryTier(901)).toBe('desktop');
  });

  it('fits two cards on a phone and keeps cards a fixed size on wider windows', () => {
    // 375px 宽的 iPhone，列表左右各 16px 内边距，两列平分。
    expect(galleryMetrics(343, 'phone', false)).toMatchObject({ columns: 2, cardWidth: 165, thumbHeight: 122 });
    // 平板和桌面：卡片宽度、间距、左边距都固定，变宽只多放一列，余量留在右边，靠左排。
    for (const [width, columns] of [[984, 4], [1100, 5], [1252, 6]] as const) {
      const metrics = galleryMetrics(width, 'desktop', false, 10);
      expect(metrics).toMatchObject({ columns, cardWidth: 182, gap: 16 });
      // 笔记列表已有 10px 内边距，画廊再让 6px，左边距合起来正好等于间距。
      expect(metrics.inset + 10).toBe(metrics.gap);
    }
    // 聚合视图多一行文件夹，卡片高出一行。
    expect(galleryMetrics(900, 'desktop', true).cardHeight - galleryMetrics(900, 'desktop', false).cardHeight).toBe(18);
    // 窄到放不下两张固定宽度的卡片时才缩窄；再窄也至少两列。
    expect(galleryMetrics(300, 'desktop', false, 10)).toMatchObject({ columns: 2, cardWidth: 136 });
    expect(galleryMetrics(0, 'desktop', false).columns).toBe(2);
  });

  it('puts headers and partly filled rows in the row model', () => {
    const metrics = galleryMetrics(400, 'desktop', false);
    expect(metrics.columns).toBe(2);
    const { rows, height } = buildGalleryRows([
      { label: '置顶', notes: ['a', 'b', 'c'].map(note) },
      { label: '', notes: ['d'].map(note) },
    ], metrics);
    expect(rows.map(row => row.kind === 'header' ? row.label : row.notes.map(entry => entry.id).join(''))).toEqual(['置顶', 'ab', 'c', 'd']);
    expect(rows.map(row => row.kind === 'cards' ? row.first : -1)).toEqual([-1, 0, 2, 3]);
    expect(height).toBe(metrics.headerHeight + metrics.rowHeight * 3);
    expect(rowIndexAt(rows, 0)).toBe(0);
    expect(rowIndexAt(rows, metrics.headerHeight)).toBe(1);
    expect(rowIndexAt(rows, height + 10)).toBe(rows.length);
  });

  it('moves between cards like a grid and skips headers', () => {
    const metrics = galleryMetrics(650, 'desktop', false);
    expect(metrics.columns).toBe(3);
    const { rows } = buildGalleryRows([
      { label: '今天', notes: ['a', 'b', 'c', 'd'].map(note) },
      { label: '过去 7 天', notes: ['e', 'f', 'g'].map(note) },
    ], metrics);
    expect(galleryNeighbor(rows, 'b', 'ArrowDown')).toBe('d');
    expect(galleryNeighbor(rows, 'c', 'ArrowDown')).toBe('d');
    expect(galleryNeighbor(rows, 'd', 'ArrowDown')).toBe('e');
    expect(galleryNeighbor(rows, 'g', 'ArrowUp')).toBe('d');
    expect(galleryNeighbor(rows, 'c', 'ArrowRight')).toBe('d');
    expect(galleryNeighbor(rows, 'a', 'ArrowLeft')).toBe('a');
    expect(galleryNeighbor(rows, 'a', 'ArrowUp')).toBe('a');
    expect(galleryNeighbor(rows, 'd', 'Home')).toBe('a');
    expect(galleryNeighbor(rows, 'a', 'End')).toBe('g');
  });

  it('asks for covers in a few fixed widths', () => {
    expect(coverWidth(100, 1)).toBe(256);
    expect(coverWidth(183, 2)).toBe(384);
    expect(coverWidth(208, 2)).toBe(512);
    expect(coverWidth(500, 3)).toBe(768);
  });
});

describe('gallery in the sidebar', () => {
  beforeEach(() => {
    document.body.innerHTML = readFileSync('index.html', 'utf8').match(/<body[^>]*>([\s\S]*)<\/body>/)![1];
    localStorage.clear(); localStorage.setItem('qingyu.list.view', 'gallery');
    vi.stubGlobal('CSS', { escape: (text: string) => text });
  });
  afterEach(() => { document.body.replaceChildren(); vi.unstubAllGlobals(); });

  const setup = (sources: string[]) => {
    const book = new Notebook(sources[0]);
    sources.slice(1).forEach((source, index) => book.data.notes.push({ ...book.current!, id: `n${index}`, source, updatedAt: book.current!.updatedAt - index - 1 }));
    const actions = {
      select: vi.fn(async (id: string | null) => { if (id) book.data = { ...book.data, activeId: id }; return true; }),
      async create() { return true; }, async save() { return true; }, reload() {}, error: vi.fn(),
      galleryImage: vi.fn((entry: Note, source: string, width: number) => `qingyu-asset://${entry.id}?path=${source}&w=${width}`),
    };
    createSidebar(() => book, actions);
    const card = (id: string) => document.querySelector<HTMLElement>(`.gallery-card[data-note-id="${id}"]`)!;
    return { book, actions, card };
  };

  it('draws cards with a mini page, title and date instead of list rows', () => {
    const { book, card } = setup(['# 编辑器对照\n\n- 外层\n  - 内层\n- [x] 已完成', '纯文字笔记']);
    expect(document.querySelector('#app-shell')!.hasAttribute('data-gallery')).toBe(true);
    expect(document.querySelector('.note-row')).toBeNull();
    const first = card(book.data.notes[0].id);
    expect(first.querySelector('.gallery-title')!.textContent).toBe('编辑器对照');
    expect(first.getAttribute('role')).toBe('option');
    expect(first.getAttribute('aria-setsize')).toBe('2');
    const blocks = [...first.querySelectorAll<HTMLElement>('.gp-block')].map(block => `${block.dataset.kind}:${block.textContent}`);
    expect(blocks).toEqual(['heading:编辑器对照', 'bullet:外层', 'bullet:内层', 'task:已完成']);
    expect(first.querySelector('.gp-marker[data-checked]')).not.toBeNull();
    expect(card('n0').querySelector('.gallery-date time')).not.toBeNull();
  });

  it('shows the first picture as the cover and falls back to the mini page when it cannot load', () => {
    const { book, actions, card } = setup(['# 带图\n\n![](pic.png)\n\n正文']);
    const id = book.data.notes[0].id;
    const cover = card(id).querySelector<HTMLImageElement>('img.gallery-cover')!;
    expect(cover.getAttribute('src')).toBe(`qingyu-asset://${id}?path=pic.png&w=256`);
    expect(actions.galleryImage).toHaveBeenCalledWith(expect.objectContaining({ id }), 'pic.png', 256);
    cover.dispatchEvent(new Event('error'));
    expect(card(id).querySelector('img.gallery-cover')).toBeNull();
    expect(card(id).querySelector('.gallery-page')).not.toBeNull();
  });

  it('selects on a mouse click, opens on a double click and returns to the gallery', async () => {
    const { book, actions, card } = setup(['# 第一篇', '# 第二篇']);
    const shell = document.querySelector<HTMLElement>('#app-shell')!;
    const browsing = shell.dataset.sidebar;
    const target = card('n0');
    target.dispatchEvent(Object.assign(new MouseEvent('pointerdown', { bubbles: true }), { pointerType: 'mouse' }));
    target.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }));
    await Promise.resolve();
    expect(actions.select).not.toHaveBeenCalled();
    expect(target.getAttribute('aria-selected')).toBe('true');
    expect(card(book.data.notes[0].id).getAttribute('aria-selected')).toBe('false');

    target.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
    await vi.waitFor(() => expect(actions.select).toHaveBeenCalledWith('n0'));
    // 打开后文件夹栏不动，画廊的位置换成编辑区，标题栏左侧是「返回」，不显示笔记历史的前进后退。
    await vi.waitFor(() => expect(shell.hasAttribute('data-gallery-note')).toBe(true));
    expect(shell.dataset.sidebar).toBe(browsing);
    const back = document.querySelector<HTMLButtonElement>('#gallery-back')!;
    expect(back.hidden).toBe(false);

    back.click();
    expect(shell.hasAttribute('data-gallery-note')).toBe(false);
    expect(back.hidden).toBe(true);
    expect(shell.dataset.sidebar).toBe(browsing);
    expect(card('n0').getAttribute('aria-selected')).toBe('true');
  });

  it('opens a note picked elsewhere, such as from quick open', async () => {
    const { book } = setup(['# 第一篇', '# 第二篇']);
    const shell = document.querySelector<HTMLElement>('#app-shell')!;
    expect(shell.dataset.sidebar).not.toBe('note');
    // 快速打开之类的入口换了当前笔记，之后刷新侧栏：画廊切到这篇笔记。
    book.data = { ...book.data, activeId: 'n0' };
    window.dispatchEvent(new StorageEvent('storage', { key: null }));
    expect(shell.hasAttribute('data-gallery-note')).toBe(true);
  });

  it('clears the selection when clicking the empty space between cards', async () => {
    const { card } = setup(['# 第一篇', '# 第二篇']);
    card('n0').dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }));
    await Promise.resolve();
    expect(card('n0').getAttribute('aria-selected')).toBe('true');
    document.querySelector('.note-gallery')!.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }));
    expect(document.querySelectorAll('.gallery-card[aria-selected="true"]')).toHaveLength(0);
  });

  it('greys the selection while the window is in the background', () => {
    setup(['# 第一篇']);
    const canvas = document.querySelector('.note-gallery')!;
    vi.spyOn(document, 'hasFocus').mockReturnValue(false);
    window.dispatchEvent(new Event('blur'));
    expect(canvas.hasAttribute('data-inactive')).toBe(true);
    vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    window.dispatchEvent(new Event('focus'));
    expect(canvas.hasAttribute('data-inactive')).toBe(false);
  });

  it('returns to the gallery of the folder that was clicked, even when that swaps the current note', async () => {
    const { book, actions } = setup(['# 第一篇', '# 第二篇']);
    const shell = document.querySelector<HTMLElement>('#app-shell')!;
    // 让「全部」之外的文件夹只有第二篇，切过去时侧栏会顺带把当前笔记换成它。
    book.data = { ...book.data, folders: [...book.data.folders, { id: 'f', name: '项目', path: '项目' }], notes: book.data.notes.map(entry => entry.id === 'n0' ? { ...entry, folderId: 'f' } : entry) };
    window.dispatchEvent(new StorageEvent('storage', { key: null }));
    // 先在画廊里打开第一篇，再点文件夹：回到那个文件夹的画廊。
    document.querySelector<HTMLElement>(`.gallery-card[data-note-id="${book.data.notes[0].id}"]`)!.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
    await vi.waitFor(() => expect(shell.hasAttribute('data-gallery-note')).toBe(true));
    document.querySelector<HTMLButtonElement>('.folder-row[data-folder-id="f"]')!.click();
    await vi.waitFor(() => expect(actions.select).toHaveBeenCalledWith('n0'));
    await vi.waitFor(() => expect(document.querySelector('#notes-heading')!.textContent).toBe('项目'));
    expect(shell.hasAttribute('data-gallery-note')).toBe(false);
  });

  it('switches back to list rows when another window changes the view', () => {
    const { book } = setup(['# 第一篇']);
    localStorage.setItem('qingyu.list.view', 'list');
    window.dispatchEvent(new StorageEvent('storage', { key: 'qingyu.list.view', newValue: 'list' }));
    expect(document.querySelector('.note-gallery')).toBeNull();
    expect(document.querySelector(`.note-row[data-note-id="${book.data.notes[0].id}"]`)).not.toBeNull();
    expect(document.querySelector('#app-shell')!.hasAttribute('data-gallery')).toBe(false);
  });
});
