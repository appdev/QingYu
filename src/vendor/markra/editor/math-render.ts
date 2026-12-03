import type { KatexOptions } from "katex";

export type MarkraMathKind = "display" | "inline";
export type MarkraMathMacros = NonNullable<KatexOptions["macros"]>;

// KaTeX 连同样式有三百多 KB，不放进首屏。第一次遇到公式时才加载，
// 加载完之前先显示源码，加载好后通知编辑器重画。
let katex: typeof import("katex") | undefined;
let katexLoading: Promise<void> | undefined;
const katexListeners = new Set<() => void>();

export function isMarkraMathReady() {
  return katex !== undefined;
}

export function loadMarkraMath() {
  katexLoading ??= Promise.all([import("katex"), import("katex/dist/katex.min.css")])
    .then(([module]) => {
      katex = module;
      for (const listener of [...katexListeners]) listener();
      katexListeners.clear();
    })
    .catch((error: unknown) => {
      // 留给下一个公式重试
      katexLoading = undefined;
      console.warn("KaTeX 加载失败，公式先显示源码", error);
    });
  return katexLoading;
}

/** KaTeX 加载完成时回调一次；已经加载好的话不会调用。返回取消订阅的函数。 */
export function onMarkraMathReady(listener: () => void) {
  if (katex) return () => {};
  katexListeners.add(listener);
  return () => { katexListeners.delete(listener); };
}

export function createMarkraMathMacros(): MarkraMathMacros {
  return {};
}

// KaTeX 是同步渲染的，跑起来就停不下，只能在输入上设上限：
// 太长的公式不交给 KaTeX，原样显示源码；宏展开次数和 \rule 之类的尺寸也封顶，免得一条公式卡住整篇笔记。
export const MARKRA_MATH_MAX_LENGTH = 8000;
const MARKRA_MATH_MAX_EXPAND = 1000;
const MARKRA_MATH_MAX_SIZE = 50;

function escapeMathSource(tex: string) {
  return tex.replace(/[&<>"]/g, (character) => `&#${character.charCodeAt(0)};`);
}

export function renderMarkraMathToString(
  tex: string,
  kind: MarkraMathKind,
  macros = createMarkraMathMacros(),
) {
  if (tex.length > MARKRA_MATH_MAX_LENGTH) {
    const title = `公式超过 ${MARKRA_MATH_MAX_LENGTH} 个字符，未渲染`;
    return `<span class="katex-error" title="${title}" style="color:#cc0000">${escapeMathSource(tex)}</span>`;
  }
  if (!katex) {
    void loadMarkraMath();
    return `<span class="markra-math-pending">${escapeMathSource(tex)}</span>`;
  }
  return katex.renderToString(tex, {
    displayMode: kind === "display",
    globalGroup: true,
    macros,
    maxExpand: MARKRA_MATH_MAX_EXPAND,
    maxSize: MARKRA_MATH_MAX_SIZE,
    output: "htmlAndMathml",
    strict: "ignore",
    throwOnError: false,
  });
}

function isEscaped(source: string, index: number) {
  let backslashes = 0;
  for (let cursor = index - 1; cursor >= 0 && source[cursor] === "\\"; cursor -= 1) {
    backslashes += 1;
  }
  return backslashes % 2 === 1;
}

function skipMathWhitespace(source: string, index: number) {
  let cursor = index;
  while (cursor < source.length && /\s/u.test(source[cursor] ?? "")) cursor += 1;
  return cursor;
}

function readMathCommand(source: string, index: number) {
  if (source[index] !== "\\") return null;

  let cursor = index + 1;
  while (cursor < source.length && /[a-zA-Z]/u.test(source[cursor] ?? "")) cursor += 1;
  if (cursor === index + 1 && cursor < source.length) cursor += 1;

  return {
    command: source.slice(index, cursor),
    to: cursor,
  };
}

function readBalancedMathGroup(
  source: string,
  index: number,
  open: "{" | "[",
  close: "}" | "]",
) {
  if (source[index] !== open) return null;

  let depth = 0;
  for (let cursor = index; cursor < source.length; cursor += 1) {
    const character = source[cursor];
    if (character === open && !isEscaped(source, cursor)) {
      depth += 1;
      continue;
    }

    if (character !== close || isEscaped(source, cursor)) continue;

    depth -= 1;
    if (depth === 0) return cursor + 1;
  }

  return null;
}

function readMathMacroNameArgument(source: string, index: number) {
  const cursor = skipMathWhitespace(source, index);
  if (source[cursor] === "{") {
    const groupEnd = readBalancedMathGroup(source, cursor, "{", "}");
    return groupEnd === null ? null : groupEnd;
  }

  return readMathCommand(source, cursor)?.to ?? null;
}

function readOptionalMathMacroArgument(source: string, index: number) {
  const cursor = skipMathWhitespace(source, index);
  if (source[cursor] !== "[") return index;

  return readBalancedMathGroup(source, cursor, "[", "]");
}

function readRequiredMathMacroReplacement(source: string, index: number) {
  const cursor = skipMathWhitespace(source, index);
  return readBalancedMathGroup(source, cursor, "{", "}");
}

function readNewcommandDefinition(source: string, index: number) {
  const command = readMathCommand(source, index);
  if (
    !command ||
    !["\\newcommand", "\\renewcommand", "\\providecommand"].includes(command.command)
  ) {
    return null;
  }

  let cursor = skipMathWhitespace(source, command.to);
  if (source[cursor] === "*") cursor += 1;

  const macroNameEnd = readMathMacroNameArgument(source, cursor);
  if (macroNameEnd === null) return null;
  cursor = macroNameEnd;

  const argumentCountEnd = readOptionalMathMacroArgument(source, cursor);
  if (argumentCountEnd === null) return null;
  cursor = argumentCountEnd;

  const optionalDefaultEnd = readOptionalMathMacroArgument(source, cursor);
  if (optionalDefaultEnd === null) return null;
  cursor = optionalDefaultEnd;

  return readRequiredMathMacroReplacement(source, cursor);
}

export function isMarkraMathMacroDefinitionSource(tex: string) {
  let cursor = skipMathWhitespace(tex, 0);
  let foundDefinition = false;

  while (cursor < tex.length) {
    const nextCursor = readNewcommandDefinition(tex, cursor);
    if (nextCursor === null) return false;

    foundDefinition = true;
    cursor = skipMathWhitespace(tex, nextCursor);
  }

  return foundDefinition;
}
