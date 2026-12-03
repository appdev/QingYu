import { syntaxTree } from "@codemirror/language";
import {
  EditorSelection,
  EditorState,
  type Extension,
  type Range,
  type Text,
} from "@codemirror/state";
import {
  Decoration,
  type DecorationSet,
  EditorView,
  ViewPlugin,
  type ViewUpdate,
  WidgetType,
} from "@codemirror/view";
import {
  revealActiveLine,
  selectionChangeAffectsReveal,
  sourceDragSelectionExtension,
  type RevealPolicy,
  type RevealScope,
} from "./policy.ts";
import {
  getMarkraRenderers,
  markraListDepth,
  type MarkraRenderer,
  type MarkraSyntaxNode,
} from "./renderers.ts";
import {
  isFootnoteDefinitionNode,
  markdownLinkDestinationUrlNode,
  readMarkdownLinkDestination,
  readMarkdownLinkReferences,
  resolveAutolinkTarget,
  resolveSafeLinkTarget,
  type MarkraLinkSourceContext,
} from "./links.ts";
import { getCodeMirrorSearchState } from "./search.ts";
import { getSearchQuery, searchPanelOpen } from "@codemirror/search";
import { unescapeMarkdown } from "./syntax.ts";
import { createTaskDecoration } from "./tasks.ts";
import { isInsidePreformattedBlock } from "./blank-lines.ts";
import { syntaxTreeChanged, updateOnlyInsertsPlainText } from "./changes.ts";
import { imageSelectionKey } from "./image.ts";
import { blockSpacingExtension } from "./block-spacing.ts";
import { readWikiLink, wikiLinkAvailability, wikiLinksChanged } from "./wiki-link.ts";
import { hasRenderAssetsLoaded } from "./lazy-render-assets.ts";

const HEADING_CLASSES: Readonly<Record<string, string>> = {
  ATXHeading1: "cm-markra-h1",
  ATXHeading2: "cm-markra-h2",
  ATXHeading3: "cm-markra-h3",
  ATXHeading4: "cm-markra-h4",
  ATXHeading5: "cm-markra-h5",
  ATXHeading6: "cm-markra-h6",
  SetextHeading1: "cm-markra-h1",
  SetextHeading2: "cm-markra-h2",
};

const HEADING_LEVELS: Readonly<Record<string, string>> = {
  ATXHeading1: "1",
  ATXHeading2: "2",
  ATXHeading3: "3",
  ATXHeading4: "4",
  ATXHeading5: "5",
  ATXHeading6: "6",
  SetextHeading1: "1",
  SetextHeading2: "2",
};

const CJK_TEXT = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}]/u;

const INLINE_CLASSES: Readonly<Record<string, string>> = {
  Autolink: "cm-markra-link",
  StrongEmphasis: "cm-markra-strong",
  Emphasis: "cm-markra-emphasis",
  InlineCode: "cm-markra-inline-code",
  Strikethrough: "cm-markra-strikethrough",
  Link: "cm-markra-link",
  Highlight: "cm-markra-highlight",
};

const BLOCK_CLASSES: Readonly<Record<string, string>> = {
  Blockquote: "cm-markra-blockquote",
  Paragraph: "cm-markra-paragraph",
};

const HIDEABLE_MARKS = new Set([
  "HeaderMark",
  "EmphasisMark",
  "CodeMark",
  "StrikethroughMark",
  "QuoteMark",
  "LinkMark",
  "LinkTitle",
  "HighlightMark",
  "ListMark",
]);

const LINK_SYNTAX = new Set(["LinkLabel", "LinkMark", "LinkTitle", "URL"]);
const INLINE_WRAPPER_MARKS = new Set([
  "CodeMark",
  "EmphasisMark",
  "HighlightMark",
  "StrikethroughMark",
]);
const INLINE_WRAPPERS = new Set([
  "Emphasis",
  "Highlight",
  "InlineCode",
  "Strikethrough",
  "StrongEmphasis",
]);
// 无序列表的符号按层级换，与浏览器默认的 disc、circle、square 一致。
const BULLET_MARKERS = ["•", "◦", "▪"];
const LIST_ITEM_PATTERN = /^([\t ]*)([-+*]|\d+[.)])[\t ]+(\[[ xX]\](?:[\t ]+|$))?/u;
const EMPTY_TASK_ITEM_PATTERN =
  /^([\t ]*)([-+*]|\d+[.)])([\t ]+)(\[[ xX]\])[\t ]*$/u;

function listLineAttributes(source: string) {
  const match = LIST_ITEM_PATTERN.exec(source);
  if (!match) return null;

  const sourceMarker = match[2] ?? "-";
  const kind = match[3]
    ? "task"
    : /^\d/u.test(sourceMarker)
      ? "ordered"
      : "bullet";

  return {
    kind,
    marker: kind === "ordered" ? sourceMarker : sourceMarker === "-" ? "–" : "•",
  };
}

