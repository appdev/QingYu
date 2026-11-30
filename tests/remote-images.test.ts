// @vitest-environment jsdom
import { undo } from '@codemirror/commands';
import { EditorView } from '@codemirror/view';
import { describe, expect, it, vi } from 'vitest';
import { findRemoteImages, localizeRemoteImages } from '../src/remote-images';
import { createRichEditor } from '../src/rich-editor';

describe('remote image localization', () => {
  it('finds remote Markdown images while skipping local assets, links, and code', () => {
    const source = [
      '# 笔记',
      '',
      '![徒手深蹲|small](https://images.openai.com/static-rsc-4/abc?purpose=inline "示例")',
      '![角度](<https://cdn.example.com/my photo.png>)',
      '![转义](https://www.google.com/s2/favicons?domain=example.com\\&sz=32)',
      '![本地](.attachments/local.png)',
      '[普通链接](https://example.com/not-image.png)',
      '`![行内代码](https://example.com/inline.png)`',
      '',
      '```markdown',
      '![代码块](https://example.com/code.png)',
      '```',
    ].join('\n');

    const matches = findRemoteImages(source);
    expect(matches.map(match => match.url)).toEqual([
      'https://images.openai.com/static-rsc-4/abc?purpose=inline',
      'https://cdn.example.com/my photo.png',
      'https://www.google.com/s2/favicons?domain=example.com&sz=32',
    ]);
  });

  it('deduplicates repeated URLs, reports progress, and keeps failed URLs intact', async () => {
    const source = [
      '![一](https://cdn.example.com/a.png)',
      '![二](https://cdn.example.com/b.png)',
      '![一重复](https://cdn.example.com/a.png)',
    ].join('\n');
    const downloaded: string[] = [];
    const progress: [number, number][] = [];

    const result = await localizeRemoteImages(
      source,
      async url => {
        downloaded.push(url);
        if (url.endsWith('/b.png')) throw new Error('HTTP 403');
        return { path: '.attachments/a (1).png' };
      },
      { onProgress: (done, total) => progress.push([done, total]) },
    );

    expect(downloaded).toEqual(['https://cdn.example.com/a.png', 'https://cdn.example.com/b.png']);
    expect(progress).toHaveLength(2);
    expect(result.total).toBe(2);
    expect(result.converted).toBe(1);
    expect(result.failed).toBe(1);
    expect(result.firstError).toBe('HTTP 403');
    expect(result.replacements).toHaveLength(2);
    expect(result.replacements.every(item => item.insert === '.attachments/a%20%281%29.png')).toBe(true);
  });

  it('applies all URL replacements in one undoable editor transaction', async () => {
    const source = '![图一|small](https://cdn.example.com/one.png "标题")\n\n![图二](https://cdn.example.com/two.jpg)';
    const root = document.body.appendChild(document.createElement('div'));
    const editor = createRichEditor(root, vi.fn());
    const view = EditorView.findFromDOM(root.querySelector('.cm-editor')!)!;
    try {
      editor.activate(source, 'localize-note');
      const result = await localizeRemoteImages(source, async url => ({
        path: url.endsWith('.png') ? '.attachments/one.png' : '.attachments/two.jpg',
      }));
      expect(editor.replaceRanges(result.replacements)).toBe(2);
      expect(view.state.doc.toString()).toBe('![图一|small](.attachments/one.png "标题")\n\n![图二](.attachments/two.jpg)');
      expect(undo(view)).toBe(true);
      expect(view.state.doc.toString()).toBe(source);
    } finally {
      view.destroy();
      root.remove();
    }
  });
});
