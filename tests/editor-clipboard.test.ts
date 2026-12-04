// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { EditorState } from '@codemirror/state';
import { EditorView } from '@codemirror/view';
import { liveMarkdown } from '@markra/editor/codemirror';

const invokeMock = vi.fn<(...args: unknown[]) => Promise<void>>(() => Promise.resolve());
vi.mock('@tauri-apps/api/core', () => ({ invoke: (...args: unknown[]) => invokeMock(...args) }));

import { markdownToClipboardHtml, richClipboard } from '../src/editor-clipboard';

function createClipboardEvent(type: 'copy' | 'cut') {
  const data = new Map<string, string>();
  const event = new Event(type, { bubbles: true, cancelable: true }) as ClipboardEvent;
  Object.defineProperty(event, 'clipboardData', {
    value: {
      clearData: () => data.clear(),
      setData: (mime: string, value: string) => { data.set(mime, value); },
      getData: (mime: string) => data.get(mime) ?? '',
    },
  });
  return { event, data };
}

function createView(doc: string, selection?: { anchor: number; head?: number }, readOnly = false) {
  const parent = document.createElement('div');
  document.body.append(parent);
  const view = new EditorView({
    parent,
    state: EditorState.create({
      doc,
      selection,
      extensions: [
        EditorState.readOnly.of(readOnly),
        liveMarkdown({}),
        richClipboard,
      ],
    }),
  });
  return {
    view,
    cleanup: () => { view.destroy(); parent.remove(); },
  };
}

describe('markdownToClipboardHtml', () => {
  it('renders a bullet list item with bold text as semantic HTML', () => {
    const html = markdownToClipboardHtml('- **存储设置 UI 改版**，完成页面开发及自测，预计 12 月 7 日。');
    expect(html).toBe('<ul>\n<li><strong>存储设置 UI 改版</strong>，完成页面开发及自测，预计 12 月 7 日。</li>\n</ul>');
  });

  it('renders single-line inline formatting without wrapping in <p>', () => {
    expect(markdownToClipboardHtml('**存储设置 UI 改版**，完成页面开发')).toBe('<strong>存储设置 UI 改版</strong>，完成页面开发');
    expect(markdownToClipboardHtml('==重点== 与 ~~删除~~ 与 `code`')).toBe('<mark>重点</mark> 与 <s>删除</s> 与 <code>code</code>');
  });

  it('returns undefined for plain unformatted text', () => {
    expect(markdownToClipboardHtml('完成页面开发及自测')).toBeUndefined();
    expect(markdownToClipboardHtml('第一行\n第二行')).toBeUndefined();
    expect(markdownToClipboardHtml('   ')).toBeUndefined();
  });

  it('renders headings, blockquotes, task lists, tables, wiki links and preserves math', () => {
    expect(markdownToClipboardHtml('## 本周计划')).toBe('<h2>本周计划</h2>');
    expect(markdownToClipboardHtml('- [x] 已完成')).toContain('type="checkbox"');
    expect(markdownToClipboardHtml('| 列A | 列B |\n| --- | --- |\n| 1 | 2 |')).toContain('<table>');
    expect(markdownToClipboardHtml('参考 **[[项目文档|文档]]**')).toBe('参考 <strong>文档</strong>');
    expect(markdownToClipboardHtml('**公式** $x_i + x_j$')).toBe('<strong>公式</strong> $x_i + x_j$');
  });
});

function wrapped(html: string) {
  return `<html><head><meta charset="utf-8"></head><body><!--StartFragment-->${html}<!--EndFragment--></body></html>`;
}

