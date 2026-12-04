import { accountSyncNotices, type SyncClient, type SyncStatus } from './sync-session';
import { SyncSnapshotChanged, type LocalChangeKind } from './notebook';
import { hasS3Connection, syncMode } from './sync-store';
import type { PreferenceStore } from './preferences';
import { listen } from '@tauri-apps/api/event';
import { callAccount } from './account-client';
import { isServerLibrary } from './server-library';

export async function connectCloudAutoSync(client: SyncClient, preferences: PreferenceStore, sync: () => Promise<void>, error: (message: string) => void) {
  let pending = Promise.resolve();
  const refresh = () => {
    pending = pending.catch(() => {}).then(async () => {
      const account = await callAccount<{ profile: { id: string } } | null>('account_status');
      const id = account?.profile.id ?? '';
      if (id === preferences.value.cloudSyncAccount) return;
      if (!id) { preferences.update({ cloudSyncAccount: '', autoSyncCloudAccount: '' }); return; }
      let unsubscribe = () => {};
      await new Promise<void>(resolve => { unsubscribe = client.subscribe(status => { if (!status.busy) resolve(); }); });
      unsubscribe();
      await client.save({ ...await client.load(), mode: 'cloud' });
      preferences.update({ cloudSyncAccount: id, autoSyncCloudAccount: id });
      await sync();
    });
    void pending.catch(reason => error(reason instanceof Error ? reason.message : typeof reason === 'string' ? reason : '无法启用云同步'));
    return pending;
  };
  // App 的设置是独立窗口，用 Tauri 事件；网页客户端的设置在同一页面，用页面事件
  const stop = !isServerLibrary() ? await listen('client-profile-changed', () => { void refresh(); })
    : (() => { const handler = () => { void refresh(); }; addEventListener('client-profile-changed', handler); return () => removeEventListener('client-profile-changed', handler); })();
  await refresh().catch(() => {});
  return stop;
}

/** 正文编辑停手后的同步防抖；离散操作（删除、移动、重命名等）使用更短的防抖。 */
export const EDIT_SYNC_DEBOUNCE_MS = 10_000;
export const ACTION_SYNC_DEBOUNCE_MS = 2_000;

/** periodic 为 false 时只在本地改动后同步；网页客户端的定时同步由部署端负责，浏览器不再重复定时。 */
export function startAutoSync(client: SyncClient, blocked: () => boolean, error: (message: string) => void, syncOnBackground = false,
  schedule?: Pick<PreferenceStore, 'subscribe' | 'value'>, periodic = true) {
  let status: SyncStatus = { busy: false, error: false, message: '' };
  let pending: Promise<void> | undefined;
  let lastAttempt = Date.now();
  let editTimer: ReturnType<typeof setTimeout> | undefined;
  let localChanges = false;
  let pendingKind: LocalChangeKind = 'edit';
  let snapshotConflicts = 0;
  const conflictBackoff = [600, 2000, 5000, 15000];
  function changed(kind: LocalChangeKind = 'edit') {
    localChanges = true;
    pendingKind = kind;
    if (pending || status.busy) return;
    clearTimeout(editTimer);
    const baseDelay = kind === 'action' ? ACTION_SYNC_DEBOUNCE_MS : EDIT_SYNC_DEBOUNCE_MS;
    const delay = snapshotConflicts ? conflictBackoff[Math.min(snapshotConflicts - 1, conflictBackoff.length - 1)]! : baseDelay;
    editTimer = setTimeout(() => {
      editTimer = undefined;
      if (pending || status.busy) return;
      if (blocked()) { changed(pendingKind); return; }
      localChanges = false;
      attempt();
    }, delay);
  }
  const unsubscribe = client.subscribe(next => {
    status = next;
    if (localChanges) changed(pendingKind);
  });
  function joinCurrent() {
    return new Promise<void>((resolve, reject) => {
      const stop = client.subscribe(next => {
        if (!next.busy) { stop(); next.error ? reject(new Error(next.message)) : resolve(); }
      });
    });
  }
  function sync(): Promise<void> {
    if (pending) return pending;
    pending = (async () => {
      if (status.busy) {
        await joinCurrent();
        return;
      }
      const settings = await client.load();
      if (status.busy) { await joinCurrent(); return; }
      const clearPendingChange = () => { clearTimeout(editTimer); editTimer = undefined; localChanges = false; };
      if (syncMode(settings) === 'cloud') {
        const id = schedule?.value.autoSyncCloudAccount;
        if (id && status.passwordRequired?.accountId !== id) {
          clearPendingChange();
          await client.run(settings, id);
          snapshotConflicts = 0;
        }
        return;
      }
      if (status.passwordRequired && !status.passwordRequired.accountId) return;
      if (schedule?.value.autoSyncS3 === false || !hasS3Connection(settings)) return;
      clearPendingChange();
      await client.run(settings);
      snapshotConflicts = 0;
    })().finally(() => {
      pending = undefined; lastAttempt = Date.now();
      if (localChanges) changed(pendingKind);
    });
    return pending;
  }
  const attempt = () => {
    if (blocked()) return;
    void sync().catch(reason => {
      if (reason instanceof SyncSnapshotChanged) {
        snapshotConflicts++;
        changed(pendingKind);
        return;
      }
      const message = reason instanceof Error ? reason.message : typeof reason === 'string' ? reason : '自动同步失败';
      // 没登录或账号未就绪时后台静默跳过，手动同步时设置页里仍会显示原因。
      if (!accountSyncNotices.has(message)) error(message);
    });
  };
  const flushOnHidden = () => {
    if (!document.hidden || !localChanges || pending || status.busy || blocked()) return;
    clearTimeout(editTimer);
    editTimer = undefined;
    localChanges = false;
    attempt();
  };
  if (!periodic) {
    document.addEventListener('visibilitychange', flushOnHidden);
    return { sync, changed, stop() {
      clearTimeout(editTimer); localChanges = false;
      document.removeEventListener('visibilitychange', flushOnHidden);
      unsubscribe();
    } };
  }
  const intervalMs = () => (schedule?.value.syncInterval ?? 3) * 60 * 1000;
  let interval = intervalMs(), timer = setInterval(attempt, interval);
  const unsubscribeSchedule = schedule?.subscribe(() => {
    const next = intervalMs();
    if (next === interval) return;
    clearInterval(timer); interval = next; timer = setInterval(attempt, interval);
  });
  const visibility = () => {
    // Mobile processes can be killed without a quit event; try while entering the background.
    // Also flush any pending debounced local changes immediately when leaving the app.
    if (document.hidden) {
      if (localChanges) { flushOnHidden(); return; }
      if (syncOnBackground) attempt();
    } else if (Date.now() - lastAttempt >= interval) {
      attempt();
    }
  };
  document.addEventListener('visibilitychange', visibility);
  window.addEventListener('online', attempt);
  attempt();
  return { sync, changed, stop() {
    clearInterval(timer); clearTimeout(editTimer); localChanges = false;
    document.removeEventListener('visibilitychange', visibility); window.removeEventListener('online', attempt);
    unsubscribe(); unsubscribeSchedule?.();
  } };
}
