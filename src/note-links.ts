import type { Library, Note } from './notebook';
import { markdownBody, noteSummary, noteTitle, plainMarkdownLine } from './document-text';
import { parseMarkdownLocalResourceReferences } from './vendor/markra/markdown/links';
import { GFM, parser } from '@lezer/markdown';
import { markraWikiLink, readWikiLink } from './vendor/markra/editor/codemirror/wiki-link';

const titleKey = (text: string) => text.trim().replace(/\s+/gu, ' ').toLowerCase();
const linkTitle = (note: Note) => note.title && note.title !== '无标题' ? note.title : noteTitle(note);
const canLink = (note: Note) => !note.trashed && !/[\[\]|\r\n]/u.test(linkTitle(note));
const fullTitle = (library: Library, note: Note, title = linkTitle(note)) => {
  const folder = library.folders.find(folder => folder.id === note.folderId);
  return folder ? `${folder.path || folder.name}/${title}` : title;
};

/** 指向这篇笔记的链接可能写成的名字（已按 titleKey 归一），给 Rust 端预筛引用用。 */
export function noteLinkKeys(library: Library, note: Note) {
  return [...new Set([linkTitle(note), noteTitle(note), fullTitle(library, note), fullTitle(library, note, noteTitle(note))].map(titleKey))];
}

export function resolveNoteLink(library: Library, written: string, current: Note | undefined) {
  function find(target: string) {
    if (!target.trim()) return current?.trashed ? undefined : current;
    const key = titleKey(target);
    const notes = library.notes.filter(note => !note.trashed);
    const titles = notes.filter(note => titleKey(linkTitle(note)) === key);
    const displayTitles = notes.filter(note => titleKey(noteTitle(note)) === key);
    return notes.find(note => titleKey(fullTitle(library, note)) === key)
      ?? titles.find(note => note.folderId === current?.folderId)
      ?? (titles.length === 1 ? titles[0] : undefined)
      ?? (titles.length === 0 && displayTitles.length === 1 ? displayTitles[0] : undefined);
  }
  const exact = find(written);
  if (exact) return { note: exact, heading: undefined };
  const hash = written.indexOf('#');
  return hash < 0 ? { note: undefined, heading: undefined }
    : { note: find(written.slice(0, hash)), heading: written.slice(hash + 1).trim() };
}

async function noteHeadings(source: string) {
  const { getMarkdownHeadings } = await import('@markra/markdown');
  return getMarkdownHeadings(source).map(({ from, title, titleMarkdown = title }) => ({
    from,
    title: titleMarkdown.includes('[[') ? plainMarkdownLine(titleMarkdown) : title,
    markdown: titleMarkdown,
  }));
}

export async function noteHeadingOffset(source: string, heading: string) {
  const key = titleKey(heading);
  if (!key) return undefined;
  const headings = (await noteHeadings(source)).map(({ from, title, markdown }) => ({
    from, key: titleKey(title), raw: titleKey(markdown),
  }));
  const exact = headings.find(heading => heading.key === key || heading.raw === key);
  return exact?.from ?? headings.find(heading => heading.key.replace(/[^\p{L}\p{N} -]/gu, '').replace(/ +/g, '-') === key)?.from;
}

export async function noteLinkHeadingChoices(library: Library, current: Note | undefined, query: string, draft?: string,
  readSource: (note: Note) => Promise<string> = async note => note.source) {
  const hash = query.indexOf('#');
  if (hash === -1) return [];
  const target = query.slice(0, hash).trim();
  if (!target) return [];
  const { note } = resolveNoteLink(library, target, current);
  if (!note || note.readOnly) return [];
  const body = markdownBody(note.id === current?.id ? draft ?? note.source : await readSource(note)).body;
  const first = body.search(/\S/u);
  const typed = titleKey(query.slice(hash + 1));
  const seen = new Set<string>();
  const starts: string[] = [], contains: string[] = [];
  for (const { from, title } of await noteHeadings(body)) {
    if (from <= first || /[\[\]|\r\n]/u.test(title)) continue;
    const key = titleKey(title);
    if (!key || !key.includes(typed) || seen.has(key)) continue;
    seen.add(key);
    (key.startsWith(typed) ? starts : contains).push(title);
  }
  const prefix = query.slice(0, hash + 1);
  return starts.concat(contains).slice(0, 8).map(title => ({ title, target: prefix + title }));
}

export function describeNoteLink(library: Library, target: string, current: Note | undefined) {
  const { note } = resolveNoteLink(library, target, current);
  if (!note) return undefined;
  const summary = noteSummary(note);
  const folder = library.folders.find(item => item.id === note.folderId)?.name ?? '备忘录';
  return { detail: summary === '无更多文本' ? undefined : summary, folder };
}

