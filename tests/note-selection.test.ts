// @vitest-environment jsdom
import './fixtures/chinese-ui';
import { readFileSync } from 'node:fs';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { Notebook } from '../src/notebook';
import { createSidebar } from '../src/sidebar';
import { dismissPopupMenu } from '../src/popup-menu';

vi.hoisted(() => { vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {} })); });

beforeEach(() => {
  document.body.innerHTML = readFileSync('index.html', 'utf8').match(/<body[^>]*>([\s\S]*)<\/body>/)![1];
  localStorage.clear();
  history.replaceState(null, '');
  vi.stubGlobal('CSS', { escape: (value: string) => value });
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {} }));
});
afterEach(() => { dismissPopupMenu(); document.body.replaceChildren(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

function fixture(mobile = false) {
  const book = new Notebook({ getItem: () => null, setItem() {} }, '# First');
  const initial = book.current;
  const notes = Array.from({ length: 5 }, (_, index) => ({
    ...initial, id: `${initial.id}-${index}`, title: `Note ${index}`, source: `# Note ${index}`,
    createdAt: Date.now() - index * 10 * 864e5,
    updatedAt: Date.now() - index * 10 * 864e5,
  }));
  book.data.notes = notes;
  book.data.activeId = notes[0].id;
  book.data.folders.push({ id: 'target', name: '目标目录' });
  const save = vi.fn(async () => true), error = vi.fn(), noteRenamed = vi.fn();
  const select = vi.fn(async (id: string | null) => { if (!await save()) return false; if (id) await book.select(id); return true; });
  const sidebar = createSidebar(() => book, { select, save, error, noteRenamed, async create() { return true; }, reload() {} }, mobile);
  const row = (index: number) => document.querySelector<HTMLButtonElement>(`.note-row[data-note-id="${notes[index].id}"]`)!;
  const selected = () => [...document.querySelectorAll<HTMLElement>('.note-row[aria-selected=true]')].map(row => row.dataset.noteId);
  const click = (index: number, init: MouseEventInit = {}) => row(index).dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, ...init }));
  const menu = (index: number) => row(index).dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  const item = (label: string) => document.querySelector<HTMLButtonElement>(`[role=menuitem][aria-label="${label}"]`)!;
  return { book, notes, sidebar, save, error, select, noteRenamed, row, selected, click, menu, item };
}

it('labels root notes as All Notes and preserves a real folder called 备忘录', async () => {
  const { book, notes, sidebar, row, click } = fixture();
  const location = document.querySelector('#note-location')!;
  const rowFolder = (index: number) => row(index).querySelector('.note-row-folder')?.textContent?.trim();
  expect(location.textContent).toBe('全部笔记');
  expect(rowFolder(0)).toBe('全部笔记');

  book.data.folders = [{ id: 'legacy-root', name: '备忘录', path: '' }, { id: 'real-folder', name: '备忘录', path: '备忘录' }];
  notes.forEach(note => { note.folderId = 'legacy-root'; });
  notes[1].folderId = 'real-folder';
  sidebar.refresh();
  expect(rowFolder(0)).toBe('全部笔记');
  expect(rowFolder(1)).toBe('备忘录');
  expect(document.querySelector('.folder-row[data-folder-id="real-folder"]')?.textContent).toContain('备忘录');
  click(1);
  await vi.waitFor(() => expect(location.textContent).toBe('备忘录'));
  click(0);
  await vi.waitFor(() => expect(location.textContent).toBe('全部笔记'));
});

it('selects and shrinks a Shift range across date groups without opening another note', async () => {
  const { notes, sidebar, selected, click, select } = fixture();
  expect(document.querySelector('#notes-list')!.getAttribute('aria-multiselectable')).toBe('true');
  click(3, { shiftKey: true });
  expect(selected()).toEqual(notes.slice(0, 4).map(note => note.id));
  sidebar.refresh();
  expect(selected()).toHaveLength(4);
  click(1, { shiftKey: true });
  expect(selected()).toEqual(notes.slice(0, 2).map(note => note.id));
  expect(select).not.toHaveBeenCalled();
});

