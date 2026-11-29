import { invoke } from '@tauri-apps/api/core';
import { isInsideMemoFolder } from './memo';
import type { Folder, Notebook } from './notebook';
import { uiText } from './ui-language';

export type ShareTarget = 'memo' | 'note';

export interface SharedInboxItem {
  id: string;
  target: ShareTarget;
  folderId?: string | null;
  title?: string | null;
  text: string;
  url?: string | null;
  createdAt: number;
}

export interface SharedFolderOption {
  id: string;
  name: string;
  path?: string;
}

export interface FormattedShare {
  target: ShareTarget;
  title: string;
  source: string;
}

function cleanLine(value?: string | null): string {
  return (value ?? '').replace(/\r\n?/g, '\n').trim();
}

function safeTitle(value?: string | null): string {
  return cleanLine(value).replace(/\n+/g, ' ').replace(/\s+/g, ' ').trim();
}

function validUrl(value?: string | null): string {
  const trimmed = cleanLine(value);
  if (!trimmed) return '';
  try {
    const parsed = new URL(trimmed);
    return parsed.protocol === 'http:' || parsed.protocol === 'https:' ? parsed.href : trimmed;
  } catch {
    return trimmed;
  }
}

function escapeLinkLabel(label: string): string {
  return label.replace(/[[\]\\]/g, '\\$&');
}

function markdownLink(title: string, url: string): string {
  return title ? `[${escapeLinkLabel(title)}](${url})` : url;
}

export function collectShareableFolders(folders: readonly Folder[], rootLabel = uiText('libraryRoot')): SharedFolderOption[] {
  return folders
    .filter(folder => !isInsideMemoFolder(folder))
    .map(folder => ({
      id: folder.id,
      name: folder.id === 'default' ? rootLabel : (folder.path || folder.name),
      ...(folder.path ? { path: folder.path } : {}),
    }));
}

export function resolveShareFolderId(requested: string | null | undefined, folders: readonly Folder[]): string {
  const fallback = folders[0]?.id ?? 'default';
  if (!requested) return fallback;
  const matched = folders.find(folder => folder.id === requested && !isInsideMemoFolder(folder));
  return matched?.id ?? fallback;
}

export function formatSharedContent(item: SharedInboxItem): FormattedShare | null {
  const target: ShareTarget = item.target === 'note' ? 'note' : 'memo';
  const title = safeTitle(item.title);
  const text = cleanLine(item.text);
  const url = validUrl(item.url);
  if (!title && !text && !url) return null;

  const textHasUrl = Boolean(url && text.includes(url));

  if (target === 'memo') {
    const parts: string[] = [];
    if (text) {
      parts.push(text);
      if (url && !textHasUrl) parts.push(url);
    } else if (url) {
      parts.push(markdownLink(title, url));
    } else if (title) {
      parts.push(title);
    }
    const source = parts.join('\n\n').trim();
    return source ? { target, title: '', source } : null;
  }

  const parts: string[] = [];
  const startsWithHeading = /^#\s+\S/.test(text);
  if (title && !startsWithHeading) parts.push(`# ${title}`);
  if (text) parts.push(text);
  if (url && !textHasUrl) {
    const linkLine = !text && title ? url : markdownLink(text ? '' : title, url);
    parts.push(linkLine);
  }
  const source = parts.join('\n\n').trim();
  return source ? { target, title, source } : null;
}

export interface ShareInboxHost {
  notebook: Notebook;
  ready: () => boolean;
  onImported: (count: number) => void;
  onError: (message: string) => void;
}

export function connectShareInbox(host: ShareInboxHost) {
  let draining = false;
  let rerun = false;
  let lastFoldersDigest = '';

  async function syncFolders(): Promise<void> {
    if (!host.ready()) return;
    const folders = collectShareableFolders(host.notebook.data.folders);
    const digest = JSON.stringify(folders);
    if (digest === lastFoldersDigest) return;
    try {
      await invoke('share_inbox_sync_folders', { folders });
      lastFoldersDigest = digest;
    } catch {
      // 忽略暂时的写入失败，下次切回前台或文件夹变更时会重试
    }
  }

  async function drain(): Promise<number> {
    if (draining) {
      rerun = true;
      return 0;
    }
    if (!host.ready()) return 0;
    draining = true;
    let imported = 0;
    try {
      await syncFolders();
      const items = await invoke<SharedInboxItem[]>('share_inbox_list');
      if (!items.length) return 0;
      const acked: string[] = [];

      for (const item of items) {
        const formatted = formatSharedContent(item);
        if (!formatted) {
          acked.push(item.id);
          continue;
        }
        const createdAt = item.createdAt > 0 ? new Date(item.createdAt) : new Date();
        if (formatted.target === 'memo') {
          await host.notebook.createMemo(formatted.source, createdAt);
        } else {
          const folderId = resolveShareFolderId(item.folderId, host.notebook.data.folders);
          await host.notebook.createSharedNote(folderId, formatted.title, formatted.source, createdAt);
        }
        acked.push(item.id);
        imported += 1;
      }

      if (acked.length) {
        await invoke('share_inbox_ack', { ids: acked });
      }
      if (imported > 0) {
        host.onImported(imported);
      }
      return imported;
    } catch (error) {
      host.onError(error instanceof Error ? error.message : String(error));
      return imported;
    } finally {
      draining = false;
      if (rerun) {
        rerun = false;
        void drain();
      }
    }
  }

  const onVisible = () => {
    if (!document.hidden) void drain();
  };
  const onLanguage = () => { void syncFolders(); };
  document.addEventListener('visibilitychange', onVisible);
  window.addEventListener('focus', onVisible);
  window.addEventListener('ui-language-change', onLanguage);
  void drain();

  return {
    drain,
    syncFolders,
    importedStatus: (count: number) => uiText('shareImported').replace('{count}', String(count)),
    dispose() {
      document.removeEventListener('visibilitychange', onVisible);
      window.removeEventListener('focus', onVisible);
      window.removeEventListener('ui-language-change', onLanguage);
    },
  };
}