function orderedListMarker(
  state: EditorState,
  item: MarkraSyntaxNode,
  markers: Map<number, string>,
) {
  const list = item.parent;
  if (list?.name !== "OrderedList") return null;

  if (!markers.has(item.from)) {
    const items = list.getChildren("ListItem");
    const firstMark = items[0]?.getChild("ListMark");
    if (!firstMark) return null;

    const sourceMarker = state.sliceDoc(firstMark.from, firstMark.to);
    const start = Number.parseInt(sourceMarker, 10);
    if (!Number.isFinite(start)) return null;
    const delimiter = sourceMarker.at(-1);

    // Count direct siblings, including offscreen items, from the authored start.
    // Nested lists have their own sequence; preview numbering never rewrites source.
    items.forEach((child, index) => {
      markers.set(child.from, `${start + index}${delimiter}`);
    });
  }

  return markers.get(item.from) ?? null;
}

function rangeSelectionIncludesPosition(
  view: EditorView,
  position: number,
) {
  return view.state.selection.ranges.some(
    (selection) =>
      !selection.empty && selection.from <= position && selection.to > position,
  );
}

function buildListMarkerSelectionDecorations(view: EditorView) {
  const ranges: Range<Decoration>[] = [];
  const decoratedLines = new Set<number>();

  for (const visibleRange of view.visibleRanges) {
    const firstLine = view.state.doc.lineAt(visibleRange.from).number;
    const lastLine = view.state.doc.lineAt(visibleRange.to).number;

    for (let lineNumber = firstLine; lineNumber <= lastLine; lineNumber += 1) {
      const line = view.state.doc.line(lineNumber);
      if (
        decoratedLines.has(line.from) ||
        !listLineAttributes(line.text) ||
        !rangeSelectionIncludesPosition(view, line.from)
      ) {
        continue;
      }

      decoratedLines.add(line.from);
      ranges.push(
        Decoration.line({
          attributes: { "data-markra-list-marker-selected": "true" },
        }).range(line.from),
      );
    }
  }

  return Decoration.set(ranges, true);
}

const listMarkerSelectionPlugin = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet;

    constructor(view: EditorView) {
      this.decorations = buildListMarkerSelectionDecorations(view);
    }

    update(update: ViewUpdate) {
      // 只有选中范围才会盖住列表标记。光标移动且原来也没有高亮时，不用重扫。
      if (
        !update.docChanged &&
        !update.viewportChanged &&
        this.decorations.size === 0 &&
        update.state.selection.ranges.every((range) => range.empty)
      ) {
        return;
      }
      if (
        update.docChanged ||
        update.selectionSet ||
        update.viewportChanged
      ) {
        // Visual list markers are pseudo-elements, so CodeMirror's selection
        // layer cannot paint them. Mirror selection only when source includes
        // the marker, without revealing Markdown or changing line geometry.
        this.decorations = buildListMarkerSelectionDecorations(update.view);
      }
    }
  },
  { decorations: (plugin) => plugin.decorations },
);

function emptyTaskMarkerRange(source: string) {
  const match = EMPTY_TASK_ITEM_PATTERN.exec(source);
  if (!match) return null;

  const markerFrom =
    (match[1]?.length ?? 0) +
    (match[2]?.length ?? 0) +
    (match[3]?.length ?? 0);
  return {
    from: markerFrom,
    to: markerFrom + (match[4]?.length ?? 0),
  };
}

function hasUnclosedInlineDestination(
  state: EditorView["state"],
  node: MarkraSyntaxNode,
) {
  const nodeLine = state.doc.lineAt(node.from);
  const sourceBeforeNode = state.sliceDoc(nodeLine.from, node.from);
  if (
    node.name === "URL" &&
    /(?:!\[(?:\\.|[^\]\\])*\]|\[(?:\\.|[^\]\\])*\])\((?:\\.|[^)\n])*$/u
      .test(sourceBeforeNode) &&
    !state.sliceDoc(node.to, nodeLine.to).includes(")")
  ) {
    return true;
  }

  let container: MarkraSyntaxNode | null = node;
  while (
    container &&
    container.name !== "Image" &&
    container.name !== "Link"
  ) {
    container = container.parent;
  }
  if (!container) return false;

  if (
    container.name === "Image" &&
    !markdownLinkDestinationUrlNode(container) &&
    /^!\[(?:\\.|[^\]\\])*\]$/u.test(
      state.sliceDoc(container.from, container.to),
    )
  ) {
    return true;
  }

  const line = state.doc.lineAt(container.to);
  if (container.to >= line.to) return false;
  return /^\((?:\\.|[^)\n])*$/u.test(
    state.sliceDoc(container.to, line.to),
  );
}