it.each(['metaKey', 'ctrlKey'])('toggles separate notes with %s and plain click returns to one note', async modifier => {
  const { notes, selected, click, select } = fixture();
  click(3, { [modifier]: true });
  expect(selected()).toEqual([notes[0].id, notes[3].id]);
  click(0, { [modifier]: true });
  expect(selected()).toEqual([notes[3].id]);
  click(3, { [modifier]: true });
  expect(selected()).toEqual([]);
  click(2);
  // 普通点击先画高亮，下一帧再切换笔记。
  expect(selected()).toEqual([notes[2].id]);
  await vi.waitFor(() => expect(select).toHaveBeenCalledOnce());
  expect(select).toHaveBeenCalledWith(notes[2].id);
  expect(selected()).toEqual([notes[2].id]);
});

it('keeps the range when opening a different note fails to save', async () => {
  const { click, save, selected } = fixture();
  click(2, { shiftKey: true });
  save.mockResolvedValue(false);
  click(4);
  await vi.waitFor(() => expect(save).toHaveBeenCalled());
  expect(selected()).toHaveLength(3);
});

it('clears hidden selections on search and folder changes, and follows the visible sort order', async () => {
  const { notes, book, sidebar, click, selected } = fixture();
  click(3, { shiftKey: true });
  sidebar.searchAll('Note 2');
  expect(selected()).toEqual([]);
  click(2, { shiftKey: true });
  expect(selected()).toEqual([notes[2].id]);
  sidebar.searchAll('');
  expect(selected()).toEqual([notes[0].id]);
  book.data.notes[4].pinned = true;
  sidebar.refresh();
  click(4, { shiftKey: true });
  expect(selected()).toEqual([notes[4].id, notes[0].id]);
  document.querySelector<HTMLButtonElement>('.folder-row[data-folder-id="target"]')!.click();
  await vi.waitFor(() => expect(document.querySelector('#notes-list .note-row')).toBeNull());
  expect(selected()).toEqual([]);
});

it('runs the Rust body search in slim mode when ⌘P hands a query over, and again after the notes change', async () => {
  const { book, notes, sidebar, row } = fixture();
  vi.spyOn(book, 'isSlim', 'get').mockReturnValue(true);
  let hits = [notes[3].id];
  const search = vi.spyOn(book, 'searchNoteIds').mockImplementation(async () => new Set(hits));
  sidebar.searchAll('只在正文里');
  await vi.waitFor(() => expect(row(3)).not.toBeNull());
  expect(search).toHaveBeenCalledTimes(1);
  hits = [notes[1].id];
  book.data = { ...book.data, notes: [...book.data.notes] };
  sidebar.refresh();
  await vi.waitFor(() => expect(row(1)).not.toBeNull());
  expect(row(3)).toBeNull();
  expect(search).toHaveBeenCalledTimes(2);
});

it('renames a note in its list row without opening it', async () => {
  const { book, notes, row, menu, item, select, noteRenamed } = fixture();
  const rename = vi.spyOn(book, 'renameNote').mockImplementation(async (id, title) => {
    book.data = { ...book.data, notes: book.data.notes.map(note => note.id === id ? { ...note, title, source: `# ${title}` } : note) };
  });
  menu(2);
  await vi.waitFor(() => expect(item('重命名')).not.toBeNull());
  item('重命名').click();
  const input = await vi.waitFor(() => {
    const found = document.querySelector<HTMLInputElement>('#notes-pane > .rename-note-row');
    expect(found).not.toBeNull();
    return found!;
  });
  expect(input.value).toBe('Note 2');
  // 输入框浮在行上，行本身不换、不搬子节点，只把标题藏起来。
  expect(row(2).dataset.renaming).toBe('');
  expect(row(2).tagName).toBe('BUTTON');
  expect(row(2).querySelector('.note-row-title')!.textContent).toBe('Note 2');
  expect(document.activeElement).toBe(input);
  expect(document.querySelector('#note-title input')).toBeNull();
  input.value = '新名字';
  input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  await vi.waitFor(() => expect(rename).toHaveBeenCalledWith(notes[2].id, '新名字'));
  // 改名前的正文交给编辑器那边比对，改的若是正打开的笔记就换成新正文。
  expect(noteRenamed).toHaveBeenCalledWith(notes[2].id, '# Note 2');
  await vi.waitFor(() => expect(row(2).querySelector('.note-row-title')!.textContent).toBe('新名字'));
  expect(document.querySelector('.rename-note-row')).toBeNull();
  expect(row(2).dataset.renaming).toBeUndefined();
  expect(select).not.toHaveBeenCalled();
  expect(book.data.activeId).toBe(notes[0].id);
});

