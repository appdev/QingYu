import DOMPurify from 'dompurify';
import { formatMermaidError, renderMermaidToSvg } from './vendor/markra/editor/mermaid';
import { removeEmptyMermaidLabels, type CodeBlockMermaidContext } from './vendor/markra/editor/codemirror/code-block';

type MapNode = { content?: string; children?: MapNode[] };
type DiagramAssets = typeof window & {
  plantumlEncoder: { encode(source: string): string };
  markmap: {
    Transformer: new () => { transform(source: string): { root: MapNode } };
    Markmap: { create(svg: SVGElement, options: object, root: MapNode): { fit(): Promise<void> } };
  };
};
const loads = new Map<string, Promise<void>>();
function load(file: string) {
  const existing = loads.get(file);
  if (existing) return existing;
  const ready = new Promise<void>((resolve, reject) => {
    const script = document.createElement('script');
    script.src = `/preview/js/${file}`;
    script.onload = () => resolve();
    script.onerror = () => { script.remove(); loads.delete(file); reject(new Error('无法加载图表资源')); };
    document.head.append(script);
  });
  loads.set(file, ready);
  return ready;
}

export async function renderEditorDiagram({ source, language, theme, view }: CodeBlockMermaidContext) {
  const assets = window as DiagramAssets;
  const kind = language.toLowerCase();
  if (kind === 'plantuml') {
    await load('plantuml-encoder.min.js');
    const result = document.createElement('div'), image = document.createElement('img');
    image.alt = 'PlantUML 图表';
    image.onload = () => view.requestMeasure();
    image.onerror = () => { result.textContent = source; view.requestMeasure(); };
    image.src = `https://www.plantuml.com/plantuml/svg/~1${assets.plantumlEncoder.encode(source)}`;
    result.append(image);
    return result;
  }
  if (kind === 'markmap') {
    await load('d3.min.js');
    await load('markmap-view.min.js');
    const { Transformer, Markmap } = assets.markmap;
    const { root } = new Transformer().transform(source);
    const nodes = [root];
    while (nodes.length) {
      const node = nodes.pop()!;
      if (node.content) node.content = DOMPurify.sanitize(node.content);
      nodes.push(...node.children ?? []);
    }
    const result = document.createElement('div'), svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.style.width = '100%'; svg.style.height = '320px';
    result.append(svg);
    requestAnimationFrame(() => {
      if (!result.isConnected) return;
      const fallback = () => { result.textContent = source; view.requestMeasure(); };
      try {
        const map = Markmap.create(svg, { duration: 0, color: () => getComputedStyle(view.dom).getPropertyValue('--brand').trim() }, root);
        void map.fit().catch(fallback);
      } catch { fallback(); }
    });
    return result;
  }
  if (mermaidEdges(source) > MERMAID_AUTO_EDGE_LIMIT && !approvedLarge.has(source)) return askBeforeLargeDiagram(source, theme, view);
  return renderMermaidWithin(source, theme, view);
}

/** Mermaid 超过这么久还没画完（首次还要加载 Mermaid 本身），先放上源码占位，画完再原地换成图。 */
export const MERMAID_PLACEHOLDER_AFTER = 800;
/**
 * 流程图连线超过这个数就先不自动画。Mermaid 的排版是同步执行的，跑起来既停不下也让不出主线程：
 * 实测 100 条连线约 0.9 秒、200 条约 2.7 秒，这段时间整个界面卡住，超时也排不上。
 */
export const MERMAID_AUTO_EDGE_LIMIT = 120;
// 点过「仍然渲染」的图，切主题等重新渲染时不再询问。
const approvedLarge = new Set<string>();

/** 粗略数一下流程图的连线，只用来判断要不要自动渲染，多数几条没关系。其他图表类型返回 0。 */
export function mermaidEdges(source: string) {
  const body = source.replace(/^\s*---\n[\s\S]*?\n---\s*\n/, '').replace(/^\s*%%.*$/gm, '').trimStart();
  if (!/^(graph|flowchart)\b/i.test(body)) return 0;
  return body.match(/--+>|==+>|-\.+->|---+|===+|~~~/g)?.length ?? 0;
}

function sourcePlaceholder(source: string) {
  const placeholder = document.createElement('pre');
  placeholder.className = 'qingyu-diagram-pending';
  placeholder.textContent = source;
  return placeholder;
}

// 画完后把占位原地换成图；出错就在占位里写明原因。占位已经不在页面上（改了源码或切了主题会重新渲染），结果直接丢掉。
function fillPlaceholder(placeholder: HTMLElement, rendering: Promise<string>, view: CodeBlockMermaidContext['view']) {
  rendering.then(svg => {
    const preview = placeholder.parentElement;
    if (!placeholder.isConnected || !preview) return;
    const holder = document.createElement('div');
    holder.innerHTML = svg;
    placeholder.replaceWith(...holder.childNodes);
    removeEmptyMermaidLabels(preview);
    view.requestMeasure();
  }, (error: unknown) => {
    if (!placeholder.isConnected) return;
    placeholder.className = 'qingyu-diagram-pending qingyu-diagram-failed';
    placeholder.textContent = formatMermaidError(error, '无法渲染 Mermaid 图表');
    view.requestMeasure();
  });
}

// 到点没结果就先交出源码占位，后面的结果交给 fillPlaceholder。
function renderMermaidWithin(source: string, theme: string, view: CodeBlockMermaidContext['view']) {
  const rendering = renderMermaidToSvg(source, { idPrefix: 'qingyu-mermaid', theme });
  return new Promise<string | HTMLElement>((resolve, reject) => {
    let late = false;
    const timer = window.setTimeout(() => {
      late = true;
      const placeholder = sourcePlaceholder(source);
      fillPlaceholder(placeholder, rendering, view);
      resolve(placeholder);
    }, MERMAID_PLACEHOLDER_AFTER);
    rendering.then(svg => { if (!late) { window.clearTimeout(timer); resolve(svg); } },
      (error: unknown) => { if (!late) { window.clearTimeout(timer); reject(error); } });
  });
}

// 大图先显示源码，由用户决定要不要等它排版。
function askBeforeLargeDiagram(source: string, theme: string, view: CodeBlockMermaidContext['view']) {
  const box = document.createElement('div');
  box.className = 'qingyu-diagram-pending qingyu-diagram-large';
  const note = document.createElement('p');
  note.textContent = `图表较大（约 ${mermaidEdges(source)} 条连线），渲染时界面可能会卡住几秒。`;
  const button = document.createElement('button');
  button.type = 'button';
  button.className = 'button secondary-button';
  button.textContent = '仍然渲染';
  // 图表框自己点一下会切到源码编辑，按钮上的点击和按键不能再往上传。
  button.addEventListener('keydown', event => event.stopPropagation());
  button.addEventListener('click', event => {
    event.preventDefault(); event.stopPropagation();
    if (approvedLarge.size >= 50) approvedLarge.clear();
    approvedLarge.add(source);
    button.disabled = true;
    button.textContent = '正在渲染…';
    // 先让「正在渲染」画到屏幕上，再开始会卡住主线程的排版。
    requestAnimationFrame(() => window.setTimeout(() => {
      fillPlaceholder(box, renderMermaidToSvg(source, { idPrefix: 'qingyu-mermaid', theme }), view);
    }));
  });
  box.append(note, button, sourcePlaceholder(source));
  return box;
}