function headingAriaLabel(source: string, setext: boolean) {
  const title = setext
    ? source
    : source
        .replace(/^[\t ]{0,3}#{1,6}[\t ]+/u, "")
        .replace(/[\t ]+#+[\t ]*$/u, "");

  return title
    .replace(/!\[([^\]]*)\]\([^)]*\)/gu, "$1")
    .replace(/\[([^\]]+)\]\([^)]*\)/gu, "$1")
    .replace(/[*_~=`]/gu, "")
    .replace(/\\([\\`*{}\[\]()#+\-.!_>])/gu, "$1")
    .trim();
}

export interface LivePreviewConfig {
  resolveLinkTarget?: (context: MarkraLinkSourceContext) => string | null;
  reveal?: RevealPolicy;
  hideHeadingMarkersOnFocus?: boolean;
  paragraphSpacing?: number;
  taskCheckboxes?: boolean;
}

function resolveLinkHref(
  nodeName: string,
  source: string,
  view: EditorView,
  resolveTarget: LivePreviewConfig["resolveLinkTarget"],
) {
  const candidate = nodeName === "Link" ? source : resolveAutolinkTarget(source);
  if (!candidate) return null;
  if (!resolveTarget) {
    return nodeName === "Link" ? resolveSafeLinkTarget(candidate) : candidate;
  }

  let target: string | null;
  try {
    target = resolveTarget({ source: candidate, state: view.state, view });
  } catch {
    return null;
  }
  const normalizedTarget = target?.trim();
  return normalizedTarget ? normalizedTarget : null;
}

class LinkIconWidget extends WidgetType {
  eq(other: LinkIconWidget) {
    return other instanceof LinkIconWidget;
  }

  toDOM(view: EditorView) {
    const icon = view.dom.ownerDocument.createElement("span");
    icon.ariaHidden = "true";
    icon.className = "cm-markra-link-icon";
    icon.contentEditable = "false";
    icon.draggable = false;
    return icon;
  }
}

const linkIconWidget = new LinkIconWidget();

function isLinkDestination(node: MarkraSyntaxNode) {
  const parent = node.parent;
  if (node.name !== "URL" || parent?.name !== "Link") return false;
  const destination = markdownLinkDestinationUrlNode(parent);
  return destination !== null && destination.from === node.from && destination.to === node.to;
}

function isFootnoteLinkSyntax(state: EditorView["state"], node: MarkraSyntaxNode) {
  let current: MarkraSyntaxNode | null = node;
  while (current) {
    if (
      (current.name === "Link" || current.name === "LinkReference") &&
      state.sliceDoc(current.from, Math.min(current.to, current.from + 2)) === "[^"
    ) {
      return true;
    }
    current = current.parent;
  }
  return false;
}

function pushHiddenRange(
  ranges: Range<Decoration>[],
  doc: Text,
  from: number,
  to: number,
) {
  let cursor = from;

  // CodeMirror view plugins cannot replace a range that crosses a line break.
  // Splitting here keeps custom Markdown parsers safe to compose with Markra.
  while (cursor < to) {
    const line = doc.lineAt(cursor);
    const segmentEnd = Math.min(to, line.to);
    if (cursor < segmentEnd) {
      ranges.push(Decoration.replace({}).range(cursor, segmentEnd));
    }
    cursor = line.to + 1;
  }
}

function buildDecorations(
  view: EditorView,
  reveal: RevealPolicy,
  hideHeadingMarkersOnFocus: boolean,
  taskCheckboxes: boolean,
  resolveLinkTarget: LivePreviewConfig["resolveLinkTarget"],
) {
  const { state } = view;
  const wikiLinkExists = state.facet(wikiLinkAvailability);
  const ranges: Range<Decoration>[] = [];
  const referenceTargets = readMarkdownLinkReferences(state);
  const decoratedHeadingLines = new Set<number>();
  const decoratedBlockLines = new Set<string>();
  const decoratedEmptyLines = new Set<number>();
  const decoratedListLines = new Set<number>();
  const orderedListMarkers = new Map<number, string>();
  const decoratedNodes = new Set<string>();
  const rendererClaimedNodes = new Set<string>();
  const tree = syntaxTree(state);
  const titleLine = state.doc.lineAt(tree.topNode.firstChild?.from ?? 0).number;
  // 列表项里折到下一行的正文（续行）和 HTML 里的 <li> 段落一样排：缩进到列表文字的左缘，
  // 行首用来表示归属的空格不显示。嵌套子项、代码块等不是本项段落的行各管各的。
  const decorateListContinuations = (
    item: MarkraSyntaxNode,
    depth: number,
    kind: string,
  ) => {
    const firstLine = state.doc.lineAt(item.from).number;
    const lastLine = state.doc.lineAt(Math.max(item.from, item.to - 1)).number;
    // 只藏 Markdown 归属本项所需的缩进，即本项文字开始的列（`1. ` 是 3，`- ` 是 2）；
    // 用户多打的空格照常显示。标记后空格超过 4 个时按 CommonMark 只算 1 个。
    const marker = /^([\t ]*(?:[-+*]|\d+[.)]))([\t ]*)/u.exec(state.doc.line(firstLine).text);
    const contentColumn = marker
      ? marker[1].length + (marker[2].length > 4 ? 1 : marker[2].length)
      : 0;
    for (let lineNumber = firstLine + 1; lineNumber <= lastLine; lineNumber += 1) {
      const line = state.doc.line(lineNumber);
      if (decoratedListLines.has(line.from) || !line.text.trim()) continue;
      const indent = /^[\t ]*/u.exec(line.text)![0].length;
      let owner: MarkraSyntaxNode | null = tree.resolveInner(line.from + indent, 1) as MarkraSyntaxNode;
      let inParagraph = false;
      while (owner && owner.name !== "ListItem") {
        if (owner.name === "Paragraph") inParagraph = true;
        owner = owner.parent;
      }
      if (!inParagraph || owner?.from !== item.from || owner.to !== item.to) continue;
      decoratedListLines.add(line.from);
      const hidden = Math.min(indent, contentColumn);
      const sourceVisible = hidden > 0 && reveal({
        view,
        state,
        from: line.from,
        to: line.from + hidden,
        nodeName: "ListMark",
        scope: "line",
      });
      ranges.push(
        Decoration.line({
          attributes: {
            style: `--list-depth: ${depth}`,
            "data-list-kind": kind,
            "data-markra-list-source": sourceVisible ? "visible" : "hidden",
          },
          class: "cm-markra-list-continuation",
        }).range(line.from),
      );
      if (!sourceVisible && hidden > 0) {
        pushHiddenRange(ranges, state.doc, line.from, line.from + hidden);
      }
    }
  };
  type SyntaxNode = Parameters<
    NonNullable<Parameters<typeof tree.iterate>[0]["enter"]>
  >[0];

  const addNodeDecorations = (
    node: SyntaxNode,
    visibleRange: { from: number; to: number },
  ) => {
    // Block nodes may span multiple disjoint visible ranges around folds. They
    // must be revisited per range, but only the actually drawn lines are styled.
    const visibleNodeFrom = Math.max(node.from, visibleRange.from);
    const visibleNodeTo = Math.min(node.to, visibleRange.to);
    if (visibleNodeFrom < visibleNodeTo) {
      const blockClass = BLOCK_CLASSES[node.name];
      if (blockClass) {
        const firstLine = state.doc.lineAt(visibleNodeFrom).number;
        const lastLine = state.doc.lineAt(visibleNodeTo - 1).number;
        let paragraphEndLine: number | null = null;
        if (
          node.name === "Paragraph" &&
          markraListDepth(node.node as MarkraSyntaxNode) === 0
        ) {
          const endLine = state.doc.lineAt(node.to - 1).number;
          let nextContentLine = endLine + 1;
          while (
            nextContentLine <= state.doc.lines &&
            state.doc.line(nextContentLine).text.trim().length === 0
          ) {
            nextContentLine += 1;
          }
          // Authored blank lines stay full-height and editable. Add semantic
          // paragraph rhythm to the content line only when another block follows.
          if (nextContentLine <= state.doc.lines) {
            paragraphEndLine = endLine;
          }
        }
        for (let lineNumber = firstLine; lineNumber <= lastLine; lineNumber += 1) {
          const line = state.doc.line(lineNumber);
          // Style only explicit quote lines, even after a Markdown lazy continuation.
          if (node.name === "Blockquote" && !/^[\t ]*>/u.test(line.text)) continue;
          const key = `${blockClass}:${line.from}`;
          if (!decoratedBlockLines.has(key)) {
            decoratedBlockLines.add(key);
            let className = blockClass;
            if (node.name === "Paragraph" && node.node.parent?.name === "Document") {
              className += lineNumber === titleLine ? " cm-markra-note-title" : " cm-markra-body-line";
            }
            if (lineNumber === paragraphEndLine) className += " cm-markra-paragraph-end";
            ranges.push(Decoration.line({ class: className }).range(line.from));
          }
        }
      }
    }

    const nodeKey = `${node.name}:${node.from}:${node.to}`;
    const renderers = getMarkraRenderers(state, node.name);
    const runRenderer = (renderer: MarkraRenderer) =>
      renderer.render({
        add(range) {
          ranges.push(range);
        },
        node: node.node as MarkraSyntaxNode,
        revealed(scope = "node") {
          return reveal({
            view,
            state,
            from: node.from,
            to: node.to,
            nodeName: node.name,
            scope,
          });
        },
        state,
        view,
        visibleRange,
      });

    for (const renderer of renderers) {
      if (renderer.scope !== "visible-range") continue;
      if (runRenderer(renderer) === false) {
        rendererClaimedNodes.add(nodeKey);
        return false;
      }
    }

    if (decoratedNodes.has(nodeKey)) {
      return rendererClaimedNodes.has(nodeKey) ? false : undefined;
    }
    decoratedNodes.add(nodeKey);

    for (const renderer of renderers) {
      if (renderer.scope === "visible-range") continue;
      if (runRenderer(renderer) === false) {
        // A renderer that replaces a whole syntax node must claim its children
        // so base marker decorations cannot overlap the replacement range.
        rendererClaimedNodes.add(nodeKey);
        return false;
      }
    }

    if (node.name === "WikiLink") {
      const markdown = state.sliceDoc(node.from, node.to);
      const link = readWikiLink(markdown);
      const editing = !state.readOnly && view.hasFocus && state.selection.ranges.some(range =>
        range.empty && range.head > node.from && range.head < node.to);
      if (link && !editing) {
        const from = node.from + markdown.lastIndexOf(link.text, markdown.length - 3);
        const to = from + link.text.length;
        pushHiddenRange(ranges, state.doc, node.from, from);
        ranges.push(Decoration.mark({
          tagName: "a", class: "cm-markra-link cm-markra-wiki-link",
          attributes: {
            href: link.href, draggable: "false",
            ...(wikiLinkExists?.(link.target) === false ? { "data-missing-note": "" } : {}),
          },
        }).range(from, to));
        pushHiddenRange(ranges, state.doc, to, node.to);
      }
      return false;
    }

    if (node.name === "Escape" && node.from < node.to) {
      // Visual mode renders the escaped character literally; the backslash remains available in
      // source mode and in the document model, so pasted plain text stays portable Markdown.
      pushHiddenRange(
        ranges,
        state.doc,
        node.from,
        Math.min(node.from + 1, node.to),
      );
      return false;
    }

    if (node.name === "ListItem") {
      const line = state.doc.lineAt(node.from);
      const listAttributes = listLineAttributes(line.text);
      const listMark = node.node.getChild("ListMark");
      const sourceVisible = reveal({
        view,
        state,
        from: listMark?.from ?? line.from,
        to: listMark?.to ?? line.from,
        nodeName: "ListMark",
        scope: "line",
      });
      if (listAttributes && !decoratedListLines.has(line.from)) {
        decoratedListLines.add(line.from);
        const depth = markraListDepth(node.node as MarkraSyntaxNode);
        ranges.push(
          Decoration.line({
            attributes: {
              "data-list-depth": String(depth),
              style: `--list-depth: ${depth}`,
              "data-list-kind": listAttributes.kind,
              "data-list-marker": listAttributes.kind === "ordered"
                ? orderedListMarker(
                  state,
                  node.node as MarkraSyntaxNode,
                  orderedListMarkers,
                ) ?? listAttributes.marker
                : BULLET_MARKERS[Math.min(depth, BULLET_MARKERS.length - 1)],
              "data-markra-list-source": sourceVisible ? "visible" : "hidden",
            },
            class: "cm-markra-list-item",
          }).range(line.from),
        );
        if (listAttributes) {
          decorateListContinuations(
            node.node as MarkraSyntaxNode,
            depth,
            listAttributes.kind,
          );
        }
      }

      const emptyTask = emptyTaskMarkerRange(line.text);
      if (emptyTask) {
        if (taskCheckboxes) {
          const taskFrom = line.from + emptyTask.from;
          const taskDecoration = createTaskDecoration(
            state,
            taskFrom,
            line.from + emptyTask.to,
          );
          if (taskDecoration) ranges.push(taskDecoration);
          if (!sourceVisible) {
            pushHiddenRange(ranges, state.doc, line.from, taskFrom);
          }
        }

        // Lezer treats an empty task marker as a paragraph or link. Claim the
        // item so those fallback nodes cannot hide its source or overlap the
        // checkbox replacement.
        return false;
      }
    }

    if (taskCheckboxes && node.name === "TaskMarker") {
      const taskDecoration = createTaskDecoration(
        state,
        node.from,
        node.to,
      );
      if (taskDecoration) ranges.push(taskDecoration);
    }

    const headingClass = HEADING_CLASSES[node.name];
    if (headingClass) {
      const line = state.doc.lineAt(node.from);
      if (!decoratedHeadingLines.has(line.from)) {
        decoratedHeadingLines.add(line.from);
        ranges.push(
          Decoration.line({
            attributes: {
              "aria-label": headingAriaLabel(
                line.text,
                node.name.startsWith("Setext"),
              ),
              "aria-level": HEADING_LEVELS[node.name] ?? "1",
              role: "heading",
            },
            class: headingClass,
          }).range(line.from),
        );
      }
    }

    const parentName = node.node.parent?.name;
    const unfinishedInlineDestination = hasUnclosedInlineDestination(
      state,
      node.node as MarkraSyntaxNode,
    );
    const link = node.name === "Link"
      ? node.node
      : LINK_SYNTAX.has(node.name) && parentName === "Link"
        ? node.node.parent
        : null;
    // Lezer also emits Link nodes for ordinary brackets; only resolved references hide their markers.
    if (
      link &&
      link.getChildren("LinkMark").length === 2 &&
      readMarkdownLinkDestination(state, link, referenceTargets) === null
    ) {
      // Keep visiting children so formatting inside literal brackets still renders.
      return;
    }
    const standaloneUrl =
      node.name === "URL" &&
      !isFootnoteDefinitionNode(state, node.node) &&
      parentName !== "Autolink" &&
      parentName !== "Image" &&
      parentName !== "Link";
    const linkLike =
      (node.name === "Link" && !unfinishedInlineDestination) ||
      node.name === "Autolink" || standaloneUrl;
    const inlineClass = unfinishedInlineDestination
      ? undefined
      : INLINE_CLASSES[node.name] ??
        (standaloneUrl ? "cm-markra-link" : undefined);
    if (inlineClass && node.from < node.to) {
      const linkUrl = node.name === "URL"
        ? node.node
        : linkLike
          ? markdownLinkDestinationUrlNode(node.node as MarkraSyntaxNode)
          : null;
      const linkSource = linkLike
        ? readMarkdownLinkDestination(state, node.node, referenceTargets)
        : null;
      const linkHref = linkSource
        ? resolveLinkHref(node.name, linkSource, view, resolveLinkTarget)
        : null;
      const linkRevealed = linkLike && reveal({
        view,
        state,
        from: node.from,
        to: node.to,
        nodeName: node.name,
        scope: "node-boundary",
      });

      if (linkLike && linkRevealed) {
        const marks = node.name === "Link"
          ? node.node.getChildren("LinkMark")
          : [];
        const labelFrom = marks[0]?.to ?? linkUrl?.from;
        const labelTo = marks[1]?.from ?? linkUrl?.to;
        if (
          labelFrom !== undefined &&
          labelTo !== undefined &&
          labelFrom < labelTo
        ) {
          if (node.from < labelFrom) {
            ranges.push(
              Decoration.mark({
                class: "cm-markra-link-source",
              }).range(node.from, labelFrom),
            );
          }
          ranges.push(
            Decoration.mark({
              class: "cm-markra-link-source-label",
            }).range(labelFrom, labelTo),
          );
          if (labelTo < node.to) {
            ranges.push(
              Decoration.mark({
                class: "cm-markra-link-source",
              }).range(labelTo, node.to),
            );
          }
        }
      } else {
        ranges.push(
          Decoration.mark({
            // 中日韩字体没有真正的斜体，浏览器只能把字形硬压斜。含这类文字的强调
            // 另加一个 class，样式里改用加粗（与预览一致）。
            class: node.name === "Emphasis" && CJK_TEXT.test(state.sliceDoc(node.from, node.to))
              ? `${inlineClass} cm-markra-emphasis-cjk`
              : inlineClass,
            ...(linkHref
              ? {
                  attributes: {
                    draggable: "false",
                    href: linkHref,
                  },
                  tagName: "a",
                }
              : {}),
          }).range(node.from, node.to),
        );

        if (linkLike) {
          const iconPosition = node.name === "Link"
            ? node.node.getChildren("LinkMark")[1]?.from
            : linkUrl?.to;
          if (iconPosition !== undefined) {
            ranges.push(
              Decoration.widget({
                side: 1,
                widget: linkIconWidget,
              }).range(iconPosition),
            );
          }
        }
      }
    }

    const taskSourceRemainsVisible =
      node.name === "ListMark" &&
      !taskCheckboxes &&
      listLineAttributes(state.doc.lineAt(node.from).text)?.kind === "task";
    const isReferenceLinkLabel =
      node.name === "LinkLabel" && parentName === "Link";
    const isReferenceDefinitionMark =
      node.name === "LinkMark" && parentName === "LinkReference";
    const isUncommittedSetextMark =
      node.name === "HeaderMark" && parentName === "Paragraph";
    const isHideable =
      !unfinishedInlineDestination &&
      !isFootnoteLinkSyntax(state, node.node as MarkraSyntaxNode) &&
      !taskSourceRemainsVisible &&
      !isReferenceDefinitionMark &&
      !isUncommittedSetextMark &&
      (HIDEABLE_MARKS.has(node.name) ||
        isReferenceLinkLabel ||
        isLinkDestination(node.node as MarkraSyntaxNode));

    let revealFrom = node.from;
    let revealTo = node.to;
    let revealScope: RevealScope = "line";

    if (LINK_SYNTAX.has(node.name)) {
      let parent = node.node.parent;
      while (
        parent &&
        parent.name !== "Autolink" &&
        parent.name !== "Link" &&
        parent.name !== "Image"
      ) {
        parent = parent.parent;
      }
      if (
        parent?.name === "Autolink" ||
        parent?.name === "Link" ||
        parent?.name === "Image"
      ) {
        revealFrom = parent.from;
        revealTo = parent.to;
        revealScope = "node-boundary";
      }
    } else if (node.name === "HeaderMark") {
      const heading = node.node.parent;
      if (
        !hideHeadingMarkersOnFocus &&
        heading &&
        HEADING_CLASSES[heading.name]
      ) {
        // When automatic hiding is disabled, entering the rendered heading
        // reveals its complete source marker for direct editing.
        revealFrom = heading.from;
        revealTo = heading.to;
        revealScope = "heading";
      }
    } else if (INLINE_WRAPPER_MARKS.has(node.name)) {
      const wrapper = node.node.parent;
      if (
        wrapper &&
        INLINE_WRAPPERS.has(wrapper.name)
      ) {
        // Paired delimiters must reveal as one unit. Revealing each mark by
        // itself leaves an orphan closing marker when the text is active.
        revealFrom = wrapper.from;
        revealTo = wrapper.to;
        revealScope = "node";
      }
    }

    if (
      isHideable &&
      node.from < node.to &&
      !reveal({
        view,
        state,
        from: revealFrom,
        to: revealTo,
        nodeName: node.name,
        scope: revealScope,
      })
    ) {
      let hideTo = node.to;
      if (
        node.name === "HeaderMark" ||
        node.name === "QuoteMark" ||
        node.name === "ListMark"
      ) {
        while (
          hideTo < state.doc.length &&
          state.doc.sliceString(hideTo, hideTo + 1) === " "
        ) {
          hideTo += 1;
        }
      }
      // Nested list indentation belongs to Markdown source. Hide it together
      // with the marker so preview layout is driven only by semantic depth.
      const hideFrom = node.name === "ListMark"
        ? state.doc.lineAt(node.from).from
        : node.from;
      pushHiddenRange(ranges, state.doc, hideFrom, hideTo);
    }
  };

  for (const visibleRange of view.visibleRanges) {
    const firstVisibleLine = state.doc.lineAt(visibleRange.from).number;
    const lastVisibleLine = state.doc.lineAt(visibleRange.to).number;
    for (
      let lineNumber = firstVisibleLine;
      lineNumber <= lastVisibleLine;
      lineNumber += 1
    ) {
      const line = state.doc.line(lineNumber);
      if (
        line.length === 0 &&
        !decoratedEmptyLines.has(line.from) &&
        !isInsidePreformattedBlock(state, line.from)
      ) {
        // Keep every authored blank as a normal CodeMirror row. Folding one
        // based on surrounding text makes its height change while typing.
        decoratedEmptyLines.add(line.from);
        // 列表里的空行相当于 <li> 里段落之间的边距，比正文段落间距窄得多。
        let inList = false;
        for (let parent: MarkraSyntaxNode | null = tree.resolveInner(line.from, 1) as MarkraSyntaxNode; parent; parent = parent.parent) {
          if (parent.name === "BulletList" || parent.name === "OrderedList") {
            inList = parent.from < line.from && parent.to > line.to;
            break;
          }
        }
        ranges.push(
          Decoration.line({
            class: inList ? "cm-markra-empty-line cm-markra-list-gap" : "cm-markra-empty-line",
          }).range(line.from),
        );
      }
    }

    tree.iterate({
      from: visibleRange.from,
      to: visibleRange.to,
      enter(node) {
        return addNodeDecorations(node, visibleRange);
      },
    });
  }

  return Decoration.set(ranges, true);
}