it('closes the row rename and reports the error when the row is gone by the time the rename fails', async () => {
  const { book, notes, row, menu, item, error } = fixture();
  vi.spyOn(book, 'renameNote').mockImplementation(async () => {
    row(2).remove();
    throw new Error('文件名已被占用');
  });
  menu(2);
  await vi.waitFor(() => expect(item('重命名')).not.toBeNull());
  item('重命名').click();
  const input = await vi.waitFor(() => {
    const found = document.querySelector<HTMLInputElement>('.rename-note-row');
    expect(found).not.toBeNull();
    return found!;
  });
  input.value = '新名字';
  input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  await vi.waitFor(() => expect(error).toHaveBeenCalledWith('文件名已被占用'));
  expect(document.querySelector('.rename-note-row')).toBeNull();
  expect(notes[2].title).toBe('Note 2');
});

it('keeps the old name when the row rename is cancelled with Escape', async () => {
  const { book, notes, row, menu, item } = fixture();
  const rename = vi.spyOn(book, 'renameNote');
  menu(1);
  await vi.waitFor(() => expect(item('重命名')).not.toBeNull());
  item('重命名').click();
  const input = await vi.waitFor(() => {
    const found = document.querySelector<HTMLInputElement>('.rename-note-row');
    expect(found).not.toBeNull();
    return found!;
  });
  input.value = '不要';
  input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  expect(row(1).querySelector('.note-row-title')!.textContent).toBe('Note 1');
  expect(document.querySelector('.rename-note-row')).toBeNull();
  expect(row(1).dataset.renaming).toBeUndefined();
  expect(rename).not.toHaveBeenCalled();
  expect(notes[1].title).toBe('Note 1');
});

it('extends the selection with Shift and arrows and opens its menu from the keyboard', async () => {
  const { notes, row, selected, item } = fixture();
  row(0).focus();
  row(0).dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', shiftKey: true, bubbles: true, cancelable: true }));
  expect(selected()).toEqual(notes.slice(0, 2).map(note => note.id));
  expect(document.activeElement).toBe(row(1));
  row(1).dispatchEvent(new KeyboardEvent('keydown', { key: 'F10', shiftKey: true, bubbles: true, cancelable: true }));
  await vi.waitFor(() => expect(item('移动 2 篇笔记到…')).not.toBeNull());
  expect(item('删除 2 篇笔记')).not.toBeNull();
});

it('moves the selected notes using the existing folder submenu and leaves other notes intact', async () => {
  const { book, notes, click, menu, item, error } = fixture();
  book.data.notes[1].folderId = 'target';
  const move = vi.spyOn(book, 'moveNote');
  click(2, { shiftKey: true });
  menu(1);
  await vi.waitFor(() => expect(item('移动 3 篇笔记到…')).not.toBeNull());
  item('移动 3 篇笔记到…').click();
  item('目标目录').click();
  await vi.waitFor(() => expect(book.data.notes.slice(0, 3).every(note => note.folderId === 'target')).toBe(true));
  expect(move.mock.calls.map(([id]) => id)).toEqual([notes[0].id, notes[2].id]);
  expect(book.data.notes[3].folderId).toBe('default');
  expect(book.data.notes.map(note => note.source)).toEqual(notes.map(note => note.source));
  expect(error).not.toHaveBeenCalled();
});

it('only trashes the selected notes and respects a failed save', async () => {
  const { book, click, menu, item, save } = fixture();
  click(2, { shiftKey: true });
  menu(1);
  await vi.waitFor(() => expect(item('删除 3 篇笔记')).not.toBeNull());
  save.mockResolvedValue(false);
  item('删除 3 篇笔记').click();
  await vi.waitFor(() => expect(document.querySelector('.note-context-menu')).toBeNull());
  expect(book.data.notes.some(note => note.trashed)).toBe(false);
  save.mockResolvedValue(true);
  menu(1);
  await vi.waitFor(() => expect(item('删除 3 篇笔记')).not.toBeNull());
  item('删除 3 篇笔记').click();
  await vi.waitFor(() => expect(book.data.notes.filter(note => note.trashed)).toHaveLength(3));
  expect(book.data.notes.slice(3).every(note => !note.trashed)).toBe(true);
});

