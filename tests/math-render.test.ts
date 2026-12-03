import { expect, it, vi } from 'vitest';
import { isMarkraMathReady, loadMarkraMath, MARKRA_MATH_MAX_LENGTH, onMarkraMathReady, renderMarkraMathToString } from '../src/vendor/markra/editor/math-render';

it('shows escaped source until KaTeX loads, then tells listeners once', async () => {
  expect(isMarkraMathReady()).toBe(false);
  const ready = vi.fn();
  onMarkraMathReady(ready);
  expect(renderMarkraMathToString('a<b', 'inline')).toBe('<span class="markra-math-pending">a&#60;b</span>');
  await loadMarkraMath();
  expect(isMarkraMathReady()).toBe(true);
  expect(ready).toHaveBeenCalledTimes(1);
  const late = vi.fn();
  onMarkraMathReady(late);
  expect(late).not.toHaveBeenCalled();
});

it('renders ordinary formulas with KaTeX', () => {
  expect(renderMarkraMathToString('\\frac{a}{b}', 'inline')).toContain('class="katex"');
});

it('shows an overlong formula as escaped source instead of handing it to KaTeX', () => {
  const tex = `<b>${'x+'.repeat(MARKRA_MATH_MAX_LENGTH)}`;
  const html = renderMarkraMathToString(tex, 'display');
  expect(html).toMatch(/^<span class="katex-error" title="公式超过 8000 个字符，未渲染"/);
  expect(html).not.toContain('<b>');
  expect(html).toContain('&#60;b&#62;');
});

it('stops runaway macro expansion instead of hanging', () => {
  const html = renderMarkraMathToString('\\def\\a{\\a\\a}\\a', 'inline');
  expect(html).toContain('katex-error');
  expect(html).toContain('Too many expansions');
});