function previewPlugin(config: LivePreviewConfig): Extension {
  const reveal = config.reveal ?? revealActiveLine;
  const hideHeadingMarkersOnFocus =
    config.hideHeadingMarkersOnFocus ?? false;
  const taskCheckboxes = config.taskCheckboxes ?? true;
  const resolveLinkTarget = config.resolveLinkTarget;

  function syncCompositionUi(view: EditorView, composing: boolean) {
    if (composing) {
      view.dom.dataset.markraComposing = "true";
    } else {
      delete view.dom.dataset.markraComposing;
    }
  }

  function cursorInTopLevelParagraph(
    state: ViewUpdate["state"],
    position: number,
  ) {
    const node = syntaxTree(state).resolveInner(position, -1);
    return node.parent?.name === "Document" && node.name === "Paragraph";
  }

  function plainTextInputCanMapDecorations(update: ViewUpdate) {
    const before = update.startState.selection.main;
    const after = update.state.selection.main;
    if (
      !updateOnlyInsertsPlainText(update) ||
      update.startState.selection.ranges.length !== 1 ||
      update.state.selection.ranges.length !== 1 ||
      !before.empty ||
      !after.empty ||
      getMarkraRenderers(update.state, "Paragraph").length > 0
    ) {
      return false;
    }

    return cursorInTopLevelParagraph(update.startState, before.head) &&
      cursorInTopLevelParagraph(update.state, after.head);
  }

  return ViewPlugin.fromClass(
    class {
      decorations: DecorationSet;
      composing: boolean;
      // 鼠标按住时先不展开光标处的源码。展开会让这一行重新排版，
      // 而 CodeMirror 还在跟踪这次按下，会把排版变化当成拖选，选区跑到别处。
      pointerHeld = false;
      revealPending = false;
      releasePointer: ((destroyed?: unknown) => void) | null = null;

      constructor(view: EditorView) {
        this.decorations = buildDecorations(
          view,
          reveal,
          hideHeadingMarkersOnFocus,
          taskCheckboxes,
          resolveLinkTarget,
        );
        this.composing = view.composing;
      }

      destroy() {
        this.releasePointer?.(true);
      }

      update(update: ViewUpdate) {
        const compositionEnded = this.composing && !update.view.composing;
        this.composing = update.view.composing;
        syncCompositionUi(update.view, this.composing);

        if (this.composing) {
          // Mapping preserves the current DOM while the platform owns the
          // composition range. A full rebuild at this point can cancel IME.
          this.decorations = this.decorations.map(update.changes);
          return;
        }

        const searchChanged =
          getCodeMirrorSearchState(update.startState) !==
          getCodeMirrorSearchState(update.state) ||
          searchPanelOpen(update.startState) !== searchPanelOpen(update.state) ||
          searchPanelOpen(update.state) && !getSearchQuery(update.startState).eq(getSearchQuery(update.state));
        if (!searchChanged && plainTextInputCanMapDecorations(update)) {
          // Plain letters and numbers cannot create Markdown structure in a
          // top-level paragraph. Mapping retains every unchanged preview DOM
          // instead of walking the full visible syntax tree per keystroke.
          this.decorations = this.decorations.map(update.changes);
          return;
        }

        const reconfigured = update.transactions.some(
          (transaction) => transaction.reconfigured,
        );
        const treeChanged =
          !update.selectionSet &&
          update.transactions.length > 0 &&
          syntaxTreeChanged(update.startState, update.state);
        const wikiChanged = update.transactions.some(transaction => transaction.effects.some(effect => effect.is(wikiLinksChanged)))
          || hasRenderAssetsLoaded(update.transactions);

        if (
          this.pointerHeld &&
          !compositionEnded &&
          !searchChanged &&
          !update.docChanged &&
          !update.viewportChanged &&
          !reconfigured &&
          !treeChanged &&
          !wikiChanged &&
          // 只拦 CodeMirror 自己跟踪鼠标产生的选区。点链接这类自己定位光标的操作照常立即展开。
          update.transactions.every(transaction =>
            transaction.isUserEvent("select.pointer") || !transaction.selection
          )
        ) {
          if (update.selectionSet || update.focusChanged) this.revealPending = true;
          return;
        }

        const revealPending = this.revealPending;
        this.revealPending = false;
        if (
          revealPending ||
          compositionEnded ||
          searchChanged ||
          update.docChanged ||
          selectionChangeAffectsReveal(update) ||
          (update.selectionSet && imageSelectionKey(update.startState) !== imageSelectionKey(update.state)) ||
          update.focusChanged ||
          update.viewportChanged ||
          reconfigured ||
          treeChanged ||
          wikiChanged
        ) {
          this.decorations = buildDecorations(
            update.view,
            reveal,
            hideHeadingMarkersOnFocus,
            taskCheckboxes,
            resolveLinkTarget,
          );
        }
      }
    },
    {
      decorations: (plugin) => plugin.decorations,
      eventHandlers: {
        mousedown(event, view) {
          if (event.button !== 0 || this.pointerHeld) return;
          this.pointerHeld = true;
          const win = view.dom.ownerDocument.defaultView ?? window;
          const release = (destroyed?: unknown) => {
            win.removeEventListener("mouseup", release, true);
            win.removeEventListener("dragend", release, true);
            win.removeEventListener("blur", release);
            this.releasePointer = null;
            if (destroyed === true) return;
            // 捕获阶段先于 CodeMirror 收尾，等它定下最终选区再展开源码。
            win.setTimeout(() => {
              if (this.releasePointer) return;
              this.pointerHeld = false;
              if (this.revealPending) view.dispatch({});
            });
          };
          win.addEventListener("mouseup", release, true);
          win.addEventListener("dragend", release, true);
          win.addEventListener("blur", release);
          this.releasePointer = release;
        },
        compositionstart(_event, view) {
          syncCompositionUi(view, true);
        },
        compositionend(_event, view) {
          syncCompositionUi(view, false);
          // CodeMirror updates its composition state before plugin handlers.
          // An empty transaction gives the plugin an immediate rebuild point.
          view.dispatch({});
        },
        blur(_event, view) {
          syncCompositionUi(view, false);
        },
      },
    },
  );
}

