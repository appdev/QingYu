import { beforeEach, describe, expect, it, vi } from 'vitest';
import { randomBytes } from 'node:crypto';
import { Notebook, type Library } from '../src/notebook';
import { assetPath, assetRelative, type AssetPlaceholders } from '../src/sync-files';
import { createStore, normalizeSettings, openKey, withCloudCredentials, type S3Grant } from '../src/sync-store';
import * as core from '../src/vendor/mdsync/core';
import { seedRemoteAssets } from './fixtures/remote-vault';
import { createAssetFetcher, downloadAsset } from '../src/asset-fetch';
import { manageSyncPassword, openProtectedKey, syncPasswordRequired, type KeyCache } from '../src/sync-password';
import { createSyncSession } from '../src/sync-session';
import { invoke } from '@tauri-apps/api/core';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

vi.hoisted(() => {
  Object.assign(globalThis, { window: globalThis });
  if (typeof navigator !== 'undefined') Object.defineProperty(navigator, 'onLine', { value: true, configurable: true });
});
const encoder = new TextEncoder();
const config = { endpoint: 'https://unit.invalid', bucket: 'test', prefix: 'qingyu/test', region: 'us-east-1', accessKeyId: 'test-only', secretAccessKey: 'test-only' };
const original: Library = { version: 1, activeId: 'note-a', folders: [{ id: 'default', name: '备忘录' }, { id: 'empty/中文', name: '空文件夹' }],
  notes: [{ id: 'note-a', folderId: 'default', createdAt: 1000, updatedAt: 1000, source: '# 标题\r\n\r\n第一段\r\n\r\n第二段\r\n\r\n第三段🙂\r\n' },
    { id: 'note-b', folderId: 'default', createdAt: 2000, updatedAt: 2000, source: '另一篇笔记' }] };

