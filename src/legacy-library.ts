import { noteText } from './document-text';
import { initialLibrary, validLibrary, type Library } from './notebook';

const libraryKey = 'qingyu.notebook.v1';
const draftKey = 'qingyu.draft.v1';

/**
 * 早期 App 把笔记存在 WebView 的 localStorage 里。这里只把它读出来交给 Rust：
 * Rust 仅在第一次建立文件笔记库时导入，并另存 `.qingyu/localStorage-backup.json`。
 * 读不到或格式不对时返回 null，由 Rust 放入语法指南，原数据不动。网页版不调用。
 */
export function legacyLibrarySeed(storage: Pick<Storage, 'getItem'> = localStorage): Library | null {
  try {
    const saved = storage.getItem(libraryKey);
    const draft = saved === null ? storage.getItem(draftKey) : null;
    const library: unknown = saved !== null ? JSON.parse(saved) : draft ? initialLibrary(draft) : null;
    if (!validLibrary(library)) return null;
    return { ...library, notes: library.notes.map(note => ({ ...note, title: note.title ?? (note.source.trim() ? noteText(note.source).title : undefined) })) };
  } catch { return null; }
}
