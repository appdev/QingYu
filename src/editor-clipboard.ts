import { syntaxTree } from '@codemirror/language';
import type { EditorState } from '@codemirror/state';
import { EditorView } from '@codemirror/view';
import type { SyntaxNode } from '@lezer/common';
import { invoke } from '@tauri-apps/api/core';
import MarkdownIt from 'markdown-it';
import footnote from 'markdown-it-footnote';
import taskLists from 'markdown-it-task-lists';
import { markdownImageSizeSuffix } from './vendor/markra/editor/codemirror/syntax';

const INLINE_MARK_NODES = new Map<string, string>([
  ['StrongEmphasis', 'EmphasisMark'],
  ['Emphasis', 'EmphasisMark'],
  ['Strikethrough', 'StrikethroughMark'],
  ['Highlight', 'HighlightMark'],
]);

const CODE_NODES = new Set(['FencedCode', 'CodeBlock', 'InlineCode']);

const md = new MarkdownIt({ html: true, breaks: true, linkify: false, typographer: false })
  .use(footnote)
  .use(taskLists);

md.inline.ruler.before('escape', 'math_source', (state, silent) => {
  const start = state.pos;
  const source = state.src;
  const left = source.startsWith('\\(', start) ? '\\(' : source[start] === '$' ? '$' : '';
  if (!left || (left === '$' && /[\s$\d]/.test(source[start + 1] ?? ''))) return false;
  const right = left === '$' ? '$' : '\\)';
  let end = source.indexOf(right, start + left.length);
  while (end > 0 && source[end - 1] === '\\') end = source.indexOf(right, end + right.length);
  if (end < 0 || (left === '$' && (/\s/.test(source[end - 1]) || /\d/.test(source[end + 1] ?? '')))) return false;
  if (!silent) {
    const token = state.push('text', '', 0);
    token.content = source.slice(start, end + right.length);
  }
  state.pos = end + right.length;
  return true;
});

md.inline.ruler.before('emphasis', 'mark', (state, silent) => {
  const start = state.pos;
  const source = state.src;
  if (source.charCodeAt(start) !== 0x3d || source.charCodeAt(start + 1) !== 0x3d) return false;
  if (start > 0 && source.charCodeAt(start - 1) === 0x5c) return false;
  const close = source.indexOf('==', start + 2);
  if (close < 0 || close === start + 2) return false;
  const inner = source.slice(start + 2, close);
  if (/^\s|\s$/.test(inner) || inner.includes('\n')) return false;
  if (!silent) {
    const open = state.push('mark_open', 'mark', 1);
    open.markup = '==';
    const children: typeof state.tokens = [];
    state.md.inline.parse(inner, state.md, state.env, children);
    state.tokens.push(...children);
    const end = state.push('mark_close', 'mark', -1);
    end.markup = '==';
  }
  state.pos = close + 2;
  return true;
});

md.inline.ruler.before('link', 'wiki_link', (state, silent) => {
  const start = state.pos;
  const source = state.src;
  if (source.charCodeAt(start) !== 0x5b || source.charCodeAt(start + 1) !== 0x5b) return false;
  const close = source.indexOf(']]', start + 2);
  if (close < 0 || close === start + 2) return false;
  const raw = source.slice(start + 2, close);
  if (raw.includes('\n') || raw.includes('[')) return false;
  const pipe = raw.indexOf('|');
  const label = (pipe >= 0 ? raw.slice(pipe + 1) : raw).trim();
  if (!label) return false;
  if (!silent) {
    const token = state.push('text', '', 0);
    token.content = label;
  }
  state.pos = close + 2;
  return true;
});

const renderImage = md.renderer.rules.image!;
md.renderer.rules.image = (tokens, index, options, env, renderer) => {
  const token = tokens[index];
  const alt = renderer.renderInlineAsText(token.children ?? [], options, env);
  if (markdownImageSizeSuffix.test(alt)) token.attrSet('alt', alt.replace(markdownImageSizeSuffix, ''));
  return renderImage(tokens, index, options, env, renderer);
};

