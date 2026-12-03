import { beforeEach, describe, expect, it, vi } from 'vitest';

const invokeMock = vi.fn();
vi.mock('@tauri-apps/api/core', () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

import { Notebook, type Note } from '../src/notebook';
import { foldText, plainMarkdownLine } from '../src/document-text';
import { findNoteRelations } from '../src/note-relations';

function memoryStorage() {
  const map = new Map<string, string>();
  return { getItem: (key: string) => map.get(key) ?? null, setItem: (key: string, value: string) => { map.set(key, value); } };
}

// 和 src-tauri/src/file_library/search.rs 的 plain_line_matches_frontend_rules 用同一组用例，两边规则必须一致。
it('keeps plainMarkdownLine and foldText in step with the Rust search index', () => {
  const cases: [string, string][] = [
    ['## 标题 **加粗**', '标题 加粗'],
    ['- [x] 完成 `code`', '完成 code'],
    ['12) 第十二项', '第十二项'],
    ['> 引用 <b>粗</b>', '引用 粗'],
    ['见 [[文件夹/笔记]] 和 [[笔记|别名|多余]]', '见 笔记 和 别名'],
    ['[[a/]]', 'a/'],
    ['[链接\\*](https://x.y) 后文', '链接 后文'],
    ['![图片|small](a.png)', '图片'],
    ['前文 ![图片|small](a.png)', '前文 图片|small'],
    ['a\\*b', 'a\\b'],
    ['﻿  文字  ', '文字'],
  ];
  for (const [input, expected] of cases) expect(plainMarkdownLine(input), input).toBe(expected);
  expect(foldText('Café ÅNGSTRÖM')).toBe('cafe angstrom');
  expect(foldText('ΟΔΟΣ ΣΑΣ')).toBe('οδος σας');
  expect(foldText('한')).toBe('\u1112\u1161\u11AB');
});

type Body = { id: string; source: string };
function slimNote(id: string, source: string, loaded: boolean, extra: Partial<Note> = {}): Note {
  return { id, folderId: 'default', source: loaded ? source : '', createdAt: 1, updatedAt: 1, sourceLoaded: loaded, byteLen: source.length, ...extra };
}

describe('cross-note features in slim mode', () => {
  const bodies: Record<string, string> = {
    target: '# 目标笔记\n\n正文',
    linker: '# 引用方\n\n见 [[目标笔记]]',
    mention: '# 提及方\n\n这里提到 目标笔记 一次',
    other: '# 无关\n\n别的内容',
  };
  let commits: Record<string, unknown>[] = [];

  beforeEach(() => {
    commits = [];
    invokeMock.mockReset();
    invokeMock.mockImplementation(async (cmd: string, args: Record<string, unknown> = {}) => {
      if (cmd === 'library_open') return { root: '/vault', revision: 1, trashed_folders: [], library: {
        version: 1, activeId: 'target', folders: [{ id: 'default', name: '备忘录' }],
        notes: [
          slimNote('target', bodies.target, true, { title: '目标笔记', followTitle: '目标笔记', path: '目标笔记.md', filename: '目标笔记.md' }),
          slimNote('linker', bodies.linker, false, { previewTitle: '引用方' }),
          slimNote('mention', bodies.mention, false, { previewTitle: '提及方' }),
          slimNote('other', bodies.other, false, { previewTitle: '无关' }),
        ] } };
      if (cmd === 'library_link_candidates') return args.needles && (args.needles as string[]).includes('目标笔记') ? ['linker', 'mention'] : ['linker'];
      if (cmd === 'library_read_notes') return (args.noteIds as string[]).map((id): Body & { updatedAt: number; readOnly: boolean; byteLen: number } =>
        ({ id, source: bodies[id], updatedAt: 1, readOnly: false, byteLen: bodies[id].length }));
      if (cmd === 'library_read_note') return { source: bodies[args.noteId as string], updatedAt: 1, readOnly: false, byteLen: 1 };
      if (cmd === 'library_text_search') return [{ id: 'other', lines: ['别的内容'], more: 0 }];
      if (cmd === 'library_commit' || cmd === 'library_command') {
        commits.push(args);
        return { root: '/vault', revision: 2, trashed_folders: [], library: args.next ?? { version: 1, activeId: 'target', folders: [{ id: 'default', name: '备忘录' }], notes: [
          slimNote('target', bodies.target, true, { title: '目标笔记', filename: '目标笔记.md', path: '目标笔记.md' }),
          slimNote('linker', bodies.linker, false, { previewTitle: '引用方' }),
          slimNote('mention', bodies.mention, false, { previewTitle: '提及方' }),
          slimNote('other', bodies.other, false, { previewTitle: '无关' }),
        ] } };
      }
      throw new Error(`unexpected command: ${cmd}`);
    });
  });

  it('finds links and mentions in unloaded notes without loading them into the library', async () => {
    const book = new Notebook('');
    await book.openFiles();
    const target = book.current!;
    const expand = (names: string[], needles: string[]) => book.withLinkCandidates(names, needles, { excludeId: target.id });
    const found = await findNoteRelations(book.data, target, new AbortController().signal, expand);
    expect(found.linked.map(note => note.id)).toEqual(['linker']);
    expect(found.mentions.map(note => note.id)).toEqual(['mention']);
    const candidates = invokeMock.mock.calls.find(([cmd]) => cmd === 'library_link_candidates')![1];
    expect(candidates).toMatchObject({ root: '/vault', linkNames: ['目标笔记', '备忘录/目标笔记'], excludeId: 'target' });
    // 只为扫描临时读的正文，不会留在笔记库里占内存。
    expect(book.data.notes.filter(note => note.sourceLoaded === false).map(note => note.id)).toEqual(['linker', 'mention', 'other']);
  });

  it('delegates confirmed title rename to Rust library_command without loading unloaded notes into JS', async () => {
    const book = new Notebook('');
    await book.openFiles();
    await book.save('# 新标题\n\n正文', 'target', undefined, true);
    expect(commits.at(-1)).toMatchObject({ command: { kind: 'confirmTitle', id: 'target', source: '# 新标题\n\n正文' }, slim: true });
    expect(invokeMock.mock.calls.some(([cmd]) => cmd === 'library_link_candidates' || cmd === 'library_read_notes')).toBe(false);
  });

  it('sends ⌘P body search to Rust with the memo folder excluded', async () => {
    const book = new Notebook('');
    await book.openFiles();
    expect(await book.textSearch('别的', ['target'], 'memos', 9)).toEqual([{ id: 'other', lines: ['别的内容'], more: 0 }]);
    expect(invokeMock).toHaveBeenLastCalledWith('library_text_search', { root: '/vault', query: '别的', excludeIds: ['target'], excludeFolderId: 'memos', limit: 9 });
  });

  it('renames an unloaded note via a single Rust library_command without pre-reading its body', async () => {
    const book = new Notebook('');
    await book.openFiles();
    await book.renameNote('other', '新名字');
    expect(commits.at(-1)).toMatchObject({ command: { kind: 'renameNote', id: 'other', title: '新名字' }, slim: true });
    expect(invokeMock.mock.calls.some(([cmd]) => cmd === 'library_read_note')).toBe(false);
  });

  it('drops bodies again when a command answers with a full snapshot', async () => {
    const book = new Notebook('');
    await book.openFiles();
    const full = { version: 1, activeId: 'target', folders: [{ id: 'default', name: '备忘录' }],
      notes: Object.entries(bodies).map(([id, source]) => ({ id, folderId: 'default', source, createdAt: 1, updatedAt: 1 })) };
    const slimReply = invokeMock.getMockImplementation()!;
    invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) =>
      cmd === 'library_command' ? { root: '/vault', revision: 3, trashed_folders: [], library: full } : slimReply(cmd, args));
    await book.renameNote('target', '目标笔记二');
    expect(book.revision).toBe(3);
    expect(book.data.notes.filter(note => note.sourceLoaded !== false).map(note => note.id)).toEqual(['target']);
    expect(book.data.notes.find(note => note.id === 'other')).toMatchObject({ source: '', previewTitle: '无关', summary: '别的内容' });
  });

  it('counts links written with the file name when it differs from the heading', async () => {
    const book = new Notebook('');
    await book.openFiles();
    const target = { ...book.current!, title: '文件名' };
    const expand = vi.fn(async (names: string[]) => ({ ...book.data, notes: book.data.notes.map(note => note.id === 'target' ? target
      : note.id === 'linker' ? { ...note, source: '# 引用方\n\n见 [[文件名]]', sourceLoaded: true } : note) }));
    const found = await findNoteRelations({ ...book.data, notes: book.data.notes.map(note => note.id === 'target' ? target : note) }, target, new AbortController().signal, expand);
    expect(expand.mock.calls[0][0]).toContain('文件名');
    expect(found.linked.map(note => note.id)).toEqual(['linker']);
  });
});
