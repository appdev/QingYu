import { boundedText, markdownBody } from './document-text';

// 画廊卡片的「迷你页」：从正文开头抽出若干块，只认行首语法和常见行内标记。
// Rust 端 `src-tauri/src/file_library/card_preview.rs` 是同一套规则，
// 两边共用 tests/fixtures/card-preview.json 做对照，改一边要同步另一边。

export type PreviewKind = 'heading' | 'paragraph' | 'bullet' | 'ordered' | 'task' | 'quote' | 'code' | 'rule';
export type PreviewSpan = { text: string; strong?: true; em?: true; strike?: true; code?: true; link?: true };
export type PreviewBlock = { kind: PreviewKind; depth?: number; level?: number; checked?: boolean; spans?: PreviewSpan[] };
export type NotePreview = { blocks: PreviewBlock[]; images?: string[] };

const MAX_BLOCKS = 14;
const MAX_BLOCK_CHARS = 120;
const MAX_CODE_LINES = 4;
const MAX_IMAGES = 3;
const IMAGE_BLOCKS = 3;

const fenceRe = /^\s*(`{3,}|~{3,})/u;
const mathRe = /^\s*\$\$\s*$/u;
const skipRe = /^[ \t]*(?:=+|\|?(?:[ \t]*:?-+:?[ \t]*\|)+(?:[ \t]*:?-+:?[ \t]*)?)[ \t]*$/u;
const ruleRe = /^\s*(?:(?:-[ \t]*){3,}|(?:\*[ \t]*){3,}|(?:_[ \t]*){3,})$/u;
const headingRe = /^[ \t]{0,3}(#{1,6})[ \t]+(.*)$/u;
const taskRe = /^([ \t]*)[-*+][ \t]+\[([ xX])\](?:[ \t]+(.*))?$/u;
const bulletRe = /^([ \t]*)[-*+][ \t]+(.*)$/u;
const orderedRe = /^([ \t]*)([0-9]{1,9})[.)][ \t]+(.*)$/u;
const quoteRe = /^[ \t]*(?:>[ \t]?)+(.*)$/u;
const tableRe = /^[ \t]*\|(.*)\|[ \t]*$/u;
const inlineRe = /(!?)\[\[([^[\]\r\n]+)\]\]|(!?)\[((?:\\.|[^\]\\])*)\]\(\s*(<[^>]+>|[^\s)]*)[^)]*\)|<img\b[^>]*?\bsrc\s*=\s*["']([^"']+)["'][^>]*>|<[^>]+>/gu;
const imageExtRe = /\.(?:png|jpe?g|gif|webp|heic|heif|avif|bmp|tiff?)(?:[?#]|$)/i;
const escapeRe = /\\([!-/:-@[-`{-~])/gu;
const punctuationRe = /^[!-/:-@[-`{-~]$/u;
const wordRe = /^[\p{Alphabetic}\p{N}]$/u;
const spaceRe = /^\p{White_Space}$/u;

type Style = { strong: boolean; em: boolean; strike: boolean; code: boolean; link: boolean };

function isLocalImage(target: string) {
  const value = target.trim();
  if (!value || value.startsWith('#') || value.startsWith('//')) return false;
  if (/^(?:https?:|data:|mailto:|blob:|javascript:)/i.test(value)) return false;
  return imageExtRe.test(value);
}

function depthOf(indent: string) {
  let width = 0;
  for (const char of indent) width += char === '\t' ? 4 : 1;
  return Math.min(Math.floor(width / 2), 3);
}

class SpanBuilder {
  spans: { text: string; style: Style }[] = [];
  chars = 0;
  get full() { return this.chars >= MAX_BLOCK_CHARS; }
  push(char: string, style: Style) {
    if (this.full) return;
    this.chars++;
    const last = this.spans.at(-1);
    if (last && last.style.strong === style.strong && last.style.em === style.em && last.style.strike === style.strike
      && last.style.code === style.code && last.style.link === style.link) {
      last.text += char;
      return;
    }
    this.spans.push({ text: char, style: { ...style } });
  }
  pushText(text: string, style: Style) {
    for (const char of text) this.push(char, style);
  }
  /** 合并空白、去掉首尾空白；行内代码里的空白原样保留。 */
  finish(): PreviewSpan[] {
    const spans: PreviewSpan[] = [];
    let lastSpace = true;
    for (const { text: raw, style } of this.spans) {
      let text = '';
      for (const char of raw) {
        const space = spaceRe.test(char) && !style.code;
        if (space) { if (!lastSpace) text += ' '; } else text += char;
        lastSpace = space;
      }
      if (!text) continue;
      const span: PreviewSpan = { text };
      if (style.strong) span.strong = true;
      if (style.em) span.em = true;
      if (style.strike) span.strike = true;
      if (style.code) span.code = true;
      if (style.link) span.link = true;
      spans.push(span);
    }
    const last = spans.at(-1);
    if (last) {
      last.text = last.text.replace(/ +$/u, '');
      if (!last.text) spans.pop();
    }
    return spans;
  }
}

/** 强调、删除线、行内代码和转义；`*` `_` `~` 只在能配对的位置生效。 */
function emphasis(text: string, style: Style, out: SpanBuilder) {
  const chars = Array.from(text);
  let index = 0;
  while (index < chars.length && !out.full) {
    const char = chars[index];
    const prev = index > 0 ? chars[index - 1] : undefined;
    if (char === '\\' && index + 1 < chars.length && punctuationRe.test(chars[index + 1])) {
      out.push(chars[index + 1], style);
      index += 2;
      continue;
    }
    if (char === '`') {
      const runOf = (at: number) => { let count = 0; while (chars[at + count] === '`') count++; return count; };
      const run = runOf(index);
      let close = -1;
      for (let at = index + run; at < chars.length; at++) {
        if (runOf(at) === run && (at === 0 || chars[at - 1] !== '`')) { close = at; break; }
      }
      if (close >= 0) {
        out.pushText(chars.slice(index + run, close).join('').trim(), { ...style, code: true });
        index = close + run;
      } else {
        for (let count = 0; count < run; count++) out.push('`', style);
        index += run;
      }
      continue;
    }
    if (char === '*' || char === '_' || char === '~') {
      let run = 0;
      while (chars[index + run] === char) run++;
      const after = chars[index + run];
      const opens = after !== undefined && !spaceRe.test(after);
      const closes = prev !== undefined && !spaceRe.test(prev);
      // 词中间的下划线（snake_case）不算强调。
      const intraword = char === '_' && prev !== undefined && wordRe.test(prev) && after !== undefined && wordRe.test(after);
      let used = 0;
      if (!intraword) {
        if (char === '~' && run >= 2 && ((style.strike && closes) || (!style.strike && opens))) {
          style.strike = !style.strike; used = 2;
        } else if (char !== '~' && run >= 2 && ((style.strong && closes) || (!style.strong && opens))) {
          style.strong = !style.strong; used = 2;
        } else if (char !== '~' && run === 1 && ((style.em && closes) || (!style.em && opens))) {
          style.em = !style.em; used = 1;
        }
      }
      if (used) index += used;
      else {
        for (let count = 0; count < run; count++) out.push(char, style);
        index += run;
      }
      continue;
    }
    out.push(char, style);
    index++;
  }
}