function hasFormatting(tokens: ReturnType<MarkdownIt['parse']>): boolean {
  for (const token of tokens) {
    if (token.type === 'paragraph_open' || token.type === 'paragraph_close') continue;
    if (token.type === 'inline') {
      for (const child of token.children ?? []) {
        if (child.type !== 'text' && child.type !== 'softbreak') return true;
      }
      continue;
    }
    return true;
  }
  return false;
}

/**
 * 将 Markdown 片段渲染为适合写入剪贴板 `text/html` 的语义 HTML。
 * 若片段不包含任何富文本格式（仅普通文本或纯换行），返回 `undefined`，
 * 让粘贴目标继承自身的文字样式。
 */
export function markdownToClipboardHtml(markdown: string): string | undefined {
  if (!markdown.trim()) return undefined;
  const env = {};
  const tokens = md.parse(markdown, env);
  if (!hasFormatting(tokens)) return undefined;
  if (tokens.length === 3 && tokens[0].type === 'paragraph_open' && tokens[1].type === 'inline' && tokens[2].type === 'paragraph_close') {
    const html = md.renderer.renderInline(tokens[1].children ?? [], md.options, env).trim();
    return html || undefined;
  }
  const html = md.renderer.render(tokens, md.options, env).trim();
  return html || undefined;
}

function wrapClipboardHtml(html: string): string {
  return `<html><head><meta charset="utf-8"></head><body><!--StartFragment-->${html}<!--EndFragment--></body></html>`;
}

function insideCode(state: EditorState, from: number, to: number): boolean {
  const tree = syntaxTree(state);
  let node: SyntaxNode | null = tree.resolveInner(from, 1);
  while (node) {
    if (CODE_NODES.has(node.name) && node.from < from && to < node.to) return true;
    node = node.parent;
  }
  return false;
}

function markBoundaries(node: SyntaxNode, markName: string): { openEnd: number; closeStart: number } | null {
  let first: SyntaxNode | null = null;
  let last: SyntaxNode | null = null;
  for (let child = node.firstChild; child; child = child.nextSibling) {
    if (child.name !== markName) continue;
    first ??= child;
    last = child;
  }
  if (!first || !last || first === last) return null;
  return { openEnd: first.to, closeStart: last.from };
}

function blockPrefixForSelection(state: EditorState, from: number, to: number, inlinePrefixLength: number): string {
  const line = state.doc.lineAt(from);
  if (to < line.to) return '';
  const contentFrom = from - inlinePrefixLength;
  if (contentFrom <= line.from) return '';
  const before = state.sliceDoc(line.from, contentFrom);
  // 实时预览下列表项的 `- ` / `* ` / `1. ` / `- [ ] ` 与标题的 `## ` 被折叠为视觉标记，
  // 用户从可见文字开头拖选到行尾时，补回对应的块级前缀以保留列表或标题结构。
  if (/^[ \t]*(?:[-*+]|\d+[.)])[ \t]+(?:\[[ xX]\][ \t]+)?$/.test(before)) return before;
  if (/^#{1,6}[ \t]+$/.test(before)) return before;
  return '';
}

function balanceSelection(state: EditorState, from: number, to: number, slice: string): { plain: string; markdown: string } {
  const tree = syntaxTree(state);
  const prefixes: string[] = [];
  let splitStart = false;
  for (let node: SyntaxNode | null = tree.resolveInner(from, 1); node; node = node.parent) {
    const markName = INLINE_MARK_NODES.get(node.name);
    if (!markName || !(node.from < from && from < node.to)) continue;
    const bounds = markBoundaries(node, markName);
    if (bounds && from >= bounds.openEnd) {
      prefixes.push(state.sliceDoc(node.from, bounds.openEnd));
      if (to >= node.to) splitStart = true;
    }
  }
  const suffixes: string[] = [];
  let splitEnd = false;
  for (let node: SyntaxNode | null = tree.resolveInner(to, -1); node; node = node.parent) {
    const markName = INLINE_MARK_NODES.get(node.name);
    if (!markName || !(node.from < to && to < node.to)) continue;
    const bounds = markBoundaries(node, markName);
    if (bounds && to <= bounds.closeStart) {
      suffixes.push(state.sliceDoc(bounds.closeStart, node.to));
      if (from <= node.from) splitEnd = true;
    }
  }
  const inlinePrefix = prefixes.reverse().join('');
  const inlineSuffix = suffixes.join('');
  const blockPrefix = blockPrefixForSelection(state, from, to, inlinePrefix.length);
  const markdown = `${blockPrefix}${inlinePrefix}${slice}${inlineSuffix}`;
  // 若选区把行内标记劈成了一半（如拖选跨过隐藏的开头 `**`），或覆盖了整条列表/标题的可见内容，
  // 同步补齐 `text/plain`，避免粘贴到纯文本/Markdown 编辑器时出现残缺标记。
  const plain = blockPrefix || splitStart || splitEnd ? markdown : slice;
  return { plain, markdown };
}

