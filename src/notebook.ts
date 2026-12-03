import { foldText, noteMatches, noteText, noteTitle, replaceFirstTitleLine } from './document-text';
import { dailyDateKey, dailyFolderName, dailyNoteId, dailyTitle, findDailyNote, type DailyNoteSettings } from './daily-note';
import type { State } from './vendor/mdsync/core';
import { invoke } from '@tauri-apps/api/core';
import type { AssetPlaceholders, AssetStat, AssetSync, StagedAsset } from './sync-files';
import { ServerLibrary, ServerVersionConflict, type ServerSnapshot } from './server-library';
import { uiText } from './ui-language';
import { noteLinkKeys, retargetNoteLinks } from './note-links';
import { findMemoFolder, isInsideMemoFolder, isMemo, isMemoFolderName, memoFileTitle, memoFolderName } from './memo';
import { rebaseMarkdownLocalLinks } from './vendor/markra/markdown/links';

export type Folder = { id: string; name: string; path?: string };
// 分享状态只记在元数据里；没有 share 等同于未分享。
export type NoteShare = { status: 'shared' | 'unshared'; url?: string };
// followTitle records the last confirmed filename stem before collision suffixes.
export type Note = { id: string; folderId: string; source: string; createdAt: number; updatedAt: number; conflictOf?: string; title?: string; pinned?: boolean; trashed?: boolean; path?: string; filename?: string; readOnly?: boolean; share?: NoteShare; followTitle?: string; sourceLoaded?: boolean; previewTitle?: string; summary?: string; firstImage?: string; byteLen?: number };
type NoteBodyReply = { id: string; source: string; updatedAt: number; readOnly: boolean; byteLen: number };
type TextHitReply = { id: string; lines: string[]; more: number };
const MAX_LOADED_BODIES = 20;

/** 还没写过一个字的新笔记：正文完全为空、不在废纸篓、可以编辑。 */
export function isBlankNote(note: Note | undefined, source = note?.source ?? '') {
  return Boolean(note) && !note!.trashed && !note!.readOnly && source === '';
}
// 废纸篓里的笔记不显示分享标记。
export const isShared = (note: Pick<Note, 'share' | 'trashed'>) => note.share?.status === 'shared' && !note.trashed;
export function validShare(share: unknown): share is NoteShare {
  if (!share || typeof share !== 'object') return false;
  const { status, url } = share as NoteShare;
  if (status !== 'shared' && status !== 'unshared') return false;
  if (url === undefined) return true;
  if (typeof url !== 'string' || url.length > 2048) return false;
  try { return ['http:', 'https:'].includes(new URL(url).protocol); } catch { return false; }
}
export { noteTitle } from './document-text';
type LocalNoteName = { title: string | null; filename: string | null; localTitle: string; localFilename: string };
type LocalFolderName = { name: string; path: string | null; localName: string; localPath: string };
export type Checkpoint = { target: string; state: State; cloudBinding?: string; localNoteNames?: Record<string, LocalNoteName>; localFolderNames?: Record<string, LocalFolderName> } & ({ version: 1 } | {
  version: 2; placeholderCount: number; placeholderDigest?: string;
});
export type Library = { version: 1; folders: Folder[]; notes: Note[]; activeId: string; sync?: Checkpoint };
export type EditorBuffer = { noteId: string; source: string };
export type NoteVersion = { id: string; updatedAt: number };
type FileSnapshot = { library: Library; root: string; revision: number; trashed_folders?: string[] };
type CommandReply = FileSnapshot & { noteId?: string; created?: boolean };
type NoteCommand =
  | { kind: 'createNote'; id?: string; folderId: string; title: string; source: string; createdAt?: number; activate?: boolean }
  | { kind: 'togglePin'; id: string }
  | { kind: 'trashNote'; id: string; trashed: boolean }
  | { kind: 'moveNote'; id: string; folderId: string; source?: string }
  | { kind: 'setShare'; id: string; share: NoteShare }
  | { kind: 'duplicateNote'; id: string; newId?: string }
  | { kind: 'createMemo'; source: string; stem: string; nowMs?: number }
  | { kind: 'openToday'; todayFolder: string; dateKey: string; title: string; longTitle: string; dayStartMs: number; dayEndMs: number; nowMs?: number; activate?: boolean }
  | { kind: 'renameNote'; id: string; title: string }
  | { kind: 'confirmTitle'; id: string; source: string; expectedSource?: string };
/** 保存正文时，窗口里的笔记库还是最新的就只回传这一篇，别处改过才回整份快照。 */
type SavedNote = FileSnapshot | { root: string; revision: number; note: Note };
export const assetConflictError = '同步期间本地附件发生变化，已保留新文件，请再次同步';
export class SyncSnapshotChanged extends Error {
  constructor() { super('同步期间本机笔记发生变化，已保留新内容，请再次同步'); }
}
export class NoteSaveConflict extends Error {}

function encodeAsset(bytes: Uint8Array) {
  const encoded: string[] = [];
  const chunkSize = 3 * 8192;
  for (let offset = 0; offset < bytes.length; offset += chunkSize) {
    encoded.push(btoa(String.fromCharCode(...bytes.subarray(offset, offset + chunkSize))));
  }
  return encoded.join('');
}

export function initialLibrary(source: string): Library {
  const now = Date.now(), id = crypto.randomUUID();
  return { version: 1, folders: [{ id: 'default', name: '备忘录' }], notes: [{ id, folderId: 'default', source, createdAt: now, updatedAt: now }], activeId: id };
}

export function libraryValidationError(value: unknown): string | null {
  if (!value || typeof value !== 'object') return 'library is not an object';
  const data = value as Library;
  if (data.version !== 1) return `unsupported library version: ${String(data.version)}`;
  if (!Array.isArray(data.folders) || !data.folders.length) return 'library has no folders';
  if (!Array.isArray(data.notes)) return 'library notes is not an array';
  const folders = new Set<string>(), notes = new Set<string>();
  for (const folder of data.folders) {
    if (!folder || typeof folder.id !== 'string' || !folder.id || folder.id.length > 500) return `invalid folder id: ${JSON.stringify(folder?.id)}`;
    if (folders.has(folder.id)) return `duplicate folder id: "${folder.id}"`;
    if (typeof folder.name !== 'string' || !folder.name.trim()) return `folder "${folder.id}" has invalid name: ${JSON.stringify(folder.name)}`;
    folders.add(folder.id);
  }
  for (const note of data.notes) {
    if (!note || typeof note.id !== 'string' || !note.id || note.id.length > 500) return `invalid note id: ${JSON.stringify(note?.id)}`;
    if (notes.has(note.id)) return `duplicate note id: "${note.id}"`;
    if (!folders.has(note.folderId)) return `note "${note.id}" (${JSON.stringify(note.title ?? note.filename ?? '')}) references missing folder "${String(note.folderId)}"`;
    if (typeof note.source !== 'string') return `note "${note.id}" has non-string source`;
    if (!Number.isFinite(note.createdAt) || !Number.isFinite(new Date(note.createdAt).getTime())) return `note "${note.id}" has invalid createdAt: ${String(note.createdAt)}`;
    if (!Number.isFinite(note.updatedAt) || !Number.isFinite(new Date(note.updatedAt).getTime())) return `note "${note.id}" has invalid updatedAt: ${String(note.updatedAt)}`;
    if (note.conflictOf !== undefined && (typeof note.conflictOf !== 'string' || !note.conflictOf)) return `note "${note.id}" has invalid conflictOf: ${JSON.stringify(note.conflictOf)}`;
    if (note.title !== undefined && (typeof note.title !== 'string' || !note.title.trim() || note.title.length > 500 || /[\r\n\0]/.test(note.title))) return `note "${note.id}" has invalid title: ${JSON.stringify(note.title)}`;
    if (note.pinned !== undefined && typeof note.pinned !== 'boolean') return `note "${note.id}" has invalid pinned: ${String(note.pinned)}`;
    if (note.trashed !== undefined && typeof note.trashed !== 'boolean') return `note "${note.id}" has invalid trashed: ${String(note.trashed)}`;
    if (note.share !== undefined && !validShare(note.share)) return `note "${note.id}" has invalid share: ${JSON.stringify(note.share)}`;
    if (note.followTitle !== undefined && (typeof note.followTitle !== 'string' || note.followTitle.length > 500)) return `note "${note.id}" has invalid followTitle: ${JSON.stringify(note.followTitle)}`;
    notes.add(note.id);
  }
  if (data.sync !== undefined) {
    const sync = data.sync, state = sync?.state, base = state?.baseline;
    if (!sync || (sync.version !== 1 && (sync.version !== 2 || !Number.isInteger(sync.placeholderCount) || sync.placeholderCount < 1 || sync.placeholderCount > 30_000)) ||
        typeof sync.target !== 'string' || !sync.target || !state || typeof state.deviceId !== 'string' ||
        !state.deviceId || (state.vaultId !== null && typeof state.vaultId !== 'string') || !state.hashCache || typeof state.hashCache !== 'object' ||
        (base !== null && (!base || base.version !== 3 || typeof base.snapshotId !== 'string' || typeof base.vaultId !== 'string' || !base.files || typeof base.files !== 'object' ||
          Object.values(base.files).some(entry => !entry || !/^[a-f0-9]{64}$/.test(entry.hash) || !Number.isFinite(entry.size) || entry.size < 0 || !Number.isFinite(entry.mtime))))) return 'invalid sync checkpoint state';
  }
  if (!notes.size ? data.activeId !== '' : !notes.has(data.activeId)) return `invalid activeId: ${JSON.stringify(data.activeId)}`;
  return null;
}