function inlineSpans(text: string, images: string[]): PreviewSpan[] {
  const out = new SpanBuilder();
  const style: Style = { strong: false, em: false, strike: false, code: false, link: false };
  let cursor = 0;
  for (const match of text.matchAll(inlineRe)) {
    emphasis(text.slice(cursor, match.index), style, out);
    cursor = match.index + match[0].length;
    const [, wikiBang, inside, linkBang, label, target, imgSrc] = match;
    if (inside !== undefined) {
      // [[目标|别名]]；![[...]] 是嵌入，不当文字显示，是本地图片就收作封面候选。
      if (wikiBang) {
        const embed = inside.split('|')[0].trim();
        if (isLocalImage(embed) && images.length < MAX_IMAGES) images.push(embed);
        continue;
      }
      const bar = inside.indexOf('|');
      const page = bar < 0 ? inside : inside.slice(0, bar);
      const alias = bar < 0 ? '' : inside.slice(bar + 1).trim();
      const last = page.split('/').at(-1)!.trim();
      out.pushText(alias || last || page, { ...style, link: true });
    } else if (label !== undefined) {
      if (linkBang) {
        const path = (target ?? '').replace(/^<+/u, '').replace(/>+$/u, '');
        if (isLocalImage(path) && images.length < MAX_IMAGES) images.push(path);
        continue;
      }
      out.pushText(label.replace(escapeRe, '$1'), { ...style, link: true });
    } else if (imgSrc !== undefined) {
      if (isLocalImage(imgSrc) && images.length < MAX_IMAGES) images.push(imgSrc);
    }
  }
  emphasis(text.slice(cursor), style, out);
  return out.finish();
}