// 点渲染链接右边的空白时，CodeMirror 可能把光标放进被隐藏的 `](url)` 中间。
// 链接随即展开源码，光标卡在 `]` 和 `(` 之间，挪到链接末尾，和 Typora 一致。
const linkEndPointerSelection = EditorState.transactionFilter.of((transaction) => {
  if (transaction.docChanged || !transaction.isUserEvent("select.pointer")) return transaction;
  const selection = transaction.newSelection;
  if (selection.ranges.length !== 1 || !selection.main.empty) return transaction;
  const head = selection.main.head;
  let link: MarkraSyntaxNode | null = syntaxTree(transaction.startState).resolveInner(head, 1) as MarkraSyntaxNode;
  while (link && link.name !== "Link") link = link.parent;
  if (!link) return transaction;
  const marks = link.getChildren("LinkMark");
  const labelTo = marks[1]?.from;
  if (marks.length < 4 || labelTo === undefined || head <= labelTo || head >= link.to) return transaction;
  const before = transaction.startState.selection.main;
  // 源码已经展开时，用户点哪里就放哪里。
  if (before.empty && before.head >= link.from && before.head <= link.to) return transaction;
  return [transaction, { selection: EditorSelection.cursor(link.to), sequential: true }];
});

export function livePreview(config: LivePreviewConfig = {}): Extension {
  return [
    sourceDragSelectionExtension,
    linkEndPointerSelection,
    blockSpacingExtension(config.paragraphSpacing),
    previewPlugin(config),
    listMarkerSelectionPlugin,
  ];
}
