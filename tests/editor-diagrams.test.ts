// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

const rendering = vi.hoisted(() => ({ next: undefined as undefined | Promise<string> }));
vi.mock('../src/vendor/markra/editor/mermaid', async importOriginal => ({
  ...await importOriginal<typeof import('../src/vendor/markra/editor/mermaid')>(),
  renderMermaidToSvg: () => rendering.next!,
}));

import { MERMAID_PLACEHOLDER_AFTER, renderEditorDiagram } from '../src/editor-diagrams';

const deferred = () => {
  let resolve!: (svg: string) => void, reject!: (error: unknown) => void;
  const promise = new Promise<string>((ok, fail) => { resolve = ok; reject = fail; });
  return { promise, resolve, reject };
};
const view = { requestMeasure: vi.fn() } as unknown as Parameters<typeof renderEditorDiagram>[0]['view'];
const render = (source = 'graph TD\n  A --> B') => renderEditorDiagram({ source, language: 'mermaid', theme: 'default', view });
const flush = () => new Promise(resolve => setTimeout(resolve));

beforeEach(() => { vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] }); });
afterEach(() => { vi.useRealTimers(); document.body.replaceChildren(); vi.clearAllMocks(); });

it('returns the diagram directly when Mermaid finishes in time', async () => {
  const job = deferred();
  rendering.next = job.promise;
  const result = render();
  job.resolve('<svg data-test="done"></svg>');
  await expect(result).resolves.toBe('<svg data-test="done"></svg>');
});

it('passes a fast failure through so the block shows its usual error', async () => {
  const job = deferred();
  rendering.next = job.promise;
  const result = render();
  job.reject(new Error('Parse error on line 2'));
  await expect(result).rejects.toThrow('Parse error on line 2');
});

it('shows the source after the limit, then swaps in the diagram when it arrives', async () => {
  const job = deferred();
  rendering.next = job.promise;
  const result = render();
  vi.advanceTimersByTime(MERMAID_PLACEHOLDER_AFTER);
  const placeholder = await result as HTMLElement;
  expect(placeholder.className).toBe('qingyu-diagram-pending');
  expect(placeholder.textContent).toBe('graph TD\n  A --> B');

  const preview = document.body.appendChild(document.createElement('div'));
  preview.append(placeholder);
  job.resolve('<svg data-test="late"></svg>');
  vi.useRealTimers(); await flush();
  expect(preview.querySelector('svg[data-test="late"]')).not.toBeNull();
  expect(preview.querySelector('.qingyu-diagram-pending')).toBeNull();
  expect(view.requestMeasure).toHaveBeenCalled();
});

it('writes the error into the placeholder when a slow render fails', async () => {
  const job = deferred();
  rendering.next = job.promise;
  const result = render();
  vi.advanceTimersByTime(MERMAID_PLACEHOLDER_AFTER);
  const placeholder = await result as HTMLElement;
  document.body.append(placeholder);
  job.reject(new Error('Lexical error'));
  vi.useRealTimers(); await flush();
  expect(placeholder.classList.contains('qingyu-diagram-failed')).toBe(true);
  expect(placeholder.textContent).toContain('无法渲染 Mermaid 图表');
  expect(placeholder.textContent).toContain('Lexical error');
});

it('drops a late diagram whose placeholder was already replaced', async () => {
  const job = deferred();
  rendering.next = job.promise;
  const result = render();
  vi.advanceTimersByTime(MERMAID_PLACEHOLDER_AFTER);
  const placeholder = await result as HTMLElement; // 没挂到页面上：块已经被重新渲染
  job.resolve('<svg></svg>');
  vi.useRealTimers(); await flush();
  expect(placeholder.textContent).toBe('graph TD\n  A --> B');
  expect(view.requestMeasure).not.toHaveBeenCalled();
});

it('counts flowchart edges roughly and ignores other diagram types', async () => {
  const { mermaidEdges } = await import('../src/editor-diagrams');
  expect(mermaidEdges('graph TD\n  A --> B\n  B -- 是 --> C\n  C --- D\n  D -.-> E\n  E ==> F')).toBe(5);
  expect(mermaidEdges('---\ntitle: 流程\n---\n%% 注释 --> 不算\nflowchart LR\n  A-->B')).toBe(1);
  expect(mermaidEdges('sequenceDiagram\n  A->>B: hi')).toBe(0);
});

it('asks before laying out a large flowchart, and remembers the choice', async () => {
  const { MERMAID_AUTO_EDGE_LIMIT } = await import('../src/editor-diagrams');
  let source = 'graph TD\n';
  for (let i = 0; i <= MERMAID_AUTO_EDGE_LIMIT; i++) source += `  N${i} --> N${i + 1}\n`;
  rendering.next = new Promise(() => {});
  const box = await render(source) as HTMLElement;
  expect(box.classList.contains('qingyu-diagram-large')).toBe(true);
  expect(box.querySelector('pre')!.textContent).toBe(source);

  const preview = document.body.appendChild(document.createElement('div'));
  const reveal = vi.fn();
  preview.addEventListener('click', reveal);
  preview.append(box);
  const job = deferred();
  rendering.next = job.promise;
  vi.useRealTimers();
  box.querySelector('button')!.click();
  expect(reveal).not.toHaveBeenCalled(); // 不能顺带切到源码编辑
  expect(box.querySelector('button')!.disabled).toBe(true);
  await new Promise(resolve => setTimeout(resolve, 50));
  job.resolve('<svg data-test="big"></svg>');
  await flush();
  expect(preview.querySelector('svg[data-test="big"]')).not.toBeNull();

  // 同一张图再渲染（比如切了主题）直接画，不再询问。
  const again = deferred();
  rendering.next = again.promise;
  const result = render(source);
  again.resolve('<svg></svg>');
  await expect(result).resolves.toBe('<svg></svg>');
});
