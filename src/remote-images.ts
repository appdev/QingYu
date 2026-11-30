import { GFM, parser } from '@lezer/markdown';

const markdownParser = parser.configure([GFM]);

export interface RemoteImageMatch {
  readonly from: number;
  readonly to: number;
  readonly raw: string;
  readonly url: string;
}

export interface RemoteImageReplacement {
  readonly from: number;
  readonly to: number;
  readonly expected: string;
  readonly insert: string;
}

export interface LocalizeRemoteImagesResult {
  readonly total: number;
  readonly converted: number;
  readonly failed: number;
  readonly firstError?: string;
  readonly replacements: readonly RemoteImageReplacement[];
}

function unescapeMarkdownUrl(value: string) {
  return value.replace(/\\([\\`*{}\[\]()#+\-.!_|>~&])/gu, '$1');
}

export function encodeAttachmentDestination(path: string) {
  return path
    .split('/')
    .map(part => encodeURIComponent(part).replace(/[()']/g, char => `%${char.charCodeAt(0).toString(16).toUpperCase()}`))
    .join('/');
}

/** Find all remote http(s) Markdown images outside code blocks and inline code. */
export function findRemoteImages(source: string): RemoteImageMatch[] {
  const matches: RemoteImageMatch[] = [];
  const tree = markdownParser.parse(source);
  tree.iterate({
    enter(node) {
      if (node.name !== 'Image') return;
      const openingDestination = node.node.getChildren('LinkMark')[2];
      const urlNode = openingDestination
        ? node.node.getChildren('URL').find(url => url.from >= openingDestination.to)
        : null;
      if (!urlNode) return;
      const raw = source.slice(urlNode.from, urlNode.to);
      const trimmed = raw.trim();
      const unwrapped = trimmed.startsWith('<') && trimmed.endsWith('>') ? trimmed.slice(1, -1).trim() : trimmed;
      const candidate = unescapeMarkdownUrl(unwrapped);
      if (!/^https?:\/\//i.test(candidate)) return;
      try {
        const parsed = new URL(candidate);
        if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return;
      } catch {
        return;
      }
      matches.push({ from: urlNode.from, to: urlNode.to, raw, url: candidate });
    },
  });
  return matches;
}

export async function localizeRemoteImages(
  source: string,
  download: (url: string) => Promise<{ path: string }>,
  options: { concurrency?: number; onProgress?: (done: number, total: number) => void } = {},
): Promise<LocalizeRemoteImagesResult> {
  const matches = findRemoteImages(source);
  if (!matches.length) return { total: 0, converted: 0, failed: 0, replacements: [] };

  const uniqueUrls = [...new Set(matches.map(match => match.url))];
  const resolved = new Map<string, string>();
  let done = 0;
  let failed = 0;
  let firstError: string | undefined;
  let nextIndex = 0;
  const workerCount = Math.max(1, Math.min(options.concurrency ?? 3, uniqueUrls.length));

  const runWorker = async () => {
    while (nextIndex < uniqueUrls.length) {
      const url = uniqueUrls[nextIndex++]!;
      try {
        const imported = await download(url);
        resolved.set(url, encodeAttachmentDestination(imported.path));
      } catch (error) {
        failed += 1;
        if (!firstError) firstError = error instanceof Error ? error.message : String(error);
      } finally {
        done += 1;
        options.onProgress?.(done, uniqueUrls.length);
      }
    }
  };

  await Promise.all(Array.from({ length: workerCount }, runWorker));

  const replacements: RemoteImageReplacement[] = [];
  for (const match of matches) {
    const localPath = resolved.get(match.url);
    if (!localPath) continue;
    replacements.push({
      from: match.from,
      to: match.to,
      expected: match.raw,
      insert: localPath,
    });
  }

  return {
    total: uniqueUrls.length,
    converted: resolved.size,
    failed,
    firstError,
    replacements,
  };
}
