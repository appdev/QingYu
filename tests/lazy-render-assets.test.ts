// @vitest-environment jsdom
import './fixtures/chinese-ui';
import { expect, it, vi } from 'vitest';
import { createRichEditor } from '../src/rich-editor';
import { isMarkraCodeHighlightReady } from '../src/vendor/markra/editor/code-support';
import { isMarkraMathReady } from '../src/vendor/markra/editor/math-render';

it('redraws formulas and code blocks once KaTeX and lowlight finish loading', async () => {
  expect(isMarkraMathReady()).toBe(false);
  expect(isMarkraCodeHighlightReady()).toBe(false);
  const source = '# 公式\n\n$$\n\\frac{a}{b}\n$$\n\n```js\nconst a = 1;\n```\n\n| 列 |\n| --- |\n| $x^2$ |\n\n后文';
  const root = document.body.appendChild(document.createElement('div'));
  const editor = createRichEditor(root, () => {});
  try {
    editor.activate(source, 'lazy-assets');
    expect(root.querySelector('.markra-math-pending')).not.toBeNull();
    expect(root.querySelector('.cm-markra-code-token')).toBeNull();
    await vi.waitFor(() => {
      expect(root.querySelector('.markra-math-render-display .katex')).not.toBeNull();
      expect(root.querySelector('.cm-markra-table .katex')).not.toBeNull();
      expect(root.querySelector('.cm-markra-code-token')).not.toBeNull();
    });
    expect(root.querySelector('.markra-math-pending')).toBeNull();
  } finally {
    root.remove();
  }
});
