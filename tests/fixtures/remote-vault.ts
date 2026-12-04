import { assetPath } from '../../src/sync-files';
import * as core from '../../src/vendor/mdsync/core';

export type RemoteAsset = { path: string; bytes: Uint8Array; mtime: number };

const scope: core.Scope = {
  includes: path => path.startsWith('assets/'), owns: path => path.startsWith('assets/'),
  canDescend: path => path === '' || path === 'assets',
  classify: () => 'vault', isIgnoredByPattern: () => false, getCategory: () => null, isSettingsJson: () => false,
  loadsOnStartup: () => false, pluginIdOf: () => null,
};

/** 只装附件的内存文件夹，给 mdsync 上传用。 */
function memoryAdapter(assets: RemoteAsset[]): core.Adapter {
  // 同步库里附件都平铺在 assets/ 下，文件名是编码后的原路径。
  const files = new Map(assets.map(asset => [assetPath(asset.path), asset]));
  const folders = new Set<string>(['', 'assets']);
  const children = (path: string) => (entry: string) => entry !== path && entry.startsWith(path ? `${path}/` : '')
    && !entry.slice(path ? path.length + 1 : 0).includes('/');
  return {
    async list(path) {
      return { files: [...files.keys()].filter(children(path)), folders: [...folders].filter(children(path)) };
    },
    async stat(path) {
      const file = files.get(path);
      if (file) return { type: 'file', ctime: file.mtime, mtime: file.mtime, size: file.bytes.length };
      return folders.has(path) ? { type: 'folder', ctime: 0, mtime: 0, size: 0 } : null;
    },
    async exists(path) { return files.has(path) || folders.has(path); },
    async readBinary(path) { return files.get(path)!.bytes.slice().buffer as ArrayBuffer; },
    async read(path) { return new TextDecoder().decode(files.get(path)!.bytes); },
    async writeBinary() { throw new Error('只读'); },
    async write() { throw new Error('只读'); },
    async mkdir() { throw new Error('只读'); },
    async remove() { throw new Error('只读'); },
    async rmdir() { throw new Error('只读'); },
  };
}

/**
 * 按同步库格式把附件加密放进远端，返回发布后的索引。
 * 附件下载、升级前取回附件这些测试只关心“远端已经有这份附件”，不需要再跑一遍完整同步。
 */
export async function seedRemoteAssets(storage: core.Storage, key: CryptoKey, assets: RemoteAsset[]): Promise<core.Head> {
  const deps: core.Dependencies = {
    space: core.VAULT_SPACE, adapter: memoryAdapter(assets), storage, scope, key,
    state: { deviceId: 'seed-device', vaultId: null, baseline: null, hashCache: {} },
    maxFileBytes: 100 * 1024 * 1024, concurrency: 2, history: { horizon: null },
  };
  const result = await core.compare(deps);
  return core.pushPaths(deps, result, result.diff.localChanges.map(change => change.path));
}