export function validLibrary(value: unknown): value is Library {
  return libraryValidationError(value) === null;
}

function logicalFolder(folder: Folder, names?: Record<string, LocalFolderName>): Folder {
  const alias = names && Object.hasOwn(names, folder.id) ? names[folder.id] : undefined;
  if (!alias || alias.localName !== folder.name || alias.localPath !== (folder.path ?? '')) return folder;
  const { path: _path, ...rest } = folder;
  return { ...rest, name: alias.name, ...(alias.path !== null ? { path: alias.path } : {}) };
}

function logicalNote(note: Note, names?: Record<string, LocalNoteName>): Note {
  const alias = names && Object.hasOwn(names, note.id) ? names[note.id] : undefined;
  return alias && alias.localTitle === note.title && alias.localFilename === note.filename
    ? { ...note, title: alias.title ?? undefined, filename: alias.filename ?? undefined } : note;
}

function canonicalFolder(folder: Folder, names?: Record<string, LocalFolderName>) {
  const resolved = logicalFolder(folder, names);
  return { id: resolved.id, name: resolved.name, ...(resolved.path !== undefined ? { path: resolved.path } : {}) };
}

function canonicalNote(note: Note, names?: Record<string, LocalNoteName>, includeLocal = false) {
  const meta = logicalNote(note, names);
  return {
    id: meta.id, folderId: meta.folderId, createdAt: meta.createdAt, updatedAt: meta.updatedAt, source: meta.source,
    ...(meta.conflictOf ? { conflictOf: meta.conflictOf } : {}),
    ...(meta.title !== undefined ? { title: meta.title } : {}),
    ...(meta.pinned !== undefined ? { pinned: meta.pinned } : {}),
    ...(meta.trashed !== undefined ? { trashed: meta.trashed } : {}),
    ...(meta.filename ? { filename: meta.filename } : {}),
    ...(meta.share ? { share: meta.share } : {}),
    ...(meta.followTitle !== undefined ? { followTitle: meta.followTitle } : {}),
    ...(includeLocal && meta.path !== undefined ? { path: meta.path } : {}),
    ...(includeLocal && meta.readOnly !== undefined ? { readOnly: meta.readOnly } : {}),
  };
}

function diffItemIds<T extends { id: string }>(
  before: readonly T[], after: readonly T[],
  normalizeBefore: (item: T) => unknown, normalizeAfter: (item: T) => unknown = normalizeBefore,
) {
  const previous = new Map(before.map(item => [item.id, JSON.stringify(normalizeBefore(item))]));
  const next = new Map(after.map(item => [item.id, JSON.stringify(normalizeAfter(item))]));
  const changed = new Set<string>();
  for (const [id, value] of previous) if (next.get(id) !== value) changed.add(id);
  for (const id of next.keys()) if (!previous.has(id)) changed.add(id);
  return changed;
}

function hasIntersection(a: ReadonlySet<string>, b: ReadonlySet<string>) {
  for (const id of a) if (b.has(id)) return true;
  return false;
}

function folderPathKey(folder: Folder) {
  return (folder.path ?? folder.name).toLowerCase();
}

function isNestedPath(child: string, parent: string) {
  if (!parent) return false;
  const prefix = parent.toLowerCase() + '/';
  return child.toLowerCase().startsWith(prefix);
}

/** 同步期间本地发生了不重叠的改动时，以 merged 为底叠加本地改动 L，保留未改动条目的逻辑名与别名映射。 */
export function mergeConcurrentSync(expected: Library, current: Library, merged: Library, assets?: AssetSync): Library | null {
  if (JSON.stringify(current.sync) !== JSON.stringify(expected.sync)) return null;
  const localFolderIds = diffItemIds(expected.folders, current.folders, folder => canonicalFolder(folder));
  const localNoteIds = diffItemIds(expected.notes, current.notes, note => canonicalNote(note, undefined, true));
  const remoteFolderIds = diffItemIds(
    expected.folders, merged.folders,
    folder => canonicalFolder(folder, expected.sync?.localFolderNames),
    folder => canonicalFolder(folder),
  );
  const remoteNoteIds = diffItemIds(
    expected.notes, merged.notes,
    note => canonicalNote(note, expected.sync?.localNoteNames),
    note => canonicalNote(note),
  );
  if (hasIntersection(localFolderIds, remoteFolderIds) || hasIntersection(localNoteIds, remoteNoteIds)) return null;

  // 本地路径发生变化的文件夹（改名、移动、删除）不能是本次同步附件路径的前缀，也不能成为远端新增/修改子文件夹的祖先。
  const expectedFolders = new Map(expected.folders.map(folder => [folder.id, folder]));
  const currentFolders = new Map(current.folders.map(folder => [folder.id, folder]));
  const mergedFolders = new Map(merged.folders.map(folder => [folder.id, folder]));
  const changedLocalPaths = new Set<string>();
  const deletedLocalPaths: string[] = [];
  for (const id of localFolderIds) {
    const before = expectedFolders.get(id), after = currentFolders.get(id);
    if (before && !after) {
      if (before.path) { changedLocalPaths.add(before.path); deletedLocalPaths.push(before.path); }
    } else if (before && after && (before.path ?? '') !== (after.path ?? '')) {
      if (before.path) changedLocalPaths.add(before.path);
      if (after.path) changedLocalPaths.add(after.path);
    }
  }
  if (changedLocalPaths.size && assets) {
    const assetPaths = [
      ...assets.writes.map(item => item.path),
      ...assets.deletes.map(item => item.path),
      ...Object.keys(assets.placeholders),
    ];
    for (const folderPath of changedLocalPaths) {
      if (assetPaths.some(path => isNestedPath(path, folderPath))) return null;
    }
  }
  const deletedRemotePaths: string[] = [];
  for (const id of remoteFolderIds) {
    const before = expectedFolders.get(id), after = mergedFolders.get(id);
    if (before && !after && before.path) deletedRemotePaths.push(before.path);
    if (after?.path && deletedLocalPaths.some(deleted => isNestedPath(after.path!, deleted))) return null;
  }
  for (const id of localFolderIds) {
    const after = currentFolders.get(id);
    if (after?.path && deletedRemotePaths.some(deleted => isNestedPath(after.path!, deleted))) return null;
  }

  // 以 merged 为底，将 L 中的条目从 current 覆写、新增或删除；插入前将仍匹配本机别名的条目还原为逻辑名，避免 Rust 重建别名表时丢失别名。
  const folderAliases = current.sync?.localFolderNames;
  const noteAliases = current.sync?.localNoteNames;
  const folders: Folder[] = [];
  const placedFolders = new Set<string>();
  for (const folder of merged.folders) {
    if (localFolderIds.has(folder.id)) {
      const replacement = currentFolders.get(folder.id);
      if (replacement) { folders.push(logicalFolder(replacement, folderAliases)); placedFolders.add(replacement.id); }
    } else {
      folders.push(folder);
      placedFolders.add(folder.id);
    }
  }
  for (const folder of current.folders) {
    if (localFolderIds.has(folder.id) && !placedFolders.has(folder.id)) folders.push(logicalFolder(folder, folderAliases));
  }

  const currentNotes = new Map(current.notes.map(note => [note.id, note]));
  const notes: Note[] = [];
  const placedNotes = new Set<string>();
  for (const note of merged.notes) {
    if (localNoteIds.has(note.id)) {
      const replacement = currentNotes.get(note.id);
      if (replacement) { notes.push(logicalNote(replacement, noteAliases)); placedNotes.add(replacement.id); }
    } else {
      notes.push(note);
      placedNotes.add(note.id);
    }
  }
  const addedLocalNotes = current.notes
    .filter(note => localNoteIds.has(note.id) && !placedNotes.has(note.id))
    .map(note => logicalNote(note, noteAliases));
  if (addedLocalNotes.length) notes.unshift(...addedLocalNotes);

  // 校验同父目录下无同名文件夹（按磁盘大小写不敏感规则比较路径）。
  const folderKeys = new Set<string>();
  for (const folder of folders) {
    const key = folderPathKey(folder);
    if (folderKeys.has(key)) return null;
    folderKeys.add(key);
  }

  const activeId = current.activeId && notes.some(note => note.id === current.activeId && !note.trashed)
    ? current.activeId
    : notes.some(note => note.id === merged.activeId) ? merged.activeId : notes[0]?.id ?? '';
  const next: Library = { version: 1, folders, notes, activeId };
  return validLibrary(next) ? next : null;
}

