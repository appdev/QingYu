// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from 'vitest';
import { createSyncSession, nativeRequest, type SyncStatus } from '../src/sync-session';
import { invoke } from '@tauri-apps/api/core';
import type { S3Settings } from '../src/sync-store';
import { SyncSnapshotChanged, type Notebook } from '../src/notebook';
import { syncPasswordRequired } from '../src/sync-password';
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn().mockResolvedValue(undefined) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn().mockResolvedValue(() => {}) }));
const config = { endpoint: 'https://unit.invalid', bucket: 'test', region: 'us-east-1', prefix: 'test', accessKeyId: 'private-id', secretAccessKey: 'private-secret' };
let persisted: S3Settings | null;
beforeEach(() => {
  localStorage.clear(); vi.clearAllMocks(); persisted = null; Object.assign(window, { __TAURI_INTERNALS__: {} });
  vi.mocked(invoke).mockImplementation(async (command, args) => {
    if (command === 'sync_load_profile') return persisted;
    if (command === 'sync_save_profile') { persisted = structuredClone((args as { profile: S3Settings }).profile); return; }
  });
});
it('persists the complete profile through native app configuration and restores AK/SK in a new session', async () => {
  const session = createSyncSession({} as Notebook, vi.fn(), () => true);
  await session.save(config);
  expect(await session.load()).toMatchObject(config);
  expect(persisted).toEqual(config); expect(localStorage.length).toBe(0);
  const reopened = createSyncSession({} as Notebook, vi.fn(), () => true);
  expect(await reopened.load()).toEqual(config);
});
it('restores advanced S3 options and rejects invalid values without overwriting the profile', async () => {
  const session = createSyncSession({} as Notebook, vi.fn(), () => true);
  const settings = { ...config, timeout: 299, tlsVerify: false, forcePathStyle: false, concurrency: 16 };
  await session.save(settings);
  const reopened = createSyncSession({} as Notebook, vi.fn(), () => true);
  expect(await reopened.load()).toEqual(settings);
  await expect(reopened.save({ ...settings, timeout: 0 })).rejects.toThrow('超时');
  expect(persisted).toEqual(settings);
});
it('sends and receives S3 bodies as raw bytes instead of JSON number arrays', async () => {
  const body = Uint8Array.from([0, 255, 128, 7]);
  const meta = new TextEncoder().encode(JSON.stringify({ status: 206, headers: { etag: '"中"' } }));
  const reply = new Uint8Array(4 + meta.length + body.length);
  new DataView(reply.buffer).setUint32(0, meta.length);
  reply.set(meta, 4); reply.set(body, 4 + meta.length);
  vi.mocked(invoke).mockResolvedValueOnce(reply.buffer);
  const response = await nativeRequest({ url: 'https://unit.invalid/test/a?x=1', method: 'PUT', headers: { 'x-amz-date': '1' }, body: body.buffer });
  const [command, payload, options] = vi.mocked(invoke).mock.calls[0]!;
  expect(command).toBe('sync_request');
  expect(payload).toBeInstanceOf(Uint8Array);
  expect([...payload as Uint8Array]).toEqual([0, 255, 128, 7]);
  const header = (options as { headers: Record<string, string> }).headers['x-qingyu-request']!;
  expect(JSON.parse(new TextDecoder().decode(Uint8Array.from(atob(header), char => char.charCodeAt(0)))))
    .toEqual({ url: 'https://unit.invalid/test/a?x=1', method: 'PUT', headers: { 'x-amz-date': '1' }, hasBody: true });
  expect(response.status).toBe(206);
  expect(response.headers).toEqual({ etag: '"中"' });
  expect([...new Uint8Array(response.arrayBuffer)]).toEqual([0, 255, 128, 7]);
  vi.mocked(invoke).mockResolvedValueOnce(Array.from(reply.subarray(0, 4 + meta.length)));
  const empty = await nativeRequest({ url: 'https://unit.invalid/test/b', method: 'GET' });
  expect(JSON.parse(new TextDecoder().decode(Uint8Array.from(atob((vi.mocked(invoke).mock.calls[1]![2] as { headers: Record<string, string> }).headers['x-qingyu-request']!), char => char.charCodeAt(0)))).hasBody).toBe(false);
  expect(empty.text).toBe('');
  vi.mocked(invoke).mockResolvedValueOnce(new Uint8Array([0, 0, 0, 9, 1]).buffer);
  await expect(nativeRequest({ url: 'https://unit.invalid/test/c', method: 'GET' })).rejects.toThrow('S3 响应格式无效');
});
it('redacts detailed connection errors and does not sync or mark the notebook as synced', async () => {
  persisted = config;
  vi.mocked(invoke).mockImplementation(async command => {
    if (command === 'sync_load_profile') return persisted;
    if (command === 'sync_engine_test') throw 'TLS failed private-id private-secret';
  });
  const refresh = vi.fn(), prepare = vi.fn(), states: SyncStatus[] = [];
  const session = createSyncSession({} as Notebook, refresh, prepare);
  session.subscribe(status => states.push(status));
  await expect(session.test({ ...config, timeout: 299, tlsVerify: false, forcePathStyle: false, concurrency: 16 })).rejects.toThrow('TLS failed [已隐藏] [已隐藏]');
  expect(invoke).toHaveBeenCalledWith('sync_engine_test', { profile: expect.objectContaining({ endpoint: config.endpoint, bucket: config.bucket, prefix: config.prefix, forcePathStyle: false, timeout: 299, tlsVerify: false }) });
  expect(states.at(-1)).toMatchObject({ busy: false, error: true });
  expect(states.at(-1)?.lastSyncedAt).toBeUndefined();
  expect(prepare).not.toHaveBeenCalled(); expect(refresh).not.toHaveBeenCalled();
});
it('saves incomplete drafts in order, waits on exit, and keeps legacy nonsecret fields', async () => {
  localStorage.setItem('qingyu.s3-profile.v1', JSON.stringify({ ...config, accessKeyId: 'ignored', secretAccessKey: 'ignored' }));
  const session = createSyncSession({} as Notebook, vi.fn(), () => true);
  expect(await session.load()).toMatchObject({ endpoint: config.endpoint, accessKeyId: '', secretAccessKey: '' });
  const a = session.save({ ...config, accessKeyId: '', secretAccessKey: '' });
  const b = session.save({ ...config, secretAccessKey: 'new-secret' });
  await session.flush(); await Promise.all([a, b]);
  expect(persisted?.secretAccessKey).toBe('new-secret'); expect(localStorage.length).toBe(0);
});
it('does not replace stored credentials when loading or saving fails', async () => {
  persisted = config;
  const session = createSyncSession({} as Notebook, vi.fn(), () => true); await session.load();
  vi.mocked(invoke).mockRejectedValueOnce(new Error('凭据存储已锁定'));
  await expect(session.save({ ...config, secretAccessKey: '' })).rejects.toThrow('已锁定');
  await expect(session.flush()).rejects.toThrow('已锁定'); expect(persisted).toEqual(config);
  expect(await session.load()).toEqual(config);
  await session.save(config); await expect(session.flush()).resolves.toBeUndefined();
  const another = createSyncSession({} as Notebook, vi.fn(), () => true);
  vi.mocked(invoke).mockRejectedValueOnce(new Error('读取失败'));
  await expect(another.load()).rejects.toThrow('读取失败'); expect(persisted).toEqual(config);
});
it('serializes simultaneous requests before asynchronous editor flushing and recovers on failure', async () => {
  persisted = config;
  let finish!: (value: boolean) => void; const prepare = vi.fn(() => new Promise<boolean>(resolve => { finish = resolve; }));
  const session = createSyncSession({} as Notebook, vi.fn(), prepare), states: SyncStatus[] = [];
  session.subscribe(status => states.push(status));
  const first = session.run(config);
  await vi.waitFor(() => expect(prepare).toHaveBeenCalledOnce());
  await expect(session.save({ ...config, mode: 'cloud' })).rejects.toThrow('结束后可以切换');
  await expect(session.run(config)).rejects.toThrow('正在进行'); finish(false);
  await expect(first).rejects.toBeInstanceOf(SyncSnapshotChanged); expect(states.at(-1)?.busy).toBe(false); expect(states.at(-1)?.error).toBe(false); expect(invoke).not.toHaveBeenCalledWith('sync_engine_run', expect.anything());
});
it('flushes the editor before Rust sync and removes credentials from error messages', async () => {
  persisted = config;
  const prepare = vi.fn(() => true), refresh = vi.fn();
  vi.mocked(invoke).mockImplementation(async command => {
    if (command === 'sync_load_profile') return persisted;
    if (command === 'sync_engine_run') throw new Error('private-secret private-id');
  });
  const session = createSyncSession({} as Notebook, refresh, prepare);
  await expect(session.run(config)).rejects.toThrow('[已隐藏] [已隐藏]');
  expect(prepare).toHaveBeenCalledOnce(); expect(refresh).not.toHaveBeenCalled();
});
it('reports a locked sync target without finishing or failing the sync', async () => {
  persisted = config;
  const refresh = vi.fn(), states: SyncStatus[] = [];
  vi.mocked(invoke).mockImplementation(async (command, args) => {
    if (command === 'sync_load_profile') return persisted;
    if (command === 'sync_save_profile') { persisted = structuredClone((args as { profile: S3Settings }).profile); return; }
    if (command === 'sync_engine_run') throw syncPasswordRequired;
  });
  const session = createSyncSession({} as Notebook, refresh, () => true);
  session.subscribe(status => states.push(status));
  await session.run(config);
  expect(states.at(-1)).toMatchObject({ busy: false, error: false, message: syncPasswordRequired, passwordRequired: {} });
  expect(states.at(-1)?.lastSyncedAt).toBeUndefined();
  expect(refresh).not.toHaveBeenCalled();
  await session.save({ ...config, prefix: 'new-prefix' });
  expect(states.at(-1)?.passwordRequired).toBeUndefined();
});
it('rejects manual sync in cloud mode, preserves the S3 profile, and allows it after reselecting S3', async () => {
  const session = createSyncSession({} as Notebook, vi.fn(), () => true);
  await expect(session.run(config)).rejects.toThrow('切换至 S3 同步');
  await session.save({ ...config, mode: 'cloud' });
  const reopened = createSyncSession({} as Notebook, vi.fn(), () => true);
  await expect(reopened.run({ ...config, mode: 's3' })).rejects.toThrow('切换至 S3 同步');
  expect(invoke).not.toHaveBeenCalledWith('sync_engine_run', expect.anything());
  expect(await reopened.load()).toEqual({ ...config, mode: 'cloud' });
  await reopened.save({ ...config, mode: 's3' });
  vi.mocked(invoke).mockImplementation(async (command, args) => {
    if (command === 'sync_load_profile') return persisted;
    if (command === 'sync_save_profile') { persisted = structuredClone((args as { profile: S3Settings }).profile); return; }
    if (command === 'sync_engine_run') return { notes: 0, folders: 0, assets: 0, conflicts: 0 };
  });
  await reopened.run(config);
  expect(invoke).toHaveBeenCalledWith('sync_engine_run', expect.objectContaining({ accountId: null }));
});

