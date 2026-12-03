import { expect, it } from 'vitest';
import { MARKRA_MATH_MAX_LENGTH, renderMarkraMathToString } from '../src/vendor/markra/editor/math-render';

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