export class Notebook {
  data: Library;
  loadError: boolean;
  private persisted = false;
  private legacySeed: Library | null = null;
  private pending: Promise<unknown> = Promise.resolve();
  private disk?: { root: string; revision: number };
  // 磁盘笔记库的普通提交要把整个笔记库（含正文）传给 Rust 再传回来，还要落盘。切换笔记时只改内存，
  // 停下来 1.5 秒或保存、退出前再用 library_select 记下当前笔记，点击不用等磁盘。
  private unsavedActive?: string;
  private activeTimer?: ReturnType<typeof setTimeout>;
  private externalRevision = 0;
  external = false;
  noteWindow = false;
  private remote?: ServerLibrary;
  private slimMode = false;
  private loadedOrder: string[] = [];
  onLocalChange?: () => void;
  trashedFolders: readonly string[] = [];
  onSyncApply?: () => (applied: boolean) => void;
  get server() { return Boolean(this.remote); }
  get isSlim() { return this.slimMode && Boolean(this.disk) && !this.external && !this.remote; }
  /**
   * 笔记库只存在 Rust 端：App 走本机文件笔记库，网页版走部署的服务。
   * 构造时的内容只是打开前的占位，openFiles / openServer 之后换成后端快照；
   * 没接后端时提交只改内存，供单元测试使用，不写浏览器存储。
   */
  constructor(initial: Library | string = '') {
    this.data = typeof initial === 'string' ? initialLibrary(initial) : initial;
    this.loadError = false;
  }
  get current() { return this.data.notes.find(note => note.id === this.data.activeId)!; }
  get root() { return this.disk?.root; }
  get revision() { return this.disk?.revision ?? 0; }
  get hasNoteHistory() { return Boolean((this.disk || this.remote) && !this.external && !this.loadError); }
  noteVersions(noteId: string) {
    return this.remote?.noteVersions(noteId) ?? invoke<NoteVersion[]>('library_note_versions', { noteId });
  }
  noteVersion(noteId: string, version: string) {
    return this.remote?.noteVersion(noteId, version) ?? invoke<string>('library_note_version', { noteId, version });
  }
  async noteRelations(noteId: string): Promise<{ linked: { id: string; title: string; source: string; lines: { number: number; spots: { from: number; to: number }[]; text: string; marks: { from: number; to: number }[] }[] }[]; mentions: { id: string; title: string; source: string; lines: { number: number; spots: { from: number; to: number }[]; text: string; marks: { from: number; to: number }[] }[] }[] } | null> {
    if (this.external || this.loadError) return null;
    if (this.remote) return this.remote.noteRelations(noteId) as Promise<NonNullable<Awaited<ReturnType<Notebook['noteRelations']>>>>;
    if (!this.disk) return null;
    return invoke('library_note_relations', { root: this.disk.root, noteId });
  }
  restoreNoteVersion(noteId: string, version: string, expectedSource: string, root: string | undefined) { return this.run(async () => {
    if (!this.hasNoteHistory || root !== this.root || this.current?.id !== noteId) throw new Error('原笔记已切换，请重新打开版本历史');
    if (this.remote) {
      if (this.current.source !== expectedSource) throw new Error('笔记正文已更新，请重新打开版本历史');
      this.adoptServer(await this.remote.restoreNoteVersion(noteId, version));
    } else {
      this.adopt(await invoke<FileSnapshot>('library_restore_note_version', { root, noteId, version, expectedSource }));
    }
    this.externalRevision++;
  }); }
  importAttachment(id: string, upload: { name: string; bytes: number[] }): Promise<{ name: string; path: string; image: boolean }> { const root = this.root; return this.run(async () => {
    if (root !== this.root) throw new Error('笔记库位置已更改，未添加附件');
    const note = this.data.notes.find(note => note.id === id);
    if (!note || note.readOnly || note.trashed) throw new Error('此笔记不可添加附件');
    if (this.remote) return this.remote.importAttachment(id, upload);
    if (!this.disk) throw new Error('请先打开本地笔记库');
    return invoke('attachment_import', { id, upload });
  }); }
  importRemoteImage(id: string, url: string): Promise<{ name: string; path: string; image: boolean }> { const root = this.root; return this.run(async () => {
    if (root !== this.root) throw new Error('笔记库位置已更改，未下载图片');
    const note = this.data.notes.find(note => note.id === id);
    if (!note || note.readOnly || note.trashed) throw new Error('此笔记不可添加附件');
    if (this.remote) return this.remote.importRemoteImage(id, url);
    if (!this.disk) throw new Error('请先打开本地笔记库');
    return invoke('attachment_import_remote', { id, url });
  }); }
  async openServer() { this.remote = new ServerLibrary(); this.adoptServer(await this.remote.load()); }
  private adoptServer(snapshot: ServerSnapshot, activeId = this.data.activeId) {
    const notes = snapshot.notes;
    const library: Library = { version: 1, folders: snapshot.folders, notes,
      activeId: notes.some(note => note.id === activeId) ? activeId : (notes.find(note => !note.trashed) ?? notes[0])?.id ?? '' };
    if (!validLibrary(library)) throw new Error('服务器笔记库格式无效');
    this.data = library; this.remote!.accept(snapshot); this.persisted = true; this.loadError = false;
    this.trashedFolders = snapshot.trashedFolders ?? [];
  }
  /** 文件夹和废纸篓操作作用于整个笔记库；部署端刚同步过时先读回最新内容再做一次，和 App 总是基于最新笔记库操作一致。 */
  private async changeServer(change: () => Promise<ServerSnapshot>) {
    try { this.adoptServer(await change()); }
    catch (error) {
      if (!(error instanceof ServerVersionConflict)) throw error;
      this.adoptServer(await this.remote!.load());
      this.adoptServer(await change());
    }
  }
  stageDraft(source: string) { if (this.current) this.remote?.stageDraft(this.current.id, source, this.current.source); }
  refreshServer(ready: () => boolean, preferredId?: string) { return this.run(async () => {
    if (!this.remote || !ready()) return false;
    const snapshot = await this.remote.load();
    if (!ready()) return false;
    const previous = JSON.stringify(this.data); this.adoptServer(snapshot, preferredId);
    return previous !== JSON.stringify(this.data);
  }); }
  async attachExternal() {
    this.adopt(await invoke('workspace_snapshot')); this.external = true;
  }
  async attachNoteWindow() {
    const snapshot = await invoke<FileSnapshot>('workspace_note_snapshot');
    this.adopt(snapshot, snapshot.library.activeId);
    this.noteWindow = true;
  }
  activateExternal(path: string) { return this.run(async () => {
    if (!this.external || !this.disk) throw new Error('尚未打开外部文件目录');
    this.adopt(await invoke('workspace_activate_path', { path, revision: this.disk.revision }));
    this.externalRevision++;
  }); }
  /**
   * 打开本机文件笔记库。legacySeed 是早期版本留在 WebView 里的笔记，Rust 只在新建笔记库时导入并留备份；
   * 没有旧笔记时由 Rust 放入语法指南。失败后重试会沿用同一份。
   */
  async openFiles(legacySeed: Library | null = this.legacySeed) {
    this.legacySeed = legacySeed;
    try {
      const snapshot = await invoke<FileSnapshot>('library_open', { seed: legacySeed, slim: true });
      this.slimMode = snapshot.library.notes.some(note => typeof note.sourceLoaded === 'boolean');
      this.adopt(snapshot);
    }
    catch (error) { this.loadError = true; throw error; }
  }
  private touchLoaded(id: string) {
    if (!id) return;
    const memoFolderId = findMemoFolder(this.data)?.id;
    const target = this.data.notes.find(note => note.id === id);
    if (memoFolderId && target && !target.trashed && target.folderId === memoFolderId) return;
    this.loadedOrder = [id, ...this.loadedOrder.filter(entry => entry !== id)];
    if (this.loadedOrder.length > MAX_LOADED_BODIES) this.dropUnusedBodies();
  }
  /** 只留最近打开的几篇和随记的正文，其余换回摘要，正文需要时再从磁盘读。 */
  private dropUnusedBodies() {
    if (!this.isSlim) return;
    const memoFolderId = findMemoFolder(this.data)?.id;
    const keep = new Set(this.loadedOrder.slice(0, MAX_LOADED_BODIES));
    if (this.data.activeId) keep.add(this.data.activeId);
    let evicted = false;
    const notes = this.data.notes.map(note => {
      if (note.sourceLoaded === false || keep.has(note.id) || (memoFolderId && !note.trashed && note.folderId === memoFolderId)) return note;
      evicted = true;
      const meta = noteText(note.source, '');
      return {
        ...note,
        source: '',
        sourceLoaded: false,
        previewTitle: note.previewTitle ?? (meta.title || undefined),
        summary: note.summary ?? meta.summary,
        byteLen: note.byteLen ?? new TextEncoder().encode(note.source).length,
      };
    });
    if (evicted) {
      this.data = { ...this.data, notes };
      this.loadedOrder = this.loadedOrder.filter(entry => keep.has(entry));
    }
  }
  async ensureNoteLoaded(id = this.data.activeId): Promise<Note | undefined> {
    const target = this.data.notes.find(note => note.id === id);
    if (!target) return undefined;
    if (target.sourceLoaded !== false || !this.disk || this.external || this.remote) {
      this.touchLoaded(target.id);
      return target;
    }
    const body = await invoke<NoteBodyReply>('library_read_note', { root: this.disk.root, noteId: id });
    let loaded: Note | undefined;
    this.data = {
      ...this.data,
      notes: this.data.notes.map(note => {
        if (note.id !== id) return note;
        loaded = { ...note, source: body.source, updatedAt: body.updatedAt, readOnly: body.readOnly, byteLen: body.byteLen, sourceLoaded: true };
        return loaded;
      }),
    };
    this.touchLoaded(id);
    return loaded;
  }
  async ensureNotesLoaded(ids?: string[]): Promise<void> {
    if (!this.disk || this.external || this.remote || !this.slimMode) return;
    const wanted = ids
      ? ids.filter(id => this.data.notes.some(note => note.id === id && note.sourceLoaded === false))
      : this.data.notes.filter(note => note.sourceLoaded === false).map(note => note.id);
    if (!wanted.length) return;
    const bodies = await invoke<NoteBodyReply[]>('library_read_notes', { root: this.disk.root, noteIds: ids ? wanted : null });
    const byId = new Map(bodies.map(item => [item.id, item]));
    this.data = {
      ...this.data,
      notes: this.data.notes.map(note => {
        const body = byId.get(note.id);
        return body ? { ...note, source: body.source, updatedAt: body.updatedAt, readOnly: body.readOnly, byteLen: body.byteLen, sourceLoaded: true } : note;
      }),
    };
    if (ids) for (const id of wanted) this.touchLoaded(id);
  }
  async searchNoteIds(query: string, folderId?: string | null, trashed?: boolean): Promise<Set<string> | null> {
    if (!this.isSlim || !this.disk) return null;
    const trimmed = query.trim();
    if (!trimmed) return null;
    const ids = await invoke<string[]>('library_search', {
      root: this.disk.root,
      query: trimmed,
      folderId: folderId ?? null,
      trashed: trashed ?? null,
    });
    return new Set(ids);
  }
  /** ⌘P 正文搜索。精简模式下大部分正文不在前端，交给 Rust；其他情况返回 null，由前端自己扫。query 要先用 foldText 归一。 */
  async textSearch(query: string, excludeIds: string[], excludeFolderId: string | undefined, limit: number): Promise<TextHitReply[] | null> {
    if (!this.isSlim || !this.disk) return null;
    return invoke<TextHitReply[]>('library_text_search', { root: this.disk.root, query, excludeIds, excludeFolderId: excludeFolderId ?? null, limit });
  }
  /** 取一篇笔记的正文。精简模式下没加载的临时读一次，不计入已加载列表。 */
  async noteSource(note: Note): Promise<string> {
    if (note.sourceLoaded !== false || !this.disk) return note.source;
    return (await invoke<NoteBodyReply>('library_read_note', { root: this.disk.root, noteId: note.id })).source;
  }
  /**
   * 反向链接、改名重定向这类操作要看其他笔记的正文。精简模式下先请 Rust 找出可能相关的笔记，
   * 把它们的正文临时补进一份笔记库副本里返回，不计入已加载列表；非精简模式直接返回当前数据。
   * linkNames 按 titleKey 归一，needles 按 foldText 归一。
   */
  async withLinkCandidates(linkNames: string[], needles: string[], options: { excludeId?: string; includeReadOnly?: boolean; extraIds?: string[] } = {}): Promise<Library> {
    const data = this.data;
    if (!this.isSlim || !this.disk) return data;
    const root = this.disk.root;
    const ids = await invoke<string[]>('library_link_candidates', {
      root, linkNames, needles, excludeId: options.excludeId ?? null, includeReadOnly: Boolean(options.includeReadOnly),
    });
    const unloaded = new Set(data.notes.filter(note => note.sourceLoaded === false).map(note => note.id));
    const wanted = [...new Set([...ids, ...(options.extraIds ?? [])])].filter(id => unloaded.has(id));
    if (!wanted.length) return data;
    const bodies = new Map((await invoke<NoteBodyReply[]>('library_read_notes', { root, noteIds: wanted })).map(body => [body.id, body]));
    return { ...data, notes: data.notes.map(note => {
      const body = bodies.get(note.id);
      return body && note.sourceLoaded === false ? { ...note, source: body.source, readOnly: body.readOnly, byteLen: body.byteLen, sourceLoaded: true } : note;
    }) };
  }
  private adopt(snapshot: FileSnapshot, activeId?: string) {
    if (!validLibrary(snapshot.library)) throw new Error('本地文件笔记库格式无效');
    if (snapshot.root !== this.disk?.root) { clearTimeout(this.activeTimer); this.unsavedActive = undefined; this.loadedOrder = []; }
    activeId ??= this.noteWindow ? this.data.activeId : this.unsavedActive ?? snapshot.library.activeId;
    this.data = activeId === snapshot.library.activeId ? snapshot.library
      : { ...snapshot.library, activeId: snapshot.library.notes.some(note => note.id === activeId) ? activeId : '' };
    this.disk = { root: snapshot.root, revision: snapshot.revision }; this.persisted = true; this.loadError = false;
    this.trashedFolders = snapshot.trashed_folders ?? [];
    if (this.data.notes.some(note => note.sourceLoaded === false)) this.slimMode = true;
    const loadedNow = new Set(this.data.notes.filter(note => note.sourceLoaded !== false).map(note => note.id));
    this.loadedOrder = this.loadedOrder.filter(id => loadedNow.has(id));
    if (this.data.activeId && loadedNow.has(this.data.activeId)) this.touchLoaded(this.data.activeId);
    // 文件夹操作、导入、外部改动等命令回的是带全部正文的快照，这里重新精简，不让整库正文留在内存里。
    this.dropUnusedBodies();
  }
  private run<T>(action: () => Promise<T>): Promise<T> {
    const operation = this.pending.then(action); this.pending = operation.catch(() => undefined); return operation;
  }
  private async commit(next: Library, intent = 'edit', assets?: AssetSync) {
    if (this.loadError) throw new Error('笔记库读取失败，未覆盖原有数据');
    const changed = intent !== 'sync' && (next.notes !== this.data.notes || next.folders !== this.data.folders);
    if (this.remote) {
      const snapshot = await this.remote.commit(this.data, next, intent);
      if (snapshot) this.adoptServer(snapshot, next.activeId); else this.data = next;
    }
    else if (this.disk) {
      const args: Record<string, unknown> = { next, intent, revision: this.disk.revision, ...(assets ? { assets } : {}) };
      if (!this.external && this.slimMode) { args.slim = true; args.loadedIds = this.loadedOrder; }
      this.adopt(await invoke(this.external ? 'workspace_commit' : 'library_commit', args), this.noteWindow ? next.activeId : undefined);
      if (this.unsavedActive === next.activeId) this.unsavedActive = undefined;
    }
    else { this.data = next; this.persisted = true; }
    if (changed) this.onLocalChange?.();
  }
  /** 桌面端通过单一意图命令修改本机笔记库，不再在前端拼装整个 Library。 */
  private async sendDiskCommand(command: NoteCommand, activeId?: string): Promise<CommandReply> {
    if (this.loadError) throw new Error('笔记库读取失败，未覆盖原有数据');
    const args: Record<string, unknown> = { command, revision: this.disk!.revision };
    if (this.slimMode) { args.slim = true; args.loadedIds = this.loadedOrder; }
    const reply = await invoke<CommandReply>('library_command', args);
    this.adopt(reply, this.noteWindow ? activeId : undefined);
    if (this.unsavedActive === this.data.activeId) this.unsavedActive = undefined;
    if (command.kind !== 'openToday' || reply.created) this.onLocalChange?.();
    return reply;
  }
  save(source: string, id = this.data.activeId, expectedSource?: string, confirmTitle = false) { const externalRevision = this.externalRevision, root = this.disk?.root; return this.run(async () => {
    if (externalRevision !== this.externalRevision) throw new NoteSaveConflict('文件已在外部变化，旧的延迟保存已取消');
    if (root !== this.disk?.root) throw new Error('笔记库位置已更改，旧的延迟保存已取消');
    const current = this.data.notes.find(note => note.id === id);
    if (!current) { if (!id) return; throw new Error('笔记不存在'); }
    if (expectedSource !== undefined && (current.source !== expectedSource || current.trashed)) {
      throw new NoteSaveConflict('笔记正文已更新，请重新查看引用');
    }
    const changed = current.source !== source;
    if (changed && current.readOnly) throw new Error('文件内容损坏或不可读，已阻止覆盖');
    if (confirmTitle && !current.trashed && !current.readOnly && !this.external) {
      if (this.remote) {
        const snapshot = await this.remote.confirmTitle(id, source);
        this.adoptServer(snapshot, this.data.activeId);
        this.onLocalChange?.();
        return;
      }
      if (this.disk) {
        await this.sendDiskCommand({ kind: 'confirmTitle', id, source, ...(expectedSource !== undefined ? { expectedSource } : {}) }, this.data.activeId);
        return;
      }
      const next = this.titleFromSource(current, source);
      if (next.followTitle !== current.followTitle) {
        await this.commitTitle(current, next);
        return;
      }
    }
    if (!changed && this.persisted) return;
    if (root && !this.external && !this.remote && changed) {
      if (this.loadError) throw new Error('笔记库读取失败，未覆盖原有数据');
      const saved = await invoke<SavedNote>('library_save_note', { root, noteId: id, expectedSource: current.source, source, revision: this.disk!.revision });
      if ('library' in saved) this.adopt(saved);
      else {
        this.data = { ...this.data, notes: this.data.notes.map(note => note.id === saved.note.id ? saved.note : note) };
        this.disk = { root: saved.root, revision: saved.revision }; this.persisted = true;
      }
      this.onLocalChange?.();
      return;
    }
    await this.commit(changed ? { ...this.data, notes: this.data.notes.map(note => note.id === current.id ? { ...note, source, updatedAt: Date.now() } : note) } : this.data);
  }).catch((error: unknown) => {
    if (error instanceof ServerVersionConflict) throw new NoteSaveConflict(error.message, { cause: error });
    if (error && typeof error === 'object' && 'message' in error && typeof error.message === 'string' && 'code' in error) {
      if (error.code === 'conflict') throw new NoteSaveConflict(error.message);
      if (error.code === 'failure') throw new Error(error.message);
    }
    throw error;
  }); }
  saveDraftAfterSync(note: Note, source: string, applied?: Note) { return this.run(async () => {
    const current = this.data.notes.find(entry => entry.id === note.id);
    if (current?.readOnly) throw new Error('文件内容损坏或不可读，已阻止覆盖');
    if (current?.source === source && !current.trashed) return;
    const now = Date.now();
    const folderId = current?.folderId ?? this.data.folders.find(folder => folder.id === note.folderId)?.id ?? this.data.folders[0]!.id;
    const recovered = { ...(current ?? note), folderId, source, updatedAt: now, trashed: false };
    const notes = current
      ? this.data.notes.map(entry => entry.id === note.id ? recovered : entry)
      : [...this.data.notes, recovered];
    if (current && current.source === applied?.source && current.source !== source && current.source !== note.source) {
      notes.push({ id: crypto.randomUUID(), folderId, source: current.source, createdAt: now, updatedAt: now,
        title: `${noteTitle(current).slice(0, 145)}（冲突副本）`, conflictOf: current.id });
    }
    await this.commit({ ...this.data, notes, activeId: note.id });
  }); }
  select(id: string) {
    if (this.disk && !this.external && !this.noteWindow && !this.loadError) {
      const target = this.data.notes.find(note => note.id === id);
      if (!target) return Promise.reject(new Error('笔记不存在'));
      const finish = () => {
        this.data = { ...this.data, activeId: id };
        this.unsavedActive = id;
        clearTimeout(this.activeTimer);
        this.activeTimer = setTimeout(() => { void this.flushActive(); }, 1500);
        return true;
      };
      if (target.sourceLoaded === false) {
        return this.ensureNoteLoaded(id).then(() => finish());
      }
      this.touchLoaded(id);
      return Promise.resolve(finish());
    }
    return this.run(async () => {
    if (!this.data.notes.some(note => note.id === id)) throw new Error('笔记不存在');
    if (this.noteWindow) {
      this.adopt(await invoke('workspace_note_snapshot', { noteId: id }), id);
      return true;
    }
    if (this.external && this.disk) {
      const snapshot = await invoke<{ library: Library; root: string; revision: number } | null>('workspace_select', { noteId: id, revision: this.disk.revision });
      if (!snapshot) return false;
      this.adopt(snapshot); return true;
    }
    await this.commit({ ...this.data, activeId: id });
    return true;
  }); }
  /** 把只记在内存里的当前笔记写进磁盘笔记库；写不进去时留到下次提交，不挡住保存和退出。 */
  flushActive() {
    clearTimeout(this.activeTimer); this.activeTimer = undefined;
    return this.run(async () => {
      const id = this.unsavedActive;
      if (!id || !this.disk || this.data.activeId !== id) return true;
      try {
        // 只告诉磁盘端换了哪篇，不传整个笔记库，也不要回快照；当前笔记不算内容变化，版本号不变。
        await invoke('library_select', { noteId: id, revision: this.disk.revision });
        if (this.unsavedActive === id) this.unsavedActive = undefined;
      } catch { /* 下次提交会带上当前笔记 */ }
      return true;
    });
  }
  private async insertNote(folderId: string, title: string, source: string, id: string = crypto.randomUUID(), now = Date.now(), activeId = id) {
    if (!this.data.folders.some(folder => folder.id === folderId)) throw new Error('文件夹不存在');
    if (this.remote) {
      const snapshot = await this.remote.createNote(folderId, title, source, id, now);
      this.adoptServer(snapshot, activeId);
      this.onLocalChange?.();
      return;
    }
    if (this.disk && !this.external) {
      await this.sendDiskCommand({ kind: 'createNote', id, folderId, title, source, createdAt: now, activate: activeId === id }, activeId);
      return;
    }
    await this.commit({ ...this.data, notes: [{ id, folderId, source, createdAt: now, updatedAt: now, ...(title ? { title } : {}) }, ...this.data.notes], activeId }, 'create');
  }
  createNote(folderId: string, title = '') { return this.run(() => this.insertNote(folderId, title, '')); }
  createSharedNote(folderId: string, title: string, source: string, now = new Date()) { const root = this.root; return this.run(async () => {
    if (this.external || this.noteWindow) throw new Error(uiText('memoReturnToLibrary'));
    if (this.loadError) throw new Error(uiText('memoLoadError'));
    if (root !== this.root) throw new Error('笔记库位置已更改，旧的延迟保存已取消');
    const id = crypto.randomUUID();
    await this.insertNote(folderId, title, source, id, now.getTime(), this.data.activeId || id);
    return id;
  }); }
  createMemo(source: string, now = new Date()) { const root = this.root; return this.run(async () => {
    if (this.external || this.noteWindow) throw new Error(uiText('memoReturnToLibrary'));
    if (this.loadError) throw new Error(uiText('memoLoadError'));
    if (root !== this.root) throw new Error('笔记库位置已更改，旧的延迟保存已取消');
    const stem = memoFileTitle(now), nowMs = now.getTime();
    if (this.remote) {
      const snapshot = await this.remote.createMemo(source, stem, nowMs);
      const id = snapshot.noteId ?? snapshot.notes[0]?.id ?? '';
      this.adoptServer(snapshot, this.data.activeId || id);
      this.onLocalChange?.();
      return id;
    }
    if (this.disk) {
      const reply = await this.sendDiskCommand({ kind: 'createMemo', source, stem, nowMs });
      return reply.noteId ?? this.data.notes[0]?.id ?? '';
    }
    const folderId = findMemoFolder(this.data)?.id ?? await this.insertFolder(memoFolderName, 'default');
    const id = crypto.randomUUID();
    let title = stem;
    const names = new Set(this.data.notes.filter(note => !note.trashed && note.folderId === folderId).map(note => note.title));
    for (let suffix = 1; names.has(title); suffix++) title = `${stem} ${suffix}`;
    await this.insertNote(folderId, title, source, id, nowMs, this.data.activeId || id);
    return id;
  }); }
  openToday(settings: DailyNoteSettings, now = new Date()) { return this.run(async () => {
    if (this.external) throw new Error('请返回笔记库打开今日笔记');
    const dayStartMs = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
    const dayEndMs = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1).getTime();
    const args = {
      todayFolder: settings.todayFolder,
      dateKey: dailyDateKey(now),
      title: dailyTitle(now, settings.todayTitle),
      longTitle: dailyTitle(now, 'long'),
      dayStartMs,
      dayEndMs,
      nowMs: now.getTime(),
    };
    if (this.remote) {
      const snapshot = await this.remote.openToday(args);
      this.adoptServer(snapshot, snapshot.noteId ?? this.data.activeId);
      if (snapshot.created) this.onLocalChange?.();
      return Boolean(snapshot.created);
    }
    if (this.disk) {
      const reply = await this.sendDiskCommand({ kind: 'openToday', ...args, activate: true });
      return Boolean(reply.created);
    }
    const { folder, note } = findDailyNote(this.data, settings, now);
    if (note) {
      if (this.current?.id !== note.id) await this.commit({ ...this.data, activeId: note.id });
      return false;
    }
    const folderId = folder?.id ?? await this.insertFolder(dailyFolderName, 'default');
    let generation = 0, id = await dailyNoteId(folderId, now, generation);
    while (this.data.notes.some(note => note.id === id)) id = await dailyNoteId(folderId, now, ++generation);
    await this.insertNote(folderId, args.title, `# ${args.title}\n`, id, now.getTime());
    return true;
  }); }

  private checkFolderDestination(name: string, parentId: string) {
    const destination = this.data.folders.find(folder => folder.id === parentId);
    if (destination && isInsideMemoFolder(destination)) throw new Error(uiText('memoFolderDestination'));
    if (parentId === 'default' && isMemoFolderName(name)) throw new Error(uiText('memoFolderReserved'));
  }
  createFolder(name: string, parentId = 'default') { return this.run(() => {
    this.checkFolderDestination(name, parentId);
    return this.insertFolder(name, parentId);
  }); }
  private async insertFolder(name: string, parentId: string) {
    if (this.external) throw new Error('临时文件模式不管理文件夹，请返回笔记库操作');
    name = name.trim();
    if (!name || name.startsWith('.') || /[\\/:\x00-\x1f]/.test(name)) throw new Error('请输入有效的文件夹名称');
    const parent = this.data.folders.find(folder => folder.id === parentId);
    if (!parent) throw new Error('父文件夹不存在');
    if (this.remote) {
      const before = new Set(this.data.folders.map(folder => folder.id));
      this.adoptServer(await this.remote.createFolder(parentId, name));
      return this.data.folders.find(folder => !before.has(folder.id))!.id;
    }
    if (this.disk) {
      const before = new Set(this.data.folders.map(folder => folder.id));
      this.adopt(await invoke('library_folder_action', { action: 'create', folderId: parentId, value: name, revision: this.disk.revision }));
      this.onLocalChange?.();
      return this.data.folders.find(folder => !before.has(folder.id))!.id;
    }
    const path = [parent.path ?? (parent.id === 'default' ? '' : parent.name), name].filter(Boolean).join('/');
    if (this.data.folders.some(folder => (folder.path ?? folder.name).toLocaleLowerCase() === path.toLocaleLowerCase())) throw new Error('已有同名文件夹');
    const folder = { id: crypto.randomUUID(), name, path };
    await this.commit({ ...this.data, folders: [...this.data.folders, folder] });
    return folder.id;
  }
  folderAction(action: 'rename' | 'move' | 'move-to-folder' | 'duplicate' | 'trash' | 'trash-local' | 'restore-folder' | 'reveal' | 'terminal', folderId: string | null, value?: string) { return this.run(async () => {
    const validate = () => {
      const target = this.data.folders.find(folder => folder.id === folderId);
      if (action === 'rename' && target && target.id !== 'default' && !(target.path ?? target.name).includes('/') && isMemoFolderName(value ?? '')) {
        throw new Error(uiText('memoFolderReserved'));
      }
      if ((action === 'move' || action === 'move-to-folder') && target && value) this.checkFolderDestination(target.name, value);
      return target;
    };
    if (this.remote) {
      const remote = this.remote;
      if (action === 'duplicate' || action === 'move-to-folder' || action === 'trash-local' || action === 'restore-folder') {
        await this.changeServer(() => { validate(); return remote.folderAction(action, folderId, value); });
      } else {
        // 在 Finder 或终端中打开需要本机系统，网页客户端不提供；桌面端的系统废纸篓在网页上用笔记库废纸篓代替
        if (!folderId || !value || !['rename', 'move'].includes(action)) throw new Error('网页客户端不支持此文件夹操作');
        await this.changeServer(() => { validate(); return remote.folder(action as 'rename' | 'move', folderId, value); });
      }
      this.onLocalChange?.();
      return;
    }
    if (this.external) throw new Error('临时文件模式不管理文件夹，请返回笔记库操作');
    const target = validate();
    if (this.disk) {
      const revision = this.disk.revision;
      const excludedMoveDestinations = action === 'move' ? this.data.folders.filter(folder =>
        isInsideMemoFolder(folder) || folder.id === 'default' && Boolean(target && isMemoFolderName(target.name))).map(folder => folder.id) : undefined;
      this.adopt(await invoke('library_folder_action', { action, folderId, value, revision, ...(excludedMoveDestinations?.length ? { excludedMoveDestinations } : {}) }));
      if (this.disk.revision !== revision) this.onLocalChange?.();
      return;
    }
    if (action !== 'rename') throw new Error('请在桌面应用中操作本地文件夹');
    const folder = target;
    if (!folder || folder.id === 'default' || folder.path === '') throw new Error('不能修改笔记库根文件夹');
    const name = value?.trim();
    if (!name || name.startsWith('.') || /[\\/:\x00-\x1f]/.test(name)) throw new Error('文件夹名称无效');
    const from = folder.path ?? folder.name, to = [...from.split('/').slice(0, -1), name].join('/');
    if (this.data.folders.some(other => other.id !== folderId && (other.path ?? other.name).toLocaleLowerCase() === to.toLocaleLowerCase())) throw new Error('已有同名文件夹');
    await this.commit({ ...this.data, folders: this.data.folders.map(other => other.id === folderId ? { ...other, name, path: to } : other.path?.startsWith(from + '/') ? { ...other, path: to + other.path.slice(from.length) } : other) });
  }); }
  private async updateNote(id: string, patch: Partial<Pick<Note, 'title' | 'pinned' | 'trashed' | 'folderId' | 'share' | 'source'>>) {
    if (this.external && ('trashed' in patch || 'folderId' in patch)) throw new Error('临时文件模式不移动或删除文件，请在文件管理器中操作');
    if (!this.data.notes.some(note => note.id === id)) throw new Error('笔记不存在');
    await this.commit({ ...this.data, notes: this.data.notes.map(note => note.id === id ? { ...note, ...patch } : note) });
  }
  renameNote(id: string, title: string) { return this.run(async () => {
    title = title.trim();
    if (!title || title.length > 500 || /[\r\n\0]/.test(title)) throw new Error('文件名称无效，不能包含换行或为空');
    if (this.external) {
      if (!this.data.notes.some(note => note.id === id)) throw new Error('笔记不存在');
      return this.updateNote(id, { title });
    }
    if (this.remote) {
      const remote = this.remote;
      await this.changeServer(() => remote.renameNote(id, title));
      this.onLocalChange?.();
      return;
    }
    if (this.disk) {
      await this.sendDiskCommand({ kind: 'renameNote', id, title }, this.data.activeId);
      return;
    }
    const note = await this.ensureNoteLoaded(id);
    if (!note) throw new Error('笔记不存在');
    if (note.readOnly || note.trashed) throw new Error('当前笔记不可重命名');
    if (!noteText(title, '').title) throw new Error('请输入有效的标题文字');
    const source = replaceFirstTitleLine(note.source, title);
    const next = this.titleFromSource(note, source, false);
    if (note.followTitle !== next.followTitle || note.title !== next.title) await this.commitTitle(note, next);
    else if (note.source !== source) await this.commit({
      ...this.data, notes: this.data.notes.map(other => other.id === id ? { ...next, updatedAt: Date.now() } : other),
    });
  }); }
  private titleFromSource(note: Note, source: string, avoidCollisions = true): Note {
    const firstLine = noteText(source, '').title;
    let stem = firstLine.replace(/[<>:"/\\|?*#[\]\p{Cc}]/gu, '-').replace(/^[.\s]+|[.\s]+$/gu, '');
    const characters = [...stem];
    const encoder = new TextEncoder();
    let bytes = encoder.encode(stem).length;
    while (bytes > 220) bytes -= encoder.encode(characters.pop()!).length;
    stem = characters.join('').replace(/[.\s]+$/gu, '');
    if (/^(?:con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³])(?:\.|$)/iu.test(stem)) stem = `_${stem}`;
    if (!stem || stem === note.followTitle) return { ...note, source };
    const ext = (note.filename ?? note.path)?.match(/\.[^.]+$/u)?.[0] ?? '.md';
    const key = (value: string) => value.normalize('NFC').toLowerCase();
    const occupied = new Set(this.data.notes.filter(other => other.id !== note.id && other.folderId === note.folderId && !other.trashed)
      .flatMap(other => [key(other.filename ?? ''), key(`${other.title ?? ''}${ext}`)]));
    let title = stem;
    for (let suffix = 2; avoidCollisions && occupied.has(key(title + ext)); suffix++) title = `${stem} ${suffix}`;
    return { ...note, source, title, followTitle: stem };
  }
  private async commitTitle(before: Note, note: Note) {
    const time = Date.now();
    const renamed = note.title !== before.title && note.title !== undefined;
    // 精简模式下其他笔记大多没有正文，先把可能链到这篇的补上；路径链接只认扩展名做宽松预筛。
    const extension = before.path?.match(/\.[^./]+$/u)?.[0];
    const library = renamed ? await this.withLinkCandidates(noteLinkKeys(this.data, before), extension ? [foldText(extension)] : [], { excludeId: note.id }) : this.data;
    const loaded = new Map(library.notes.map(other => [other.id, other]));
    const notes = this.data.notes.map(other => {
      const retarget = (current: Note) => renamed && !current.readOnly && !current.trashed ? retargetNoteLinks(library, before, note.title!, current) : current.source;
      if (other.id === note.id) {
        const source = retarget(note);
        return source !== other.source ? { ...note, source, updatedAt: time } : note;
      }
      const current = other.sourceLoaded === false ? loaded.get(other.id) ?? other : other;
      const source = retarget(current);
      // 为预筛临时读来的正文没改动，就照旧按未加载提交，免得整篇正文白白传一遍。
      return source !== current.source ? { ...current, source, updatedAt: time } : other;
    });
    await this.commit({ ...this.data, notes }, 'title-edit');
  }
  setShare(id: string, share: NoteShare) { return this.run(async () => {
    if (!validShare(share)) throw new Error('分享链接无效');
    if (this.remote) { const remote = this.remote; await this.changeServer(() => remote.setShare(id, share)); this.onLocalChange?.(); return; }
    if (this.disk && !this.external) { await this.sendDiskCommand({ kind: 'setShare', id, share }, this.data.activeId); return; }
    await this.updateNote(id, { share });
  }); }
  togglePin(id: string) { return this.run(async () => {
    const note = this.data.notes.find(note => note.id === id);
    if (!note) throw new Error('笔记不存在');
    if (this.remote) { const remote = this.remote; await this.changeServer(() => remote.togglePin(id)); this.onLocalChange?.(); return; }
    if (this.disk && !this.external) { await this.sendDiskCommand({ kind: 'togglePin', id }, this.data.activeId); return; }
    await this.updateNote(id, { pinned: !note.pinned });
  }); }
  moveNote(id: string, folderId: string) { return this.run(async () => {
    const folder = this.data.folders.find(candidate => candidate.id === folderId);
    if (!folder) throw new Error('文件夹不存在');
    let note = this.data.notes.find(candidate => candidate.id === id);
    if (note?.path && !note.trashed && note.folderId !== folderId && isMemo(this.data, note) && note.sourceLoaded === false) {
      note = await this.ensureNoteLoaded(id);
    }
    const source = note?.path && !note.trashed && note.folderId !== folderId && isMemo(this.data, note)
      ? rebaseMarkdownLocalLinks(note.source, note.path, [folder.path ?? (folder.id === 'default' ? '' : folder.name), 'note.md'].filter(Boolean).join('/'))
      : undefined;
    if (this.remote) { const remote = this.remote; await this.changeServer(() => remote.moveNote(id, folderId, source)); this.onLocalChange?.(); return; }
    if (this.disk && !this.external) { await this.sendDiskCommand({ kind: 'moveNote', id, folderId, ...(source !== undefined ? { source } : {}) }, this.data.activeId); return; }
    await this.updateNote(id, { folderId, trashed: false, ...(source !== undefined ? { source } : {}) });
  }); }
  trashNote(id: string, trashed = true) { return this.run(async () => {
    if (this.external) throw new Error('临时文件模式不移动或删除文件，请在文件管理器中操作');
    if (this.remote) { const remote = this.remote; await this.changeServer(() => remote.trashNote(id, trashed)); this.onLocalChange?.(); return; }
    if (this.disk) { await this.sendDiskCommand({ kind: 'trashNote', id, trashed }, this.data.activeId); return; }
    await this.updateNote(id, { trashed });
  }); }
  purgeNotes(ids: readonly string[]) { return this.run(async () => {
    if (this.remote) { const remote = this.remote; await this.changeServer(() => remote.purgeNotes(ids)); this.onLocalChange?.(); return; }
    if (!this.disk || this.external || this.noteWindow || this.loadError) throw new Error('请在本地笔记库的废纸篓里永久删除');
    this.adopt(await invoke('library_purge_notes', { noteIds: ids, root: this.disk.root, revision: this.disk.revision }));
    this.onLocalChange?.();
  }); }
  duplicateNote(id: string) { return this.run(async () => {
    if (this.remote) {
      const snapshot = await this.remote.duplicateNote(id);
      this.adoptServer(snapshot, snapshot.noteId ?? this.data.activeId);
      this.onLocalChange?.();
      return;
    }
    if (this.disk && !this.external) {
      const reply = await this.sendDiskCommand({ kind: 'duplicateNote', id }, this.data.activeId);
      if (this.noteWindow && reply.noteId) this.data = { ...this.data, activeId: reply.noteId };
      return;
    }
    const note = await this.ensureNoteLoaded(id);
    if (!note) throw new Error('笔记不存在');
    if (note.readOnly) throw new Error('文件不可读，无法复制');
    // Duplicated names use " Copy", then " Copy 2", without changing the body.
    const base = (note.filename ? note.filename.replace(/\.[^.]+$/, '') : noteTitle(note)).replace(/ Copy(?: \d+)?$/, '').slice(0, 145);
    let title = `${base} Copy`, number = 2;
    while (this.data.notes.some(other => other.folderId === note.folderId && (other.title ?? noteTitle(other)) === title)) title = `${base} Copy ${number++}`;
    const now = Date.now(), copy: Note = { id: crypto.randomUUID(), folderId: note.folderId, title, source: note.source, createdAt: now, updatedAt: now };
    await this.commit({ ...this.data, notes: [copy, ...this.data.notes], activeId: copy.id }, this.disk || this.remote ? `duplicate:${id}` : 'duplicate');
  }); }
  async readSyncAssets(): Promise<AssetStat[]> {
    if (this.external) throw new Error('外部文件不在 S3 同步范围内');
    if (this.remote) throw new Error('Web 使用服务器笔记库，S3 同步请在桌面端操作');
    if (!this.disk) return [];
    return invoke('library_sync_assets', { root: this.disk.root, revision: this.disk.revision });
  }
  async readAssetPlaceholders(): Promise<AssetPlaceholders> {
    if (!this.disk) return {};
    return invoke('library_asset_placeholders', { root: this.disk.root, revision: this.disk.revision });
  }
  async readAsset(asset: AssetStat, location: { root: string | undefined }): Promise<Uint8Array> {
    const bytes = await invoke<ArrayBuffer | number[]>('library_read_asset', { root: location.root, asset });
    return new Uint8Array(bytes);
  }
  stageAsset(batch: string, bytes: Uint8Array, location: { root: string | undefined }): Promise<StagedAsset> {
    return invoke('library_stage_asset', { root: location.root, batch, encoded: encodeAsset(bytes) });
  }
  async readStagedAsset(batch: string, asset: StagedAsset): Promise<Uint8Array> {
    const bytes = await invoke<ArrayBuffer | number[]>('library_read_staged_asset', { batch, asset });
    return new Uint8Array(bytes);
  }
  releaseAssetStage(batch: string): Promise<void> {
    return invoke('library_release_asset_stage', { batch });
  }
  materializeAsset(root: string, path: string, hash: string, bytes: Uint8Array) { return this.run(async () => {
    if (!this.disk || this.external || this.disk.root !== root) throw new Error('笔记库已切换，请重新下载附件');
    this.adopt(await invoke<FileSnapshot>('library_materialize_asset', {
      root, revision: this.disk.revision, path, hash, encoded: encodeAsset(bytes),
    }));
  }); }
  removeAssetPlaceholder(root: string, path: string, hash: string) { return this.run(async () => {
    if (!this.disk || this.external || this.disk.root !== root) throw new Error('笔记库已切换');
    this.adopt(await invoke<FileSnapshot>('library_delete_asset_placeholder', { root, revision: this.disk.revision, path, hash }));
  }); }
  commitSync(library: Library, checkpoint: Checkpoint, expected: Library, assets?: AssetSync,
    location = { root: this.root, revision: this.revision }, published?: State, ready = true) { return this.run(async () => {
    if (this.external) throw new Error('外部文件不在 S3 同步范围内');
    if (this.remote) throw new Error('Web 使用服务器笔记库，S3 同步请在桌面端操作');
    if (this.root !== location.root) throw new SyncSnapshotChanged();
    const current = this.data;
    const recordPublished = async () => {
      // Record what this device published without acknowledging remote changes it has yet to apply.
      if (published && JSON.stringify(current.sync) === JSON.stringify(expected.sync)) {
        const previous = current.sync?.target === checkpoint.target ? current.sync : undefined;
        await this.commit({ ...current, sync: { ...(previous ?? { version: 1, target: checkpoint.target, cloudBinding: checkpoint.cloudBinding }), state: published } });
      }
    };
    if (!ready) {
      await recordPublished();
      throw new Error('当前输入尚未保存，已保留本机内容，请完成输入后再次同步');
    }
    const unchanged = JSON.stringify({ ...current, activeId: expected.activeId }) === JSON.stringify(expected);
    let base: Library;
    if (unchanged) {
      const activeId = current.activeId !== expected.activeId && library.notes.some(note => note.id === current.activeId && !note.trashed)
        ? current.activeId : library.activeId;
      base = { ...library, activeId };
    } else {
      const rebased = mergeConcurrentSync(expected, current, library, assets);
      if (!rebased) {
        await recordPublished();
        throw new SyncSnapshotChanged();
      }
      base = rebased;
    }
    const next = { ...base, sync: checkpoint };
    if (!validLibrary(next)) throw new Error('同步结果格式无效，未覆盖本机笔记');
    const finish = this.onSyncApply?.();
    let applied = false;
    try {
      await this.commit(next, 'sync', assets);
      applied = true;
    } catch (error) {
      if (error === assetConflictError || (error instanceof Error && error.message === assetConflictError)) {
        await recordPublished();
        throw new SyncSnapshotChanged();
      }
      throw error;
    } finally { finish?.(applied); }
  }); }
  importFiles(directory = false) { return this.run(async () => {
    const revision = this.disk?.revision;
    this.adopt(await invoke('library_import', { directory }));
    if (this.disk?.revision !== revision) this.onLocalChange?.();
  }); }
  /** 网页客户端导入用户在浏览器里选择的文件，由部署端用和 App 相同的导入逻辑写入笔记库。 */
  importUploads(files: readonly File[]) { return this.run(async () => {
    if (!this.remote) throw new Error('请在应用中导入本地文件');
    const markdown = files.filter(file => /\.(md|markdown|txt)$/i.test(file.name));
    if (!markdown.length) throw new Error('没有可导入的 Markdown 文件');
    const uploads = await Promise.all(markdown.map(async file => {
      const bytes = new Uint8Array(await file.arrayBuffer());
      let binary = '';
      for (let offset = 0; offset < bytes.length; offset += 0x8000) binary += String.fromCharCode(...bytes.subarray(offset, offset + 0x8000));
      return { path: file.webkitRelativePath || file.name, data: btoa(binary) };
    }));
    const previous = new Set(this.data.notes.map(note => note.id));
    const snapshot = await this.remote.importFiles(uploads);
    // 和 App 一样，导入后打开最后导入的那篇
    const imported = snapshot.notes.filter(note => !previous.has(note.id)).at(-1);
    this.adoptServer(snapshot, imported?.id);
    this.onLocalChange?.();
  }); }
  chooseRoot() { return this.run(async () => { this.adopt(await invoke('library_choose')); }); }
  reload() {
    if (this.remote) return this.run(async () => { this.adoptServer(await this.remote!.load()); });
    if (this.external && this.disk) return this.reconcile(this.disk.root).then(() => {});
    return this.run(async () => {
      if (this.disk) {
        const snapshot = this.slimMode
          ? await invoke<FileSnapshot>('library_reload', { slim: true, loadedIds: this.loadedOrder })
          : await invoke<FileSnapshot>('library_reload');
        this.adopt(snapshot);
      } else {
        await this.openFiles();
      }
    });
  }
  reconcile(root: string, buffer?: EditorBuffer) { return this.run(async () => {
    if (!this.disk || this.disk.root !== root) return { changed: false, backups: [] as string[] };
    const expectedSource = !this.external && buffer ? this.data.notes.find(note => note.id === buffer.noteId)?.source : undefined;
    const result = await invoke<{ snapshot: FileSnapshot | null; backups: string[] }>(this.external ? 'workspace_reconcile' : 'library_reconcile', {
      root, revision: this.disk.revision, buffer: buffer && expectedSource !== undefined ? { ...buffer, expectedSource } : buffer,
    });
    if (result.snapshot) { this.adopt(result.snapshot); this.externalRevision++; }
    return { changed: Boolean(result.snapshot), backups: result.backups };
  }); }
}