function textBlock(kind: PreviewKind, depth: number, text: string, images: string[]): PreviewBlock | undefined {
  const spans = inlineSpans(text, images);
  if (!spans.length) return;
  const block: PreviewBlock = { kind };
  if (depth) block.depth = depth;
  block.spans = spans;
  return block;
}

function codeBlock(lines: string[]): PreviewBlock | undefined {
  const text = Array.from(lines.join('\n')).slice(0, MAX_BLOCK_CHARS).join('');
  if (!text.trim()) return;
  return { kind: 'code', spans: [{ text }] };
}

/** 从笔记正文抽出卡片迷你页需要的块和封面候选图。 */
export function notePreview(source: string): NotePreview {
  const body = boundedText(markdownBody(source).body);
  const blocks: PreviewBlock[] = [];
  const images: string[] = [];
  let fence: { marker: string; lines: string[] } | undefined;
  let math = false;
  // 和 Rust 的 str::lines 一样：以 \n 或 \r\n 分行，末尾换行后不再多出一个空行。
  const lines = body.split('\n').map(line => line.endsWith('\r') ? line.slice(0, -1) : line);
  if (body.endsWith('\n')) lines.pop();

  for (const line of lines) {
    if (blocks.length >= MAX_BLOCKS) break;
    const slot = blocks.length < IMAGE_BLOCKS ? images : [];
    if (fence) {
      if (fenceRe.exec(line)?.[1].startsWith(fence.marker)) {
        const block = codeBlock(fence.lines);
        if (block) blocks.push(block);
        fence = undefined;
      } else if (fence.lines.length < MAX_CODE_LINES) fence.lines.push(line);
      continue;
    }
    if (math) { math = !mathRe.test(line); continue; }
    const open = fenceRe.exec(line)?.[1];
    if (open) { fence = { marker: open[0].repeat(open.length), lines: [] }; continue; }
    if (mathRe.test(line)) { math = true; continue; }
    if (!line.trim() || skipRe.test(line)) continue;
    if (ruleRe.test(line)) { blocks.push({ kind: 'rule' }); continue; }

    let block: PreviewBlock | undefined;
    let match: RegExpExecArray | null;
    if ((match = headingRe.exec(line))) {
      const text = match[2].replace(/\s+$/u, '').replace(/#+$/u, '');
      block = textBlock('heading', 0, text, slot);
      if (block) block = { kind: 'heading', level: match[1].length, spans: block.spans };
    } else if ((match = taskRe.exec(line))) {
      const depth = depthOf(match[1]);
      block = { kind: 'task' };
      if (depth) block.depth = depth;
      block.checked = match[2] !== ' ';
      const spans = inlineSpans(match[3] ?? '', slot);
      if (spans.length) block.spans = spans;
    } else if ((match = bulletRe.exec(line))) {
      block = textBlock('bullet', depthOf(match[1]), match[2], slot);
    } else if ((match = orderedRe.exec(line))) {
      block = textBlock('ordered', depthOf(match[1]), match[3], slot);
      if (block) block = { kind: 'ordered', ...(block.depth ? { depth: block.depth } : {}), level: Number(match[2]), spans: block.spans };
    } else if ((match = quoteRe.exec(line))) {
      block = textBlock('quote', 0, match[1], slot);
    } else if ((match = tableRe.exec(line))) {
      const cells = match[1].split('|').map(cell => cell.trim()).filter(Boolean);
      block = textBlock('paragraph', 0, cells.join(' · '), slot);
    } else {
      block = textBlock('paragraph', 0, line, slot);
    }
    if (block) blocks.push(block);
  }
  if (fence && blocks.length < MAX_BLOCKS) {
    const block = codeBlock(fence.lines);
    if (block) blocks.push(block);
  }
  return images.length ? { blocks, images } : { blocks };
}

// 已加载正文的笔记按笔记对象缓存，正文没变就复用上次的结果。
const cache = new WeakMap<object, { source: string; preview: NotePreview }>();
export function cachedNotePreview(note: { source: string }) {
  const hit = cache.get(note);
  if (hit?.source === note.source) return hit.preview;
  const preview = notePreview(note.source);
  cache.set(note, { source: note.source, preview });
  return preview;
}