it('reports a partial batch failure and refreshes the rows to match saved data', async () => {
  const { book, notes, click, menu, item, error, row } = fixture();
  const trash = book.trashNote.bind(book);
  vi.spyOn(book, 'trashNote').mockImplementation((id, trashed) => id === notes[1].id ? Promise.reject(new Error('磁盘已满')) : trash(id, trashed));
  click(2, { shiftKey: true });
  menu(1);
  await vi.waitFor(() => expect(item('删除 3 篇笔记')).not.toBeNull());
  item('删除 3 篇笔记').click();
  await vi.waitFor(() => expect(error).toHaveBeenCalledWith(expect.stringContaining('已完成 1/3 篇')));
  expect(book.data.notes.map(note => Boolean(note.trashed))).toEqual([true, false, false, false, false]);
  expect(row(0)).toBeNull();
  expect(document.body.dataset.libraryBusy).toBe('false');
});

it('right clicking outside the selection returns to a single-note menu', async () => {
  const { notes, selected, click, menu, item } = fixture();
  click(2, { shiftKey: true });
  menu(4);
  await vi.waitFor(() => expect(item('移到废纸篓')).not.toBeNull());
  expect(selected()).toEqual([notes[4].id]);
  expect(item('删除 3 篇笔记')).toBeNull();
});

it('pins and unpins the same note on consecutive shortcut presses', async () => {
  const { book, row } = fixture();
  const shell = document.querySelector<HTMLElement>('#app-shell')!;
  const focus = HTMLElement.prototype.focus;
  // jsdom allows focusing descendants of an inert element.
  vi.spyOn(HTMLElement.prototype, 'focus').mockImplementation(function (this: HTMLElement, options) {
    if (!shell.inert || !shell.contains(this)) focus.call(this, options);
  });
  const pressPin = () => document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', {
    key: 'P', metaKey: true, shiftKey: true, bubbles: true, cancelable: true,
  }));
  row(0).focus();
  pressPin();
  await vi.waitFor(() => expect(book.current.pinned).toBe(true));
  expect(document.activeElement).toBe(row(0));
  pressPin();
  await vi.waitFor(() => expect(book.current.pinned).toBe(false));
});

it('uses the selected range for the existing delete shortcut', async () => {
  const { book, click, row } = fixture();
  click(2, { shiftKey: true });
  row(2).focus();
  row(2).dispatchEvent(new KeyboardEvent('keydown', { key: 'Backspace', metaKey: true, bubbles: true, cancelable: true }));
  await vi.waitFor(() => expect(book.data.notes.filter(note => note.trashed)).toHaveLength(3));
});

it('restores a range from the trash without changing the remaining trashed note', async () => {
  const { book, sidebar, click, menu, item, row } = fixture();
  for (const note of book.data.notes.slice(0, 3)) note.trashed = true;
  sidebar.refresh();
  document.querySelector<HTMLButtonElement>('.folder-row[data-trash=true]')!.click();
  await vi.waitFor(() => expect(row(0)).not.toBeNull());
  click(1, { shiftKey: true });
  menu(1);
  await vi.waitFor(() => expect(item('恢复 2 篇笔记')).not.toBeNull());
  item('恢复 2 篇笔记').click();
  await vi.waitFor(() => expect(book.data.notes.filter(note => note.trashed)).toHaveLength(1));
  expect(book.data.notes[2].trashed).toBe(true);
});

it('cancels a batch if the library changes while the draft is being saved', async () => {
  const { book, click, menu, item, save, error } = fixture();
  let root = '/original';
  vi.spyOn(book, 'root', 'get').mockImplementation(() => root);
  click(2, { shiftKey: true });
  menu(1);
  await vi.waitFor(() => expect(item('删除 3 篇笔记')).not.toBeNull());
  save.mockImplementation(async () => { root = '/other'; return true; });
  item('删除 3 篇笔记').click();
  await vi.waitFor(() => expect(error).toHaveBeenCalledWith(expect.stringContaining('笔记库已切换')));
  expect(book.data.notes.some(note => note.trashed)).toBe(false);
});