export function noteLinkChoices(library: Library, currentId: string, query: string) {
  const key = titleKey(query);
  const candidates = library.notes.filter(canLink);
  const counts = new Map<string, number>();
  const firstByPath = new Map<string, string>();
  for (const note of candidates) {
    const title = titleKey(linkTitle(note));
    counts.set(title, (counts.get(title) ?? 0) + 1);
    const path = titleKey(fullTitle(library, note));
    if (!firstByPath.has(path)) firstByPath.set(path, note.id);
  }
  return candidates.flatMap(note => {
    if (note.id === currentId) return [];
    const title = linkTitle(note), normalized = titleKey(title);
    const duplicate = (counts.get(normalized) ?? 0) > 1;
    const target = duplicate ? fullTitle(library, note) : title;
    if (!titleKey(target).includes(key) || /[\[\]|\r\n]/u.test(target)) return [];
    const owner = firstByPath.get(titleKey(target));
    if (owner && owner !== note.id) return [];
    return [{ title, target, detail: duplicate ? target.slice(0, -(title.length + 1)) : '', note }];
  }).sort((a, b) => Number(titleKey(b.title).startsWith(key)) - Number(titleKey(a.title).startsWith(key))
    || b.note.updatedAt - a.note.updatedAt || a.title.localeCompare(b.title)).slice(0, 8);
}

export function noteLinkMarkdown(target: string, selected: string) {
  const alias = selected.trim();
  return alias && titleKey(alias) !== titleKey(target.split('/').at(-1) ?? target) && !/[\[\]|\r\n]/u.test(alias)
    ? `[[${target}|${alias}]]` : `[[${target}]]`;
}

const wikiParser = parser.configure([GFM, markraWikiLink]);
export function retargetNoteLinks(library: Library, before: Note, title: string, current: Note) {
  const source = current.source;
  const edits: { from: number; to: number; text: string }[] = [];
  const target = fullTitle(library, before, title);
  if (source.includes('[[') && !/[\[\]|#\r\n]/u.test(target)) {
    const body = markdownBody(source).body;
    const offset = source.length - body.length;
    wikiParser.parse(body).iterate({ enter(node) {
      const card = node.name === 'WikiCard';
      if (!card && node.name !== 'WikiLink') return;
      const from = node.from + Number(card) + offset;
      const raw = source.slice(from, node.to + offset);
      const link = readWikiLink(raw);
      if (!link) return;
      const resolved = resolveNoteLink(library, link.target, current);
      if (resolved.note?.id !== before.id) return;
      const alias = raw.indexOf('|');
      const end = alias < 0 ? raw.length - 2 : alias - Number(raw[alias - 1] === '\\');
      edits.push({ from: from + 2, to: from + end, text: target + (resolved.heading ? `#${resolved.heading}` : '') });
    } });
  }
  if (current.path && before.path && /[\[(/]/u.test(source)) {
    const origin = 'https://qingyu.invalid/';
    const base = origin + current.path.split('/').map(encodeURIComponent).join('/');
    const expected = origin + before.path.split('/').map(encodeURIComponent).join('/');
    const extension = before.path.slice(before.path.lastIndexOf('.'));
    const filename = title.replaceAll(':', '-').replaceAll('/', ':') + extension;
    const destination = encodeURIComponent(filename).replaceAll('(', '%28').replaceAll(')', '%29');
    for (const reference of parseMarkdownLocalResourceReferences(source, true)) {
      if (reference.kind === 'image' || !reference.href || reference.href.startsWith('#')) continue;
      try {
        const url = new URL(reference.href, base);
        if (url.origin !== 'https://qingyu.invalid' || decodeURI(url.pathname).normalize('NFC') !== decodeURI(new URL(expected).pathname).normalize('NFC')) continue;
      } catch { continue; }
      const raw = source.slice(reference.from, reference.to);
      const [, directory, suffix] = /^([^?#]*\/)?[^/?#]+([?#].*)?$/u.exec(raw) ?? [];
      if (directory === undefined && suffix === undefined && !/^[^/?#]+$/u.test(raw)) continue;
      edits.push({ from: reference.from, to: reference.to, text: (directory ?? '') + destination + (suffix ?? '') });
    }
  }
  let result = source;
  for (const { from, to, text } of edits.sort((a, b) => b.from - a.from)) result = result.slice(0, from) + text + result.slice(to);
  return result;
}
export function noteLinkTargets(source: string, cardsOnly = false) {
  const targets = new Set<string>();
  if (!source.includes('[[')) return targets;
  wikiParser.parse(source).iterate({ enter(node) {
    const card = node.name === 'WikiCard';
    if (!card && (cardsOnly || node.name !== 'WikiLink')) return;
    const link = readWikiLink(source.slice(node.from + Number(card), node.to));
    if (link) targets.add(link.target);
  } });
  return targets;
}