/** 本机只有占位记录、附件还在远端的笔记库，和按需下载模式同步后的样子一致。 */
function placeholderBook(target: string, head: core.Head, paths: string[]) {
  const book = new Notebook(structuredClone(original));
  let placeholders: AssetPlaceholders = Object.fromEntries(paths.map(path => {
    const { hash, size, mtime } = head.files[assetPath(path)]!;
    return [path, { hash, size, mtime }];
  }));
  const downloaded: { path: string; bytes: number[] }[] = [];
  const checkpoint = (count: number) => {
    const state = { deviceId: 'device-b', vaultId: head.vaultId, baseline: head, hashCache: {} };
    book.data.sync = count ? { version: 2, target, state, placeholderCount: count } : { version: 1, target, state };
  };
  checkpoint(paths.length);
  vi.spyOn(book, 'root', 'get').mockReturnValue('/test/library');
  vi.spyOn(book, 'readAssetPlaceholders').mockImplementation(async () => structuredClone(placeholders));
  vi.spyOn(book, 'materializeAsset').mockImplementation(async (_root, path, hash, bytes) => {
    if (placeholders[path]?.hash !== hash) throw new Error('附件占位已变化');
    const { [path]: _done, ...rest } = placeholders;
    placeholders = rest;
    downloaded.push({ path, bytes: Array.from(bytes) });
    checkpoint(Object.keys(placeholders).length);
  });
  return { book, placeholders: () => placeholders, downloaded: () => downloaded };
}
const deviceCache = (): KeyCache => {
  const keys = new Map<string, string>();
  return async (id, key) => { if (key) keys.set(id, key); return keys.get(id) ?? null; };
};
class S3 {
  objects = new Map<string, { bytes: Uint8Array; etag: string }>();
  sequence = 0;
  failWrites = false;
  failKey = '';
  corruptKey = '';
  omitEtags = false;
  beforePut?: (key: string, headers: Record<string, string>) => Promise<void>;
  handle = async (request: core.Request): Promise<core.Response> => {
    const url = new URL(request.url), key = decodeURIComponent(url.pathname).slice('/test/'.length);
    const headers = Object.fromEntries(Object.entries(request.headers ?? {}).map(([key, value]) => [key.toLowerCase(), value]));
    const respond = (status: number, bytes: Uint8Array = new Uint8Array(), etag?: string): core.Response => ({ status,
      headers: etag && !this.omitEtags ? { etag } : {}, arrayBuffer: bytes.slice().buffer as ArrayBuffer, text: new TextDecoder().decode(bytes), json: {} });
    if (request.method === 'PUT') {
      await this.beforePut?.(key, headers);
      if (this.failWrites || key.endsWith(this.failKey) && this.failKey) return respond(403);
      const found = this.objects.get(key);
      if (headers['if-none-match'] === '*' && found || headers['if-match'] && headers['if-match'] !== found?.etag) return respond(412);
      const bytes = new Uint8Array(request.body ?? new ArrayBuffer(0)).slice();
      const etag = `"opaque-${++this.sequence}"`;
      this.objects.set(key, { bytes, etag }); return respond(200, new Uint8Array(), etag);
    }
    if (request.method === 'GET' && url.searchParams.has('list-type')) {
      const prefix = url.searchParams.get('prefix') ?? '';
      const entries = [...this.objects].filter(([key]) => key.startsWith(prefix)).map(([key, value]) =>
        `<Contents><Key>${key}</Key><ETag>${value.etag}</ETag><LastModified>2026-11-11T00:00:00Z</LastModified></Contents>`).join('');
      return respond(200, encoder.encode(`<ListBucketResult><IsTruncated>false</IsTruncated>${entries}</ListBucketResult>`));
    }
    if (request.method === 'DELETE') { this.objects.delete(key); return respond(204); }
    const found = this.objects.get(key);
    if (!found) return respond(404, encoder.encode('<Error><Code>NoSuchKey</Code></Error>'));
    if (headers['if-none-match'] === found.etag) return respond(304);
    return respond(200, key === this.corruptKey ? encoder.encode('corrupt') : found.bytes, found.etag);
  };
}
let server: S3;
beforeEach(() => { server = new S3(); core.setRequestHandler(server.handle); });
it('signs STS reads, routes cloud writes through the account and keeps the cloud key immutable', async () => {
  const prefix = 'users/aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee/';
  const grant: S3Grant = { ...config, prefix, protocolVersion: 2, configVersion: 7, provider: 's3',
    repository: 'example-vault', sessionToken: 'synthetic-token', credentialsExpireAt: Date.now() / 1000 + 600 };
  const reads = vi.fn(async (request: core.Request) => {
    expect(request.method).toBe('GET');
    expect(request.headers?.['x-amz-security-token']).toBe(grant.sessionToken);
    expect(request.headers?.Authorization).toMatch(/SignedHeaders=[^,]+x-amz-security-token/);
    const response = await server.handle(request);
    return response.status === 404 ? { ...response, status: 403, text: '<Error><Code>AccessDenied</Code></Error>' } : response;
  });
  core.setRequestHandler(reads);
  const upload = vi.fn(async ({ configVersion, key, ifMatch, ifNoneMatch }: import('../src/sync-store').CloudUpload, bytes: Uint8Array) => {
    expect(configVersion).toBe(7);
    expect(key.startsWith(prefix)).toBe(true);
    const path = key.slice(prefix.length);
    if (path === 'qingyu-key.json') {
      expect(ifNoneMatch).toBe('*');
      expect(bytes.byteLength).toBeLessThanOrEqual(4096);
    } else if (path === 'vault-v2/manifest.json.enc') {
      expect(ifMatch || ifNoneMatch).toBeTruthy();
      expect(bytes.byteLength).toBeLessThanOrEqual(4 * 1024 * 1024);
    } else {
      expect(path).toMatch(/^vault-v2\/(objects|chunks|recipes|history)\/[0-9a-f]{64}(?:\.json\.enc)?$/);
      if (path.includes('/objects/')) expect(bytes.byteLength).toBeLessThanOrEqual(256 * 1024);
    }
    const response = await server.handle({ url: `https://unit.invalid/test/${key}`, method: 'PUT',
      headers: ifMatch ? { 'If-Match': ifMatch } : ifNoneMatch ? { 'If-None-Match': ifNoneMatch } : {},
      body: bytes.slice().buffer as ArrayBuffer });
    return response.status;
  });
  const remove = vi.fn(async (_version: number, keys: string[]) => { for (const key of keys) server.objects.delete(key); });
  const target = normalizeSettings(withCloudCredentials(grant, async () => { throw new Error('unexpected refresh'); }, { upload, delete: remove }));
  const cacheA = deviceCache(), cacheB = deviceCache();
  const initial = await manageSyncPassword(target, cacheA);
  expect(initial).toMatchObject({ state: 'new', immutable: true });
  await manageSyncPassword(target, cacheA, { ...initial, password: 'synthetic repository password' });
  const store = createStore(target);
  await expect(openProtectedKey(store, cacheB)).rejects.toThrow('需要输入数据仓库密钥');
  await manageSyncPassword(target, cacheB, { ...await manageSyncPassword(target, cacheB), password: 'synthetic repository password' });

  // A 写进去的附件，B 用自己解开的密钥能原样读回。
  // 留出加密开销，整份放得进云存储单个对象的上限。
  const attachment = Uint8Array.from(randomBytes(200 * 1024));
  const head = await seedRemoteAssets(store, await openProtectedKey(store, cacheA), [{ path: 'near-limit.bin', bytes: attachment, mtime: 1000 }]);
  const entry = head.files[assetPath('near-limit.bin')]!;
  await expect(downloadAsset(createStore(target), entry.hash, entry.size, core.loadRemoteBytes, storage => openProtectedKey(storage, cacheB)))
    .resolves.toEqual(attachment);
  expect(reads).toHaveBeenCalled();

  expect(await store.putManifest!(Uint8Array.of(1), '"stale"')).toBe(false);
  const before = upload.mock.calls.length;
  await expect(manageSyncPassword(target, cacheA, { ...await manageSyncPassword(target, cacheA), password: 'new password' }))
    .rejects.toThrow('云存储密钥设定后不可修改');
  expect(upload).toHaveBeenCalledTimes(before);
  const stored = (await store.list('objects/'))[0]!;
  await store.delete(stored);
  expect(remove).toHaveBeenCalledWith(7, [`${prefix}vault-v2/${stored}`]);
});
it('validates S3 transport options and keeps secure defaults for existing profiles', () => {
  expect(normalizeSettings(config)).toMatchObject({ forcePathStyle: true, concurrency: 2 });
  expect(normalizeSettings({ ...config, forcePathStyle: false, timeout: 299, tlsVerify: false, concurrency: 16 })).toMatchObject({ forcePathStyle: false, concurrency: 16 });
  for (const options of [{ timeout: 0 }, { timeout: 301 }, { timeout: 1.2 }, { concurrency: 0 }, { concurrency: 17 }, { tlsVerify: 'false' }, { forcePathStyle: 'true' }]) {
    expect(() => normalizeSettings({ ...config, ...options } as never)).toThrow();
  }
});
it('uses a fresh v2 prefix with two devices, conditionally resets its password and preserves the old prefix', async () => {
  const legacy = createStore(normalizeSettings(config));
  await seedRemoteAssets(legacy, await openKey(legacy), [{ path: 'legacy.pdf', bytes: Uint8Array.of(1, 2, 3), mtime: 1 }]);
  const oldObjects = new Map(server.objects);
  const target = normalizeSettings({ ...config, prefix: `${config.prefix}-v2-${crypto.randomUUID()}` });
  const store = createStore(target);
  const cacheA = deviceCache(), cacheB = deviceCache(), cacheC = deviceCache();
  const password = 'e\u0301', newPassword = '钥'.repeat(350);
  await expect(openProtectedKey(store, cacheA)).rejects.toThrow('需要输入数据仓库密钥');
  expect(await store.get('qingyu-key.json')).toBeNull();
  const setup = await manageSyncPassword(target, cacheA);
  expect(setup.state).toBe('new');
  await expect(manageSyncPassword(target, cacheA, { ...setup, password: '' })).rejects.toThrow('请输入数据仓库密钥');
  const creations = await Promise.allSettled([
    manageSyncPassword(target, cacheA, { ...setup, password }),
    manageSyncPassword(target, cacheB, { ...setup, password }),
  ]);
  expect(creations.filter(result => result.status === 'fulfilled')).toHaveLength(1);
  const [unlocked, locked] = creations[0]!.status === 'fulfilled' ? [cacheA, cacheB] : [cacheB, cacheA];
  const envelope = () => server.objects.get(`${target.prefix}/qingyu-key.json`)!;
  const keyInfo = () => JSON.parse(new TextDecoder().decode(envelope().bytes));
  expect(keyInfo()).toMatchObject({ version: 2, protection: 'password', kdf: { name: 'PBKDF2-SHA256', iterations: 600000, normalization: 'NFC' } });
  expect(keyInfo()).not.toHaveProperty('key');
  expect(new TextDecoder().decode(envelope().bytes)).not.toContain(password);
  const head = await seedRemoteAssets(store, await openProtectedKey(store, unlocked), [{ path: 'shared.pdf', bytes: Uint8Array.of(4, 5, 6), mtime: 2 }]);
  const shared = head.files[assetPath('shared.pdf')]!;
  await expect(openProtectedKey(store, locked)).rejects.toThrow('需要输入数据仓库密钥');
  const unlock = await manageSyncPassword(target, locked);
  expect(unlock.state).toBe('locked');
  await expect(manageSyncPassword(target, locked, { ...unlock, password: 'incorrect-password' })).rejects.toThrow('密钥错误或密钥文件已损坏');
  await manageSyncPassword(target, locked, { ...unlock, password: password.normalize('NFC') });
  const readShared = (cache: KeyCache) => downloadAsset(store, shared.hash, shared.size, core.loadRemoteBytes, storage => openProtectedKey(storage, cache));
  await expect(readShared(locked)).resolves.toEqual(Uint8Array.of(4, 5, 6));
  const before = keyInfo();
  const changes = new Map(server.objects);
  const reset = await manageSyncPassword(target, unlocked);
  expect(reset.state).toBe('unlocked');
  await manageSyncPassword(target, unlocked, { ...reset, password: newPassword });
  expect(keyInfo()).toMatchObject({ keyId: before.keyId });
  expect(keyInfo().kdf.salt).not.toBe(before.kdf.salt);
  expect(keyInfo().nonce).not.toBe(before.nonce);
  for (const [name, before] of changes) if (name !== `${target.prefix}/qingyu-key.json`) expect(server.objects.get(name)).toBe(before);
  await expect(manageSyncPassword(target, locked, { ...reset, password })).rejects.toThrow('状态已变更');
  // 换密码只重新包装同一把数据密钥，已经解锁的设备照常读取。
  await expect(readShared(locked)).resolves.toEqual(Uint8Array.of(4, 5, 6));
  const after = await manageSyncPassword(target, cacheC);
  await expect(manageSyncPassword(target, cacheC, { ...after, password })).rejects.toThrow('密钥错误或密钥文件已损坏');
  await manageSyncPassword(target, cacheC, { ...after, password: newPassword });
  const other = { ...target, prefix: `${target.prefix}-other` };
  server.objects.set(`${other.prefix}/qingyu-key.json`, envelope());
  await expect(openProtectedKey(createStore(other), cacheC)).rejects.toThrow('需要输入数据仓库密钥');
  const foreign = await manageSyncPassword(other, cacheC);
  await expect(manageSyncPassword(other, cacheC, { ...foreign, password: newPassword })).rejects.toThrow('密钥错误或密钥文件已损坏');
  for (const [name, before] of oldObjects) expect(server.objects.get(name)).toBe(before);
  await expect(manageSyncPassword(normalizeSettings(config), cacheA)).rejects.toThrow('旧密钥格式');
  await expect(openKey(store)).rejects.toThrow('Web 部署端请使用独立同步前缀');
}, 15_000);
it('still unlocks v2 key files written before the NFC marker', async () => {
  const target = normalizeSettings(config);
  const password = 'legacy cafe\u0301 password';
  const salt = core.randomBytes(16) as Uint8Array<ArrayBuffer>, nonce = core.randomBytes(12) as Uint8Array<ArrayBuffer>;
  const raw = core.randomBytes(32) as Uint8Array<ArrayBuffer>, keyId = await core.sha256Hex(raw);
  const material = await crypto.subtle.importKey('raw', encoder.encode(password), 'PBKDF2', false, ['deriveKey']);
  const key = await crypto.subtle.deriveKey({ name: 'PBKDF2', hash: 'SHA-256', salt, iterations: 600_000 },
    material, { name: 'AES-GCM', length: 256 }, false, ['encrypt']);
  const wrapped = await crypto.subtle.encrypt({
    name: 'AES-GCM', iv: nonce, additionalData: encoder.encode(JSON.stringify(['qingyu-key.json', 2, target.prefix, keyId])),
  }, key, raw);
  await createStore(target).putIfAbsent('qingyu-key.json', encoder.encode(JSON.stringify({
    version: 2, protection: 'password', keyId,
    kdf: { name: 'PBKDF2-SHA256', iterations: 600_000, salt: Buffer.from(salt).toString('base64') },
    nonce: Buffer.from(nonce).toString('base64'), wrapped: Buffer.from(wrapped).toString('base64'),
  })));
  const cache = vi.fn<KeyCache>().mockResolvedValue(null);
  const info = await manageSyncPassword(target, cache);
  await expect(manageSyncPassword(target, cache, { ...info, password })).resolves.toMatchObject({ state: 'unlocked' });
  expect(cache).toHaveBeenLastCalledWith(createStore(target).identity(), Buffer.from(raw).toString('base64'));
});
describe('attachments kept on the remote', () => {
  it.each(['cloud', 's3'] as const)('recovers v1 on-demand attachments before the mobile %s upgrade', async mode => {
    const old = { ...config, prefix: 'upgrade-old' };
    const next = { ...config, mode, prefix: mode === 'cloud' ? 'upgrade-old/vault-v2' : 'upgrade-new' };
    const document = new Uint8Array(1_000_000).fill(7);
    const legacy = createStore(normalizeSettings(old));
    const head = await seedRemoteAssets(legacy, await openKey(legacy), [{ path: 'document.pdf', bytes: document, mtime: 1 }]);
    const b = placeholderBook(legacy.identity(), head, ['document.pdf']);
    vi.spyOn(b.book, 'reload').mockResolvedValue();
    expect(b.placeholders()['document.pdf']).toBeDefined();
    const previous = new Map(server.objects);
    let profile = { ...old, mode };
    let passwordState: { state: 'setup' | 'locked' | 'unlocked'; hasKey: boolean } = { state: 'setup', hasKey: false };
    const keys = new Map<string, string>();
    const engineRuns: { placeholders: number }[] = [];
    const native = vi.mocked(invoke);
    vi.stubGlobal('__TAURI_INTERNALS__', {});
    native.mockImplementation(async (command, args, options) => {
      if (command === 'sync_load_profile') return profile as never;
      if (command === 'sync_save_profile') { profile = (args as { profile: typeof profile }).profile; return; }
      if (command === 'account_sync_config') return { ...old, concurrentReqs: 2, credentialsExpireAt: Date.now() / 1000 + 1200 } as never;
      if (command === 'sync_cached_key') {
        const { target, key } = args as { target: string; key?: string };
        if (key) keys.set(target, key);
        return (keys.get(target) ?? null) as never;
      }
      if (command === 'sync_request') {
        const encoded = (options?.headers as Record<string, string>)['x-qingyu-request']!;
        const { hasBody, ...request } = JSON.parse(Buffer.from(encoded, 'base64').toString('utf8'));
        const reply = await server.handle({ ...request, ...(hasBody ? { body: (args as Uint8Array).slice().buffer } : {}) });
        const header = encoder.encode(JSON.stringify({ status: reply.status, headers: reply.headers }));
        const bytes = new Uint8Array(4 + header.length + reply.arrayBuffer.byteLength);
        new DataView(bytes.buffer).setUint32(0, header.length);
        bytes.set(header, 4);
        bytes.set(new Uint8Array(reply.arrayBuffer), 4 + header.length);
        return bytes.buffer as never;
      }
      // Rust 引擎在这里只做替身：记录调用时本机还剩多少占位附件，旧前缀按旧密钥格式拒绝。
      if (command === 'sync_engine_run') {
        engineRuns.push({ placeholders: Object.keys(b.placeholders()).length });
        const { profile: runProfile } = args as { profile: typeof config | null };
        if (mode === 's3' && runProfile?.prefix === old.prefix) throw '该同步库使用旧密钥格式，请使用新的同步前缀';
        if (passwordState.state !== 'unlocked') throw syncPasswordRequired;
        return { notes: 1, folders: 1, assets: 1, conflicts: 0 } as never;
      }
      if (command === 'sync_engine_password') {
        const { action } = args as { action: { state: string; password?: string } | null };
        if (action?.password) passwordState = { state: 'unlocked', hasKey: true };
        return passwordState as never;
      }
    });
    try {
      let resumed: Promise<void> | undefined;
      const unlocked = vi.fn((settings: typeof config, id: string) => { resumed = session.run(settings, id); });
      const session = createSyncSession(b.book, () => {}, () => true, true, unlocked);
      const account = mode === 'cloud' ? 'test-owner' : undefined;
      // A custom target might already have been edited. Returning to the old target must still offer recovery.
      if (mode === 's3') {
        await expect(session.run(old)).rejects.toThrow('旧密钥格式');
        expect(b.placeholders()).toEqual({});
      }
      await session.run(next, account);
      expect(b.placeholders()).toEqual({});
      expect(b.downloaded()).toEqual([{ path: 'document.pdf', bytes: Array.from(document) }]);
      // 换目标前附件必须已经取回，Rust 引擎才不会因占位附件拒绝同步。
      expect(engineRuns.at(-1)).toEqual({ placeholders: 0 });
      const state = await session.password!(next, account);
      expect(unlocked).not.toHaveBeenCalled();
      await session.password!(next, account, { ...state, password: 'test upgrade password' });
      if (account) {
        expect(unlocked).toHaveBeenCalledExactlyOnceWith(next, account);
        await resumed;
        await session.password!(next, account);
        expect(unlocked).toHaveBeenCalledOnce();
      } else {
        expect(unlocked).not.toHaveBeenCalled();
        await session.run(next);
      }
      // 取回附件只读原目标，不改动原同步库里的任何对象。
      for (const [path, object] of previous) expect(server.objects.get(path)).toBe(object);
      if (mode === 's3') {
        const target = await core.sha256Hex(encoder.encode(createStore(normalizeSettings(next)).identity()));
        await session.save({ ...next, accessKeyId: '' });
        expect(native).not.toHaveBeenCalledWith('sync_cached_key', { target, forget: true });
        await session.save({ ...next, accessKeyId: '', secretAccessKey: '' });
        expect(native).toHaveBeenCalledWith('sync_cached_key', { target, forget: true });
      }
    } finally {
      vi.unstubAllGlobals();
      native.mockReset();
    }
  });
  it('coalesces downloads, verifies bytes and connects once per download', async () => {
    const large = new Uint8Array(1_000_000).fill(7);
    const storage = createStore(normalizeSettings(config));
    const head = await seedRemoteAssets(storage, await openKey(storage), [
      { path: 'a.pdf', bytes: large, mtime: 1 }, { path: 'b.pdf', bytes: large, mtime: 2 }]);
    const b = placeholderBook(storage.identity(), head, ['a.pdf', 'b.pdf']);
    const entry = b.placeholders()['a.pdf']!;
    await expect(downloadAsset(storage, entry.hash, entry.size, async () => new Uint8Array(entry.size))).rejects.toThrow('附件内容校验失败');
    expect(b.downloaded()).toEqual([]);
    const connect = vi.fn(async () => storage);
    const { fetchAsset } = createAssetFetcher(b.book, connect);
    const first = fetchAsset('a.pdf');
    expect(fetchAsset('a.pdf')).toBe(first);
    await expect(first).resolves.toBe(entry.hash);
    expect(connect).toHaveBeenCalledTimes(1);
    expect(b.downloaded()).toEqual([{ path: 'a.pdf', bytes: Array.from(large) }]);
    expect(Object.keys(b.placeholders())).toEqual(['b.pdf']);
    // 已经下载过、没有占位记录的路径直接跳过。
    await expect(fetchAsset('a.pdf')).resolves.toBeUndefined();
  });
  it('refuses a placeholder that no longer matches the sync baseline', async () => {
    const storage = createStore(normalizeSettings(config));
    const head = await seedRemoteAssets(storage, await openKey(storage), [{ path: 'a.pdf', bytes: Uint8Array.of(1, 2), mtime: 1 }]);
    const b = placeholderBook(storage.identity(), head, ['a.pdf']);
    b.book.data.sync!.state.baseline!.files[assetPath('a.pdf')]!.mtime = 99;
    await expect(createAssetFetcher(b.book, async () => storage).fetchAsset('a.pdf')).rejects.toThrow('附件占位与同步基线不匹配');
    expect(b.downloaded()).toEqual([]);
  });
  it('limits active attachment downloads to three across different paths', async () => {
    const bytes = new Uint8Array(1_000_000).fill(7);
    const paths = ['a.pdf', 'b.pdf', 'c.pdf', 'd.pdf'];
    const storage = createStore(normalizeSettings(config));
    const head = await seedRemoteAssets(storage, await openKey(storage), paths.map((path, i) => ({ path, bytes, mtime: i + 1 })));
    const b = placeholderBook(storage.identity(), head, paths);
    const permits: (() => void)[] = [];
    const { fetchAsset } = createAssetFetcher(b.book, () => new Promise(resolve => { permits.push(() => resolve(storage)); }));
    const jobs = paths.map(fetchAsset);
    await vi.waitFor(() => expect(permits).toHaveLength(3));
    permits[0]!();
    await vi.waitFor(() => expect(permits).toHaveLength(4));
    for (const permit of permits.slice(1)) permit();
    await Promise.all(jobs);
    expect(b.placeholders()).toEqual({});
  });
  it('rejects traversal, internal paths and non-canonical asset keys before accessing files', () => {
    for (const path of ['../outside.pdf', '/outside.pdf', '.qingyu/library.json', '.git/config', 'notes/x.md', 'a/../b.webp', 'a\\b.webp', 'app-config/s3-connection.json']) {
      expect(() => assetRelative(assetPath(path))).toThrow();
    }
    expect(assetRelative(assetPath('子目录/图片.webp'))).toBe('子目录/图片.webp');
  });
});
it('rejects an obsolete ETag and a duplicate initial create', async () => {
  const store = createStore(normalizeSettings(config)); await openKey(store);
  expect(await store.putManifest!(encoder.encode('first'), null)).toBe(true);
  const etag = server.objects.get(`${config.prefix}/${core.REMOTE_MANIFEST_KEY}`)!.etag;
  expect(await store.putManifest!(encoder.encode('second'), null)).toBe(false);
  expect(await store.putManifest!(encoder.encode('second'), etag)).toBe(true);
  expect(await store.putManifest!(encoder.encode('third'), etag)).toBe(false);
});
