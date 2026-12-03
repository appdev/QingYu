type Lowlight = ReturnType<typeof import("lowlight").createLowlight>;

type HighlightAstNode = {
  children?: HighlightAstNode[];
  properties?: { className?: unknown };
  type: string;
  value?: string;
};

export interface MarkraCodeHighlightSpan {
  readonly className: string;
  readonly from: number;
  readonly to: number;
}

// lowlight 带了三十多种语言的语法，第一次遇到代码块再加载，加载完之前代码块先不上色。
let lowlight: Lowlight | undefined;
let lowlightLoading: Promise<void> | undefined;
const lowlightListeners = new Set<() => void>();

export function isMarkraCodeHighlightReady() {
  return lowlight !== undefined;
}

export function loadMarkraCodeHighlight() {
  lowlightLoading ??= import("lowlight")
    .then(({ common, createLowlight }) => {
      lowlight = createLowlight(common);
      for (const listener of [...lowlightListeners]) listener();
      lowlightListeners.clear();
    })
    .catch((error: unknown) => {
      lowlightLoading = undefined;
      console.warn("代码高亮加载失败，代码块先不上色", error);
    });
  return lowlightLoading;
}

/** 高亮库加载完成时回调一次；已经加载好的话不会调用。返回取消订阅的函数。 */
export function onMarkraCodeHighlightReady(listener: () => void) {
  if (lowlight) return () => {};
  lowlightListeners.add(listener);
  return () => { lowlightListeners.delete(listener); };
}

export function normalizeMarkraCodeLanguage(language: unknown) {
  if (typeof language !== "string") return "";
  return language.trim().replace(/[\s`]+/gu, "-");
}

function highlightClassNames(node: HighlightAstNode) {
  const className = node.properties?.className;
  if (!Array.isArray(className)) return [];
  return className.filter((value): value is string => typeof value === "string");
}

function collectHighlightRanges(
  node: HighlightAstNode,
  offset: number,
  inheritedClassNames: string[],
  ranges: MarkraCodeHighlightSpan[],
) {
  if (node.type === "text") {
    const value = node.value ?? "";
    if (value.length > 0 && inheritedClassNames.length > 0) {
      ranges.push({
        className: inheritedClassNames.join(" "),
        from: offset,
        to: offset + value.length,
      });
    }
    return offset + value.length;
  }

  const classNames = [...inheritedClassNames, ...highlightClassNames(node)];
  let cursor = offset;
  for (const child of node.children ?? []) {
    cursor = collectHighlightRanges(child, cursor, classNames, ranges);
  }
  return cursor;
}

export function highlightMarkraCode(language: string, code: string) {
  if (!code.trim()) return [];

  const normalizedLanguage = normalizeMarkraCodeLanguage(language);
  if (!normalizedLanguage) return [];
  if (!lowlight) {
    void loadMarkraCodeHighlight();
    return [];
  }
  if (!lowlight.registered(normalizedLanguage)) return [];
  const ranges: MarkraCodeHighlightSpan[] = [];
  try {
    const tree = lowlight.highlight(normalizedLanguage, code);
    collectHighlightRanges(tree as HighlightAstNode, 0, [], ranges);
  } catch {
    return [];
  }
  return ranges;
}