it('keeps a mobile list open when Shift selects notes with a hardware keyboard', async () => {
  const { click, selected, menu, item } = fixture(true);
  document.querySelector<HTMLButtonElement>('.folder-row')!.click();
  await vi.waitFor(() => expect(document.querySelector<HTMLElement>('#app-shell')!.dataset.mobilePage).toBe('notes'));
  click(2, { shiftKey: true });
  expect(selected()).toHaveLength(3);
  expect(document.querySelector<HTMLElement>('#app-shell')!.dataset.mobilePage).toBe('notes');
  menu(1);
  await vi.waitFor(() => expect(item('删除 3 篇笔记')).not.toBeNull());
  expect(document.querySelector('.context-preview')).toBeNull();
});

it('highlights the clicked note before switching and restores the old selection when switching fails', async () => {
  const { notes, selected, click, select } = fixture();
  let finish!: (ok: boolean) => void;
  select.mockImplementationOnce(() => new Promise<boolean>(resolve => { finish = resolve; }));
  click(2);
  expect(selected()).toEqual([notes[2].id]);
  expect(select).not.toHaveBeenCalled();
  await vi.waitFor(() => expect(select).toHaveBeenCalledWith(notes[2].id));
  expect(selected()).toEqual([notes[2].id]);
  finish(false);
  await vi.waitFor(() => expect(selected()).toEqual([notes[0].id]));
  // 只换当前笔记时沿用原来的行，不整列重建。
  const rowBefore = document.querySelector(`.note-row[data-note-id="${notes[1].id}"]`);
  click(1);
  await vi.waitFor(() => expect(selected()).toEqual([notes[1].id]));
  await vi.waitFor(() => expect(select).toHaveBeenCalledTimes(2));
  await new Promise(resolve => setTimeout(resolve, 0));
  expect(document.querySelector(`.note-row[data-note-id="${notes[1].id}"]`)).toBe(rowBefore);
});

it.each(['default', 'updatedAt'])('reuses saved rows and respects the %s order', async order => {
  if (order === 'updatedAt') localStorage.setItem('qingyu.note-order.v1', JSON.stringify({ key: order, reverse: false, grouped: true }));
  const { book, notes, sidebar } = fixture();
  const rowOf = (id: string) => document.querySelector<HTMLElement>(`.note-row[data-note-id="${id}"]`)!;
  const first = rowOf(notes[0].id), second = rowOf(notes[1].id);
  const firstSaveAt = Date.now();
  const clock = vi.spyOn(Date, 'now').mockReturnValue(firstSaveAt);
  await book.save('# 改过的标题\n新的摘要', notes[0].id);
  sidebar.noteSaved(notes[0].id);
  expect(rowOf(notes[0].id)).toBe(first);
  expect(first.querySelector('.note-row-title')!.textContent).toBe('改过的标题');
  expect(first.querySelector('.note-row-summary')!.textContent).toBe('新的摘要');
  // 创建时间排序保持原位；修改时间排序移到最前，两者都复用未变的行。
  clock.mockReturnValue(firstSaveAt + 1);
  await book.save('# 第二篇改了', notes[3].id);
  sidebar.noteSaved(notes[3].id);
  expect(rowOf(notes[1].id)).toBe(second);
  expect(document.querySelector<HTMLElement>('.note-row')!.dataset.noteId).toBe(notes[order === 'updatedAt' ? 3 : 0].id);
});

it('filters right away when idle and always applies the last term while typing fast', async () => {
  const { notes } = fixture();
  const search = document.querySelector<HTMLInputElement>('#note-search')!;
  const shown = () => [...document.querySelectorAll<HTMLElement>('.note-row')].map(row => row.dataset.noteId);
  await new Promise(resolve => setTimeout(resolve, 120));
  const type = (value: string) => { search.value = value; search.dispatchEvent(new Event('input')); };
  type('note 3');
  expect(shown()).toEqual([notes[3].id]);
  type('note 2'); type('note 1');
  await vi.waitFor(() => expect(shown()).toEqual([notes[1].id]));
  type('');
  await vi.waitFor(() => expect(shown()).toHaveLength(notes.length));
});