export type NoteOrder = { key: 'updatedAt' | 'createdAt' | 'title'; reverse: boolean; grouped: boolean };
export const defaultNoteOrder: NoteOrder = { key: 'createdAt', reverse: false, grouped: true };
const titleCollator = new Intl.Collator(undefined, { numeric: true });
function compareNotes(order: NoteOrder, a: Note, b: Note) {
  const pinned = Number(Boolean(b.pinned && !b.trashed)) - Number(Boolean(a.pinned && !a.trashed));
  if (pinned) return pinned;
  const difference = order.key === 'title' ? titleCollator.compare(noteTitle(a), noteTitle(b)) : b[order.key] - a[order.key];
  if (!difference && order.key === 'title') return b.updatedAt - a.updatedAt;
  return order.reverse ? -difference : difference;
}

export function visibleNotes(library: Library, folderId: string | null, query: string, trashed = false, order = defaultNoteOrder, matchedIds?: ReadonlySet<string> | null) {
  const search = foldText(query.trim());
  const selected = library.folders.find(folder => folder.id === folderId);
  const path = selected?.path ?? selected?.name;
  const included = new Set(library.folders.filter(folder => folder.id === folderId || path && (folder.path ?? folder.name).startsWith(path + '/')).map(folder => folder.id));
  return library.notes.filter(note => Boolean(note.trashed) === trashed && (!folderId || included.has(note.folderId)) && (!search || (matchedIds ? matchedIds.has(note.id) : noteMatches(note, search))))
    .sort((a, b) => compareNotes(order, a, b));
}

