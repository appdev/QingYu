/** 同步库里附件的路径：原路径编码后平铺在 assets/ 下，和 Rust 同步引擎的格式一致。 */
const encoder = new TextEncoder(), decoder = new TextDecoder('utf-8', { fatal: true });
const encodeId = (id: string) => btoa(String.fromCharCode(...encoder.encode(id))).replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '');
export type AssetPlaceholder = { hash: string; size: number; mtime: number };
export type AssetPlaceholders = Record<string, AssetPlaceholder>;
export const MAX_ASSET_BYTES = 64 * 1024 * 1024;
export function assetPath(path: string) { return `assets/${encodeId(path)}.bin`; }
export function assetRelative(path: string) {
  const match = /^assets\/([A-Za-z0-9_-]+)\.bin$/.exec(path);
  if (!match) throw new Error('附件同步路径无效');
  const value = decoder.decode(Uint8Array.from(atob(match[1]!.replaceAll('-', '+').replaceAll('_', '/')), char => char.charCodeAt(0)));
  if (assetPath(value) !== path || value.split('/').at(-1)?.toLowerCase() === 's3-connection.json' || value.includes('\\') || value.includes(':') || /[\x00-\x1f\x7f]/.test(value) || (/\.(md|markdown|txt)$/i.test(value) && !value.split('/').includes('.attachments')) ||
      value.split('/').some(part => !part || part === '.' || part === '..' || ['.qingyu', '.qingyu-conflicts', '.git'].includes(part.toLowerCase()))) throw new Error('附件路径超出笔记库范围或属于内部文件');
  return value;
}