describe('richClipboard editor extension', () => {
  beforeEach(() => {
    invokeMock.mockClear();
    delete document.documentElement.dataset.platform;
    document.documentElement.removeAttribute('data-mobile');
  });

  it('writes both text/plain and text/html when copying formatted Markdown', () => {
    const doc = '- **存储设置 UI 改版**，完成页面开发及自测，预计 12 月 7 日。';
    const { view, cleanup } = createView(doc, { anchor: 0, head: doc.length });
    try {
      const { event, data } = createClipboardEvent('copy');
      view.contentDOM.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(true);
      expect(data.get('text/plain')).toBe(doc);
      expect(data.get('text/html')).toBe(wrapped('<ul>\n<li><strong>存储设置 UI 改版</strong>，完成页面开发及自测，预计 12 月 7 日。</li>\n</ul>'));
    } finally {
      cleanup();
    }
  });

  it('uses native macOS rich clipboard command when running on macOS desktop', () => {
    document.documentElement.dataset.platform = 'macos';
    const doc = '- **存储设置 UI 改版**，完成页面开发及自测，预计 12 月 7 日。';
    const { view, cleanup } = createView(doc, { anchor: 0, head: doc.length });
    try {
      const { event, data } = createClipboardEvent('copy');
      view.contentDOM.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(true);
      expect(data.size).toBe(0);
      expect(invokeMock).toHaveBeenCalledWith('write_rich_clipboard', {
        text: doc,
        html: '<ul>\n<li><strong>存储设置 UI 改版</strong>，完成页面开发及自测，预计 12 月 7 日。</li>\n</ul>',
      });
    } finally {
      cleanup();
    }
  });

  it('restores list prefix and opening bold marker when dragging visible text of a full list item', () => {
    const doc = '* **NAS 重启重连排查与复核**，完成连接地址恢复、取消重试及生物识别入口的代码检查和定向回归。';
    const from = doc.indexOf('NAS');
    const { view, cleanup } = createView(doc, { anchor: from, head: doc.length });
    try {
      const { event, data } = createClipboardEvent('copy');
      view.contentDOM.dispatchEvent(event);
      expect(data.get('text/plain')).toBe(doc);
      expect(data.get('text/html')).toBe(wrapped('<ul>\n<li><strong>NAS 重启重连排查与复核</strong>，完成连接地址恢复、取消重试及生物识别入口的代码检查和定向回归。</li>\n</ul>'));
    } finally {
      cleanup();
    }
  });

  it('balances split bold marker without adding a bullet when selection stops mid-line', () => {
    const doc = '* **NAS 重启重连排查与复核**，完成连接地址恢复。';
    const from = doc.indexOf('NAS');
    const to = doc.indexOf('完成') + 2;
    const { view, cleanup } = createView(doc, { anchor: from, head: to });
    try {
      const { event, data } = createClipboardEvent('copy');
      view.contentDOM.dispatchEvent(event);
      expect(data.get('text/plain')).toBe('**NAS 重启重连排查与复核**，完成');
      expect(data.get('text/html')).toBe(wrapped('<strong>NAS 重启重连排查与复核</strong>，完成'));
    } finally {
      cleanup();
    }
  });

  it('restores heading prefix when dragging visible text of a full heading line', () => {
    const doc = '## 本周计划';
    const from = doc.indexOf('本');
    const { view, cleanup } = createView(doc, { anchor: from, head: doc.length });
    try {
      const { event, data } = createClipboardEvent('copy');
      view.contentDOM.dispatchEvent(event);
      expect(data.get('text/plain')).toBe('## 本周计划');
      expect(data.get('text/html')).toBe(wrapped('<h2>本周计划</h2>'));
    } finally {
      cleanup();
    }
  });

  it('keeps strict substring inside bold formatted as strong HTML', () => {
    const doc = '**存储设置 UI 改版**';
    const from = doc.indexOf('存储设置');
    const to = from + '存储设置'.length;
    const { view, cleanup } = createView(doc, { anchor: from, head: to });
    try {
      const { event, data } = createClipboardEvent('copy');
      view.contentDOM.dispatchEvent(event);
      expect(data.get('text/plain')).toBe('存储设置');
      expect(data.get('text/html')).toBe(wrapped('<strong>存储设置</strong>'));
    } finally {
      cleanup();
    }
  });

  it('does not render Markdown HTML when copying inside a fenced code block', () => {
    const doc = '```ts\nconst title = "**not bold**";\n```';
    const from = doc.indexOf('const');
    const to = doc.indexOf(';') + 1;
    const { view, cleanup } = createView(doc, { anchor: from, head: to });
    try {
      const { event, data } = createClipboardEvent('copy');
      view.contentDOM.dispatchEvent(event);
      expect(data.get('text/plain')).toBe('const title = "**not bold**";');
      expect(data.has('text/html')).toBe(false);
    } finally {
      cleanup();
    }
  });

  it('writes only text/plain when copying unformatted text', () => {
    const doc = '- **存储设置 UI 改版**，完成页面开发及自测。';
    const from = doc.indexOf('完成页面开发');
    const to = from + '完成页面开发'.length;
    const { view, cleanup } = createView(doc, { anchor: from, head: to });
    try {
      const { event, data } = createClipboardEvent('copy');
      view.contentDOM.dispatchEvent(event);
      expect(data.get('text/plain')).toBe('完成页面开发');
      expect(data.has('text/html')).toBe(false);
    } finally {
      cleanup();
    }
  });

  it('supports linewise copy when selection is empty', () => {
    const doc = '- **第一项**\n- 第二项';
    const { view, cleanup } = createView(doc, { anchor: 3 });
    try {
      const { event, data } = createClipboardEvent('copy');
      view.contentDOM.dispatchEvent(event);
      expect(data.get('text/plain')).toBe('- **第一项**');
      expect(data.get('text/html')).toBe(wrapped('<ul>\n<li><strong>第一项</strong></li>\n</ul>'));
    } finally {
      cleanup();
    }
  });

  it('cuts selected Markdown while writing both text/plain and text/html', () => {
    const doc = '前文 **重点** 后文';
    const from = doc.indexOf('**重点**');
    const to = from + '**重点**'.length;
    const { view, cleanup } = createView(doc, { anchor: from, head: to });
    try {
      const { event, data } = createClipboardEvent('cut');
      view.contentDOM.dispatchEvent(event);
      expect(data.get('text/plain')).toBe('**重点**');
      expect(data.get('text/html')).toBe(wrapped('<strong>重点</strong>'));
      expect(view.state.doc.toString()).toBe('前文  后文');
    } finally {
      cleanup();
    }
  });

  it('does not delete text on cut when editor is read-only', () => {
    const doc = '**只读内容**';
    const { view, cleanup } = createView(doc, { anchor: 0, head: doc.length }, true);
    try {
      const { event, data } = createClipboardEvent('cut');
      view.contentDOM.dispatchEvent(event);
      expect(data.get('text/plain')).toBe(doc);
      expect(data.get('text/html')).toBe(wrapped('<strong>只读内容</strong>'));
      expect(view.state.doc.toString()).toBe(doc);
    } finally {
      cleanup();
    }
  });
});
