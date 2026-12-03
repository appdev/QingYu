import { describe, expect, it, vi, beforeEach } from 'vitest';

const invokeMock = vi.fn();
vi.mock('@tauri-apps/api/core', () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

import { Notebook, visibleNotes } from '../src/notebook';
import { noteFirstImage, noteSummary, noteTitle } from '../src/document-text';

function memoryStorage() {
  const map = new Map<string, string>();
  return {
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => { map.set(key, value); },
  };
}

describe('slim library lazy body loading & Rust search', () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it('opens slim snapshot, renders summaries without body, lazy-loads on select, and searches via Rust', async () => {
    const bodies: Record<string, string> = {
      n1: '# 活跃笔记\n\n第一篇正文',
      n2: '# 远端大笔记\n\n里面藏着 HiddenKeyword 和一张图\n![cover](assets/a.png)',
    };

    invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === 'library_open' && args?.slim === true) {
        return {
          root: '/vault',
          revision: 1,
          trashed_folders: [],
          library: {
            version: 1,
            activeId: 'n1',
            folders: [{ id: 'default', name: '备忘录' }],
            notes: [
              {
                id: 'n1', folderId: 'default', source: bodies.n1, createdAt: 100, updatedAt: 200,
                sourceLoaded: true, previewTitle: '活跃笔记', summary: '第一篇正文', byteLen: bodies.n1.length,
              },
              {
                id: 'n2', folderId: 'default', source: '', createdAt: 100, updatedAt: 150,
                sourceLoaded: false, previewTitle: '远端大笔记', summary: '里面藏着 HiddenKeyword 和一张图',
                firstImage: 'assets/a.png', byteLen: bodies.n2.length,
              },
            ],
          },
        };
      }
      if (cmd === 'library_search') {
        expect(args?.query).toBe('HiddenKeyword');
        return ['n2'];
      }
      if (cmd === 'library_read_note') {
        const id = String(args?.noteId);
        return { id, source: bodies[id], updatedAt: 150, readOnly: false, byteLen: bodies[id].length };
      }
      if (cmd === 'library_read_notes') {
        return Object.entries(bodies).map(([id, source]) => ({
          id, source, updatedAt: 150, readOnly: false, byteLen: source.length,
        }));
      }
      throw new Error(`unexpected command: ${cmd}`);
    });

    const book = new Notebook(memoryStorage(), '');
    await book.openFiles();
    expect(book.isSlim).toBe(true);

    // 1. n2 正文未拉入 JS 内存，但标题/摘要/首图可正常渲染
    const n2 = book.data.notes.find(n => n.id === 'n2')!;
    expect(n2.source).toBe('');
    expect(n2.sourceLoaded).toBe(false);
    expect(noteTitle(n2)).toBe('远端大笔记');
    expect(noteSummary(n2)).toBe('里面藏着 HiddenKeyword 和一张图');
    expect(noteFirstImage(n2)).toBe('assets/a.png');

    // 2. Rust 全文搜索在不加载 n2 正文的情况下直接命中 n2
    const hits = await book.searchNoteIds('HiddenKeyword');
    expect(hits?.has('n2')).toBe(true);
    const shown = visibleNotes(book.data, null, 'HiddenKeyword', false, undefined, hits);
    expect(shown.map(n => n.id)).toEqual(['n2']);

    // 3. 选中 n2 时自动按需拉取正文
    await book.select('n2');
    expect(book.current?.id).toBe('n2');
    expect(book.current?.sourceLoaded).toBe(true);
    expect(book.current?.source).toContain('HiddenKeyword');
  });

  it('evicts oldest loaded bodies beyond LRU cap while preserving metadata', async () => {
    const notes = Array.from({ length: 24 }, (_, idx) => {
      const id = `n${idx}`;
      return {
        id,
        folderId: 'default',
        source: idx === 0 ? `# 标题 ${idx}\n\n正文 ${idx}` : '',
        createdAt: idx + 1,
        updatedAt: idx + 1,
        sourceLoaded: idx === 0,
        previewTitle: `标题 ${idx}`,
        summary: `正文 ${idx}`,
        byteLen: 32,
      };
    });

    invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === 'library_open' && args?.slim === true) {
        return {
          root: '/vault',
          revision: 1,
          trashed_folders: [],
          library: { version: 1, activeId: 'n0', folders: [{ id: 'default', name: '备忘录' }], notes },
        };
      }
      if (cmd === 'library_read_note') {
        const id = String(args?.noteId);
        return { id, source: `# 标题 ${id}\n\n正文 ${id}`, updatedAt: 100, readOnly: false, byteLen: 32 };
      }
      throw new Error(`unexpected command: ${cmd}`);
    });

    const book = new Notebook(memoryStorage(), '');
    await book.openFiles();
    for (let i = 1; i < 24; i++) {
      await book.select(`n${i}`);
    }
    const loadedCount = book.data.notes.filter(n => n.sourceLoaded !== false).length;
    expect(loadedCount).toBeLessThanOrEqual(20);
    // 最早的 n0 应已被淘汰释放正文，但标题和摘要仍在
    const n0 = book.data.notes.find(n => n.id === 'n0')!;
    expect(n0.sourceLoaded).toBe(false);
    expect(n0.source).toBe('');
    expect(noteTitle(n0)).toBe('标题 0');
  });

  it('never evicts active memo bodies during LRU eviction', async () => {
    const notes = [
      ...Array.from({ length: 24 }, (_, idx) => ({
        id: `n${idx}`,
        folderId: 'default',
        source: idx === 0 ? `# 标题 ${idx}\n\n正文 ${idx}` : '',
        createdAt: idx + 1,
        updatedAt: idx + 1,
        sourceLoaded: idx === 0,
        previewTitle: `标题 ${idx}`,
        summary: `正文 ${idx}`,
        byteLen: 32,
      })),
      {
        id: 'm1',
        folderId: 'memos',
        source: '一条随记 #标签',
        createdAt: 100,
        updatedAt: 100,
        sourceLoaded: true,
        previewTitle: '一条随记 #标签',
        summary: '',
        byteLen: 20,
      },
    ];

    invokeMock.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === 'library_open' && args?.slim === true) {
        return {
          root: '/vault',
          revision: 1,
          trashed_folders: [],
          library: {
            version: 1,
            activeId: 'n0',
            folders: [{ id: 'default', name: '备忘录' }, { id: 'memos', name: '随记', path: '随记' }],
            notes,
          },
        };
      }
      if (cmd === 'library_read_note') {
        const id = String(args?.noteId);
        return { id, source: `# 标题 ${id}\n\n正文 ${id}`, updatedAt: 100, readOnly: false, byteLen: 32 };
      }
      throw new Error(`unexpected command: ${cmd}`);
    });

    const book = new Notebook(memoryStorage(), '');
    await book.openFiles();
    for (let i = 1; i < 24; i++) {
      await book.select(`n${i}`);
    }
    const memo = book.data.notes.find(n => n.id === 'm1')!;
    expect(memo.sourceLoaded).toBe(true);
    expect(memo.source).toBe('一条随记 #标签');
  });
});