function copiedContent(state: EditorState) {
  const plainParts: string[] = [];
  const htmlParts: string[] = [];
  const ranges: { from: number; to: number }[] = [];
  let linewise = false;
  let allInsideCode = true;

  for (const range of state.selection.ranges) {
    if (range.empty) continue;
    const slice = state.sliceDoc(range.from, range.to);
    const inCode = insideCode(state, range.from, range.to);
    if (!inCode) allInsideCode = false;
    if (inCode) {
      plainParts.push(slice);
      htmlParts.push(slice);
    } else {
      const balanced = balanceSelection(state, range.from, range.to, slice);
      plainParts.push(balanced.plain);
      htmlParts.push(balanced.markdown);
    }
    ranges.push({ from: range.from, to: range.to });
  }

  if (!plainParts.length) {
    let upto = -1;
    for (const { from } of state.selection.ranges) {
      const line = state.doc.lineAt(from);
      if (line.number > upto) {
        plainParts.push(line.text);
        const inCode = insideCode(state, line.from, line.to);
        if (!inCode) allInsideCode = false;
        htmlParts.push(line.text);
        ranges.push({ from: line.from, to: Math.min(state.doc.length, line.to + 1) });
      }
      upto = line.number;
    }
    linewise = true;
  }

  let text = plainParts.join(state.lineBreak);
  for (const filter of state.facet(EditorView.clipboardOutputFilter)) text = filter(text, state);
  const html = allInsideCode ? undefined : markdownToClipboardHtml(htmlParts.join(state.lineBreak));
  return { text, html, ranges, linewise };
}

function selectionInEditor(view: EditorView, event: ClipboardEvent): boolean {
  const selection = view.contentDOM.ownerDocument.getSelection();
  if (!selection || selection.rangeCount === 0 || !selection.anchorNode) {
    return event.target instanceof Node && view.contentDOM.contains(event.target);
  }
  try {
    return view.contentDOM.contains(selection.anchorNode);
  } catch {
    return false;
  }
}

function isMacDesktop(doc: Document): boolean {
  const root = doc.documentElement;
  return root.dataset.platform === 'macos' && !root.hasAttribute('data-mobile');
}

function handleCopyOrCut(event: ClipboardEvent, view: EditorView): boolean {
  if (!event.clipboardData || !selectionInEditor(view, event)) return false;
  const { text, html, ranges, linewise } = copiedContent(view.state);
  if (!text && !linewise) return false;
  if (event.type === 'cut' && !view.state.readOnly) {
    view.dispatch({ changes: ranges, scrollIntoView: true, userEvent: 'delete.cut' });
  }
  if (html && isMacDesktop(view.contentDOM.ownerDocument)) {
    // macOS WKWebView 的 clipboardData.setData('text/html', ...) 不会生成 public.rtf，
    // Paste 等剪贴板工具与部分原生 App 会退回到纯文本；这里改为原生一次性写入 RTF + HTML + 纯文本。
    void invoke<void>('write_rich_clipboard', { text, html }).catch(() => undefined);
    return true;
  }
  event.clipboardData.clearData?.();
  event.clipboardData.setData('text/plain', text);
  if (html) event.clipboardData.setData('text/html', wrapClipboardHtml(html));
  return true;
}

/**
 * 复制或剪切 Markdown 时同时写入 `text/plain`（原始 Markdown）与 `text/html`（渲染后的富文本），
 * 粘贴到富文本应用时保留粗体、列表、标题、表格等格式，粘贴回编辑器或其他 Markdown 编辑器时保留源码。
 */
export const richClipboard = EditorView.domEventHandlers({
  copy: handleCopyOrCut,
  cut: handleCopyOrCut,
});