/**
 * 每个文件夹（含子文件夹）里未删除笔记的数量，和 visibleNotes(library, id, '').length 一致。
 * 先按文件夹数一遍笔记，再按路径前缀向上累加，避免 O(F²) 扫描。
 */
export function folderNoteCounts(library: Library) {
  const direct = new Map<string, number>();
  for (const note of library.notes) if (!note.trashed) direct.set(note.folderId, (direct.get(note.folderId) ?? 0) + 1);
  const descendants = new Map<string, number>();
  for (const other of library.folders) {
    const count = direct.get(other.id) ?? 0;
    if (!count) continue;
    const otherPath = other.path ?? other.name;
    for (let slash = otherPath.indexOf('/'); slash !== -1; slash = otherPath.indexOf('/', slash + 1)) {
      if (slash === 0) continue;
      const ancestor = otherPath.slice(0, slash);
      descendants.set(ancestor, (descendants.get(ancestor) ?? 0) + count);
    }
  }
  const counts = new Map<string, number>();
  for (const folder of library.folders) {
    const path = folder.path ?? folder.name;
    counts.set(folder.id, (direct.get(folder.id) ?? 0) + (path ? (descendants.get(path) ?? 0) : 0));
  }
  return counts;
}

const localDay = (now: Date, offset: number) => new Date(now.getFullYear(), now.getMonth(), now.getDate() + offset).getTime();
const capitalizeLabel = (text: string, locale: string) => text ? text[0].toLocaleUpperCase(locale) + text.slice(1) : text;
export function noteListDate(now: Date, locale = 'zh-CN') {
  const listClock = new Intl.DateTimeFormat(locale, { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
  const listWeekday = new Intl.DateTimeFormat(locale, { weekday: 'long' });
  const listDate = new Intl.DateTimeFormat(locale, { year: 'numeric', month: 'numeric', day: 'numeric' });
  const yesterdayLabel = capitalizeLabel(new Intl.RelativeTimeFormat(locale, { numeric: 'auto' }).format(-1, 'day'), locale);
  const [sixDaysAgo, yesterday, today, tomorrow] = [-6, -1, 0, 1].map(offset => localDay(now, offset));
  return (timestamp: number, previous?: number) => {
    if ((timestamp >= today && timestamp < tomorrow)
      || (previous !== undefined && new Date(timestamp).toDateString() === new Date(previous).toDateString())) return listClock.format(timestamp);
    if (timestamp >= yesterday && timestamp < today) return yesterdayLabel;
    return timestamp >= sixDaysAgo && timestamp < today ? listWeekday.format(timestamp) : listDate.format(timestamp);
  };
}

export function groupNotes(notes: Note[], order = defaultNoteOrder, now = new Date(), locale = 'zh-CN', presorted = false) {
  const currentYear = now.getFullYear();
  const [today, yesterday, week, month30] = [0, -1, -7, -30].map(offset => localDay(now, offset));
  const yesterdayLabel = capitalizeLabel(new Intl.RelativeTimeFormat(locale, { numeric: 'auto' }).format(-1, 'day'), locale);
  const monthStyle = /^\d+$/.test(now.toLocaleDateString(locale, { month: 'numeric' })) ? 'long' : 'numeric';
  const pastDays = (count: number) => uiText('pastDays', locale).replace('{count}', count.toLocaleString(locale));
  const groups: { year: number; month: number; label: string; notes: Note[] }[] = [];
  const ordered = presorted ? notes : [...notes].sort((a, b) => compareNotes(order, a, b));
  for (const note of ordered) {
    const timestamp = order.key === 'createdAt' ? note.createdAt : note.updatedAt;
    const date = new Date(timestamp), year = note.pinned && !note.trashed ? 0 : date.getFullYear();
    const month = year ? date.getMonth() + 1 : 0;
    const label = !year ? uiText('pinned', locale) : !order.grouped || order.key === 'title' ? '' : timestamp >= today ? uiText('menu.today', locale) : timestamp >= yesterday ? yesterdayLabel
      : timestamp >= week ? pastDays(7) : timestamp >= month30 ? pastDays(30)
      : capitalizeLabel(date.toLocaleDateString(locale, { month: monthStyle, ...(year !== currentYear ? { year: 'numeric' } as const : {}) }), locale);
    const last = groups.at(-1);
    if (last?.label === label) last.notes.push(note);
    else groups.push({ year, month, label, notes: [note] });
  }
  return groups;
}