it('runs cloud sync directly in Rust and never saves cloud credentials as a custom S3 profile', async () => {
  persisted = { ...config, mode: 'cloud' };
  vi.mocked(invoke).mockImplementation(async command => {
    if (command === 'sync_load_profile') return persisted;
    if (command === 'sync_engine_run') return { notes: 1, folders: 0, assets: 0, conflicts: 0 };
  });
  const session = createSyncSession({} as Notebook, vi.fn(), () => true);
  await session.run(config, 'account-id');
  expect(invoke).toHaveBeenCalledWith('sync_engine_run', { profile: null, accountId: 'account-id', onDemand: false });
  expect(invoke).not.toHaveBeenCalledWith('sync_save_profile', expect.anything());
  expect(await session.load()).toEqual(persisted);
});

it('reports distinct SyncSnapshotChanged notices depending on whether auto-sync is enabled', async () => {
  persisted = { ...config, mode: 's3' };
  vi.mocked(invoke).mockImplementation(async command => {
    if (command === 'sync_load_profile') return persisted;
    if (command === 'sync_engine_run') throw '同步期间本机笔记发生变化，已保留新内容，请再次同步';
  });
  const autoStates: SyncStatus[] = [];
  const autoSession = createSyncSession({} as Notebook, vi.fn(), () => true, false, undefined, () => true);
  autoSession.subscribe(state => autoStates.push(state));
  await expect(autoSession.run(config)).rejects.toBeInstanceOf(SyncSnapshotChanged);
  expect(autoStates.at(-1)?.message).toBe('正在编辑，稍后自动同步');
  expect(autoStates.at(-1)?.error).toBe(false);

  const manualStates: SyncStatus[] = [];
  const manualSession = createSyncSession({} as Notebook, vi.fn(), () => true, false, undefined, () => false);
  manualSession.subscribe(state => manualStates.push(state));
  await expect(manualSession.run(config)).rejects.toBeInstanceOf(SyncSnapshotChanged);
  expect(manualStates.at(-1)?.message).toBe('笔记刚有改动，请再同步一次');
  expect(manualStates.at(-1)?.error).toBe(false);
});
