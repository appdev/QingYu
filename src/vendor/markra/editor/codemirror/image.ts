import { ensureSyntaxTree, syntaxTree } from "@codemirror/language";
import { EditorSelection, EditorState, StateEffect, StateField } from "@codemirror/state";
import type { SyntaxNode } from "@lezer/common";
import {
  Decoration,
  EditorView,
  ViewPlugin,
  WidgetType,
  type EditorView as CodeMirrorView,
} from "@codemirror/view";
import { createLucideIcon } from "@markra/shared";
import { Image as ImageIcon } from "lucide";
import { markdownLinkDestinationUrlNode } from "./links.ts";
import { defineMarkraPlugin } from "./plugin.ts";
import {
  createMediaViewerEnlargeIcon,
  openMediaViewer,
  type MediaViewerGallery,
  type MediaViewerHandle,
} from "./media-viewer.ts";
import {
  markraRenderer,
  type MarkraRendererContext,
  type MarkraSyntaxNode,
} from "./renderers.ts";
import { markdownImageSizeSuffix, unescapeMarkdown, unquoteMarkdownTitle } from "./syntax.ts";

export interface MarkraImageSourceContext {
  readonly alt: string;
  readonly source: string;
  readonly state: EditorState;
  readonly title: string;
  readonly view: CodeMirrorView;
}

export interface ImagePreviewPluginOptions {
  className?: string;
  resolveSource?: (context: MarkraImageSourceContext) => string | null;
  mountImage?: (image: HTMLImageElement, frame: HTMLElement, source: string, original: string) => (() => void) | undefined;
}

interface ImageDetails {
  alt: string;
  label?: { from: number; to: number };
  markdown: string;
  source: string;
  title: string;
}

interface ImageWidgetDomState {
  cancelPress: () => void;
  frame: HTMLSpanElement;
  image: HTMLImageElement;
  imageRecord: ImageWidgetDomRecord;
  cleanImage?: () => void;
  mediaViewer: MediaViewerHandle | null;
  onViewKeyDown: (event: KeyboardEvent) => void;
  viewerButton: HTMLButtonElement;
  widget: ImageWidget;
}

interface ImageWidgetDomRecord {
  claimed: boolean;
  from: number;
  image: HTMLImageElement;
  key: string;
  root: HTMLElement;
}

const safeDataImage = /^data:image\/(?:avif|gif|jpeg|png|webp);base64,/iu;
const scheme = /^([a-z][a-z\d+.-]*):/iu;

// 编辑器失焦时选中的图片收起源码，源码被图片盖住，只剩一行高的选区色块，
// 会从图片的透明边缘透出来。这时图片已有自己的选中描边，把这块选区色藏掉。
function selectionIsSingleImage(state: EditorState) {
  const selection = state.selection;
  if (selection.ranges.length !== 1 || selection.main.empty) return false;
  const { from, to } = selection.main;
  let found = false;
  syntaxTree(state).iterate({
    from,
    to,
    enter(node) {
      if (found) return false;
      if (node.name === "Image" && node.from === from && node.to === to) found = true;
    },
  });
  return found;
}

// 切到别的窗口再回来时，图片还选着，但不要自己弹出源码把版面往下推。
// 失焦时记一下，回来后等用户真的动了选区（点、拖、方向键）再展开。
const holdImageSource = StateEffect.define<boolean>();
const imageSourceHeld = StateField.define<boolean>({
  create: () => false,
  update(held, transaction) {
    for (const effect of transaction.effects) if (effect.is(holdImageSource)) held = effect.value;
    return held && !transaction.selection;
  },
});
// 不用 focusChangeEffect：试过，带了效果的焦点事务传到预览插件时 focusChanged 是 false，失焦后源码收不起来。
// 这里在失焦后单独派发一次，CodeMirror 自己的焦点更新照常走。
const holdImageSourceOnBlur = ViewPlugin.define(view => {
  const onBlur = () => queueMicrotask(() => {
    if (view.hasFocus || !selectionIsSingleImage(view.state) || view.state.field(imageSourceHeld, false)) return;
    view.dispatch({ effects: holdImageSource.of(true) });
  });
  view.contentDOM.addEventListener("blur", onBlur);
  return { destroy: () => view.contentDOM.removeEventListener("blur", onBlur) };
});

// 选中整张图片后点图片外面要退出选中，和点外面关闭弹窗的习惯一致。
// 正文两侧的留白不属于 contentDOM，CodeMirror 收不到这次按下，焦点还会跑到滚动容器上，
// 图片就一直选着，这里直接把光标放到点击位置。图片旁边的空白由图片部件自己处理（见 selectImage），
// 正文里的文字（包括展开的源码）照常交给 CodeMirror，点源码就是在源码里放光标。
function placeCursorAt(event: MouseEvent, view: CodeMirrorView) {
  const pos = view.posAtCoords({ x: event.clientX, y: event.clientY }, false);
  view.dispatch({ selection: EditorSelection.cursor(pos), userEvent: "select.pointer" });
}
// 源码展开时点在源码末尾（右括号后面或这一行右边的空白），光标落在图片的结束位置。
// 平时光标停在图片前后不展开源码，这里是在源码里点的，应该接着显示，记下这个位置。
const keepImageSource = StateEffect.define<number>();
const imageSourceKeptAt = StateField.define<number | null>({
  create: () => null,
  update(kept, transaction) {
    for (const effect of transaction.effects) if (effect.is(keepImageSource)) return effect.value;
    return transaction.selection || transaction.docChanged ? null : kept;
  },
});
const keepSourceOnEndClick = EditorView.domEventHandlers({
  mousedown(event, view) {
    if (event.button !== 0 || event.shiftKey || event.altKey || event.metaKey || event.ctrlKey || event.detail > 1) return false;
    const target = event.target as Element | null;
    if (view.state.facet(EditorState.readOnly) || !target?.closest?.(".cm-markra-image-source-line") || target.closest(".markra-image-node")) return false;
    const pos = view.posAtCoords({ x: event.clientX, y: event.clientY }, false);
    let node: SyntaxNode | null = syntaxTree(view.state).resolveInner(pos, -1);
    while (node && node.name !== "Image") node = node.parent;
    if (!node || node.to !== pos) return false;
    event.preventDefault();
    view.focus();
    view.dispatch({ selection: EditorSelection.cursor(pos), effects: keepImageSource.of(pos), userEvent: "select.pointer" });
    return true;
  },
});

const releaseImageOnMarginClick = ViewPlugin.define(view => {
  const onMarginDown = (event: MouseEvent) => {
    if (event.button !== 0 || event.shiftKey || event.altKey || event.metaKey || event.ctrlKey) return;
    if (view.contentDOM.contains(event.target as Node) || view.state.facet(EditorState.readOnly) || !selectionIsSingleImage(view.state)) return;
    event.preventDefault();
    view.focus();
    placeCursorAt(event, view);
  };
  view.scrollDOM.addEventListener("mousedown", onMarginDown);
  return { destroy: () => view.scrollDOM.removeEventListener("mousedown", onMarginDown) };
});

const imageSelectionAttributes = EditorView.editorAttributes.compute(
  ["selection", "doc"],
  (state): Record<string, string> =>
    selectionIsSingleImage(state) ? { "data-markra-image-selected": "true" } : {},
);

const imageTheme = EditorView.baseTheme({
  '&:not(.cm-focused)[data-markra-image-selected="true"] .cm-selectionBackground': {
    display: "none",
  },
  ".cm-markra-image-source": {
    color: "var(--muted, #888)",
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
    fontSize: "0.9em",
  },
  ".cm-markra-image-source-icon": {
    display: "inline-block",
    width: "1em",
    height: "1em",
    marginInlineEnd: "0.3em",
    verticalAlign: "-0.12em",
    color: "var(--muted, #888)",
  },
  ".cm-markra-image-source-line .markra-image-node": {
    display: "block",
    marginTop: "0.4em",
  },
  ".cm-markra-image": {
    borderRadius: "0.35em",
    display: "inline-block",
    maxHeight: "32rem",
    maxWidth: "100%",
    objectFit: "contain",
    verticalAlign: "middle",
  },
});

function imageDetails(
  state: EditorState,
  node: MarkraSyntaxNode,
): ImageDetails | null {
  const marks = node.getChildren("LinkMark");
  const url = markdownLinkDestinationUrlNode(node);
  const openingLabel = marks[0];
  const closingLabel = marks[1];
  if (!url || !openingLabel || !closingLabel) return null;

  const title = node.getChild("LinkTitle");
  return {
    alt: unescapeMarkdown(
      state.sliceDoc(openingLabel.to, closingLabel.from),
    ),
    label: { from: openingLabel.to, to: closingLabel.from },
    markdown: state.sliceDoc(node.from, node.to),
    source: unescapeMarkdown(state.sliceDoc(url.from, url.to).trim()),
    title: title
      ? unquoteMarkdownTitle(state.sliceDoc(title.from, title.to).trim())
      : "",
  };
}

export function resolveSafeImageSource(source: string) {
  const candidate = source.trim();
  if (!candidate) return null;
  if (safeDataImage.test(candidate)) return candidate;

  const matchedScheme = scheme.exec(candidate)?.[1]?.toLocaleLowerCase();
  if (!matchedScheme) return candidate;
  return matchedScheme === "http" ||
    matchedScheme === "https" ||
    matchedScheme === "blob"
    ? candidate
    : null;
}

const imageWidgetDomState = new WeakMap<HTMLElement, ImageWidgetDomState>();
const imageWidgetDomRecords = new WeakMap<
  CodeMirrorView,
  Set<ImageWidgetDomRecord>
>();

type ImageSize = "small" | "fit" | "cover";

function standaloneImage(widget: ImageWidget) {
  const { state } = widget.view;
  const line = state.doc.lineAt(widget.from);
  const { label } = widget.details;
  if (!label || line.text.trim() !== widget.details.markdown) return null;
  const suffix = markdownImageSizeSuffix.exec(state.sliceDoc(label.from, label.to));
  return {
    line,
    size: (suffix?.[1].toLowerCase() ?? "fit") as ImageSize,
    sizeFrom: label.to - (suffix?.[0].length ?? 0),
    sizeTo: label.to,
  };
}

export function imageMenuTarget(target: Element) {
  const root = target.closest(".markra-image-frame")?.parentElement;
  const state = root && imageWidgetDomState.get(root);
  const image = state && standaloneImage(state.widget);
  return image && {
    ...image,
    source: state.widget.details.source,
    openPreview: () => state.viewerButton.click(),
  };
}

/** 笔记里能显示的全部图片，按出现顺序，查看器用它前后切换。 */
function noteImages(view: CodeMirrorView, resolver: ImagePreviewPluginOptions["resolveSource"]) {
  const items: (MediaViewerGallery["items"][number] & { from: number })[] = [];
  const tree = ensureSyntaxTree(view.state, view.state.doc.length, 200) ?? syntaxTree(view.state);
  tree.iterate({
    enter(node) {
      if (node.name !== "Image") return;
      const details = imageDetails(view.state, node.node as MarkraSyntaxNode);
      const source = details && resolveImageSource(view, details, resolver);
      if (details && source) {
        items.push({ alt: details.alt.replace(markdownImageSizeSuffix, ""), from: node.from, source, original: details.source, title: details.title });
      }
      return false;
    },
  });
  return items;
}

function updateImageElement(image: HTMLImageElement, widget: ImageWidget) {
  const sized = standaloneImage(widget);
  const alt = sized && sized.sizeFrom !== sized.sizeTo
    ? unescapeMarkdown(widget.view.state.sliceDoc(widget.details.label!.from, sized.sizeFrom))
    : widget.details.alt;
  if (image.alt !== alt) image.alt = alt;
  if (sized) image.dataset.imageSize = sized.size;
  else delete image.dataset.imageSize;
  if (image.className !== widget.className) image.className = widget.className;
  if (widget.details.title) {
    if (image.title !== widget.details.title) image.title = widget.details.title;
  } else if (image.hasAttribute("title")) {
    image.removeAttribute("title");
  }
}

function imageWidgetDomKey(widget: ImageWidget) {
  return [
    widget.className,
    widget.details.markdown,
    widget.readOnly ? "readonly" : "editable",
    widget.source,
  ].join("\u0000");
}

function claimImageElement(root: HTMLElement, widget: ImageWidget) {
  let records = imageWidgetDomRecords.get(widget.view);
  if (!records) {
    records = new Set();
    imageWidgetDomRecords.set(widget.view, records);
  }

  const key = imageWidgetDomKey(widget);
  const composing =
    widget.view.composing ||
    widget.view.dom.dataset.markraComposing === "true";
  let record: ImageWidgetDomRecord | undefined;
  if (composing) {
    record = [...records]
      .filter((candidate) => !candidate.claimed && candidate.key === key)
      .sort(
        (left, right) =>
          Math.abs(left.from - widget.from) -
          Math.abs(right.from - widget.from),
      )[0];
  }

  if (!record) {
    record = {
      claimed: false,
      from: widget.from,
      image: root.ownerDocument.createElement("img"),
      key,
      root,
    };
    records.add(record);
  }

  const claimedRecord = record;
  claimedRecord.claimed = true;
  claimedRecord.from = widget.from;
  claimedRecord.root = root;
  queueMicrotask(() => {
    claimedRecord.claimed = false;
  });
  return claimedRecord;
}

// 选中时由样式画出选中色和描边。
function markImageSelected(root: HTMLElement, selected: boolean) {
  root.classList.toggle("markra-image-node-selected", selected);
}

class ImageSourceIconWidget extends WidgetType {
  eq() {
    return true;
  }

  toDOM(view: CodeMirrorView) {
    return createLucideIcon(view.dom.ownerDocument, ImageIcon, "cm-markra-image-source-icon") as unknown as HTMLElement;
  }
}

// 和 Typora 一样：整张图片被选中，或光标、选区落在 ![…](…) 里面时，
// 在图片上方露出源码供直接修改。光标停在图片前后不算，免得上下移动时行高来回跳。
function imageSourceRevealed(view: CodeMirrorView, state: EditorState, from: number, to: number) {
  if (!view.hasFocus || state.facet(EditorState.readOnly)) return false;
  const held = state.field(imageSourceHeld, false);
  const kept = state.field(imageSourceKeptAt, false);
  return state.selection.ranges.some((range) =>
    range.empty
      ? range.head > from && range.head < to || range.head === to && kept === to
      : !held && range.from >= from && range.to <= to,
  );
}

// 选区落在哪张图片的源码里。预览只在光标移动时重建，选中图片 A 再点图片 B
// 是从一段选区换到另一段选区，靠这个值变化来触发重建，B 的源码才会展开。
export function imageSelectionKey(state: EditorState) {
  const keys: string[] = [];
  for (const range of state.selection.ranges) {
    if (range.empty) continue;
    for (let node: SyntaxNode | null = syntaxTree(state).resolveInner(range.from, 1); node; node = node.parent) {
      if (node.name !== "Image") continue;
      if (node.from <= range.from && node.to >= range.to) keys.push(`${node.from}:${node.to}`);
      break;
    }
  }
  // 回到窗口后再点一下同一张图片，选区没变，但源码要展开，所以把暂不展开的标记也算进去。
  const kept = state.field(imageSourceKeptAt, false);
  return keys.join(",") + (state.field(imageSourceHeld, false) ? "|held" : "") + (kept != null ? `|kept:${kept}` : "");
}

class ImageWidget extends WidgetType {
  constructor(
    readonly className: string,
    readonly details: ImageDetails,
    readonly from: number,
    readonly readOnly: boolean,
    readonly resolver: ImagePreviewPluginOptions["resolveSource"],
    readonly mountImage: ImagePreviewPluginOptions["mountImage"],
    readonly selected: boolean,
    readonly source: string,
    readonly to: number,
    readonly view: CodeMirrorView,
  ) {
    super();
  }

  eq(other: ImageWidget) {
    return (
      this.className === other.className &&
      this.details.markdown === other.details.markdown &&
      this.from === other.from &&
      this.readOnly === other.readOnly &&
      this.selected === other.selected &&
      this.source === other.source &&
      this.to === other.to
    );
  }

  ignoreEvent(event: Event) {
    return event.type !== "contextmenu";
  }

  private setSource(image: HTMLImageElement, frame: HTMLElement) {
    const clean = this.mountImage?.(image, frame, this.source, this.details.source);
    if (!clean && image.getAttribute("src") !== this.source) image.src = this.source;
    return clean;
  }

  toDOM(view: CodeMirrorView) {
    const root = view.dom.ownerDocument.createElement("span");
    const frame = view.dom.ownerDocument.createElement("span");
    const viewerButton = view.dom.ownerDocument.createElement("button");
    const imageRecord = claimImageElement(root, this);
    const { image } = imageRecord;
    root.className = "markra-image-node";
    root.contentEditable = "false";
    root.draggable = false;
    frame.className = "markra-image-frame";
    viewerButton.type = "button";
    viewerButton.className = "markra-image-viewer-button";
    viewerButton.ariaLabel = "Enlarge image";
    viewerButton.title = "Enlarge image";
    viewerButton.append(createMediaViewerEnlargeIcon(
      view.dom.ownerDocument,
      "markra-image-viewer-icon",
    ));
    image.decoding = "async";
    image.draggable = false;
    image.loading = "lazy";
    updateImageElement(image, this);
    frame.append(image, viewerButton);
    root.append(frame);

    let press: { pointerId: number; x: number; y: number; timer: number } | undefined;
    let held = false;
    const cancelPress = () => {
      if (press) window.clearTimeout(press.timer);
      press = undefined;
    };
    const state: ImageWidgetDomState = {
      cancelPress,
      frame,
      image,
      imageRecord,
      cleanImage: this.setSource(image, frame),
      mediaViewer: null,
      onViewKeyDown: (event: KeyboardEvent) => {
        const current = imageWidgetDomState.get(root);
        if (
          !current?.widget.selected ||
          event.altKey ||
          event.ctrlKey ||
          event.metaKey ||
          event.shiftKey
        ) {
          return;
        }

        // 与访达一致：选中的正好是这张图片时，按空格打开查看。
        if (event.key === " ") {
          const selection = view.state.selection.main;
          if (event.isComposing || selection.from !== current.widget.from || selection.to !== current.widget.to) return;
          openImageViewer(event);
          return;
        }

        if (event.key === "Enter") {
          event.preventDefault();
          const imageEnd = Math.min(current.widget.to, view.state.doc.length);
          const hasFollowingLineBreak =
            view.state.sliceDoc(imageEnd, imageEnd + 1) === "\n";
          view.dispatch({
            changes: hasFollowingLineBreak
              ? undefined
              : { from: imageEnd, insert: "\n" },
            selection: EditorSelection.cursor(imageEnd + 1),
            userEvent: "input",
          });
          view.focus();
          return;
        }

        if (event.key !== "Backspace" && event.key !== "Delete") return;
        event.preventDefault();
        const from = Math.min(current.widget.from, view.state.doc.length);
        const to = Math.min(current.widget.to, view.state.doc.length);
        view.dispatch({
          changes: { from, to },
          selection: EditorSelection.cursor(from),
          userEvent: "input.delete",
        });
        view.focus();
      },
      viewerButton,
      widget: this,
    };
    imageWidgetDomState.set(root, state);

    const touchDevice = view.dom.ownerDocument.documentElement.hasAttribute("data-mobile");
    const selectImage = (event: MouseEvent) => {
      if (event.button !== 0 || event.ctrlKey) return;
      // 源码展开时图片节点是整行宽的块，点图片右边的空白也会落到这里，当作点了图片外面。
      if (!touchDevice && !frame.contains(event.target as Node)) {
        if (event.type !== "mousedown" || state.widget.readOnly) return;
        event.preventDefault();
        view.focus();
        placeCursorAt(event, view);
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      if (held || state.widget.readOnly) return;
      // 手机上点一下直接打开；桌面单击选中整张图片，双击打开。
      if (touchDevice) {
        if (event.type === "click") openImageViewer(event);
        return;
      }
      if (event.type !== "mousedown") return;
      view.focus();
      const from = Math.min(state.widget.from, view.state.doc.length);
      const to = Math.min(state.widget.to, view.state.doc.length);
      view.dispatch({ selection: EditorSelection.range(from, to), userEvent: "select.pointer" });
    };
    const openImageViewer = (event: Event) => {
      event.preventDefault();
      event.stopPropagation();
      state.mediaViewer?.close({ restoreFocus: false });
      const items = noteImages(view, state.widget.resolver);
      const index = items.findIndex(item => item.from === state.widget.from);
      state.mediaViewer = openMediaViewer({
        gallery: index >= 0 ? { index, items, labels: { next: "下一张", previous: "上一张" } } : undefined,
        labels: {
          close: "关闭",
          dialog: "查看图片",
          enterFullscreen: "全屏",
          exitFullscreen: "退出全屏",
          reset: "还原大小",
          viewport: "图片",
          zoomIn: "放大",
          zoomOut: "缩小",
        },
        media: image,
        mountImage: state.widget.mountImage,
        mount: view.dom.closest(".markdown-paper") ?? view.dom.ownerDocument.body,
        // 关闭后回到正文，图片仍保持选中。
        restoreFocus: view.contentDOM,
      });
    };
    if (touchDevice) {
      root.addEventListener("pointerdown", event => {
        cancelPress();
        held = false;
        if (event.pointerType !== "touch" || !event.isPrimary || event.target !== image || !standaloneImage(state.widget)) return;
        const { pointerId, clientX: x, clientY: y } = event;
        const timer = window.setTimeout(() => {
          press = undefined;
          if (!image.isConnected || view.compositionStarted) return;
          held = true;
          image.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: x, clientY: y }));
        }, 450);
        press = { pointerId, x, y, timer };
      });
      root.addEventListener("pointermove", event => {
        if (press?.pointerId === event.pointerId && Math.hypot(event.clientX - press.x, event.clientY - press.y) > 10) cancelPress();
      });
      root.addEventListener("pointerup", cancelPress);
      root.addEventListener("pointercancel", cancelPress);
      root.addEventListener("contextmenu", event => {
        if (!event.isTrusted) return;
        cancelPress();
        if (held) { event.preventDefault(); event.stopPropagation(); }
      });
    }
    root.addEventListener("mousedown", selectImage);
    root.addEventListener("click", selectImage);
    image.addEventListener("dblclick", openImageViewer);
    viewerButton.addEventListener("mousedown", (event) => {
      event.stopPropagation();
    });
    viewerButton.addEventListener("click", openImageViewer);
    view.dom.addEventListener("keydown", state.onViewKeyDown, true);
    markImageSelected(root, this.selected);
    return root;
  }

  updateDOM(dom: HTMLElement) {
    const state = imageWidgetDomState.get(dom);
    if (!state) return false;
    if (state.widget.source !== this.source) {
      state.mediaViewer?.close({ restoreFocus: false });
      state.mediaViewer = null;
      state.cleanImage?.();
      state.cleanImage = this.setSource(state.image, state.frame);
    }
    state.widget = this;
    state.imageRecord.from = this.from;
    state.imageRecord.key = imageWidgetDomKey(this);
    state.imageRecord.root = dom;
    updateImageElement(state.image, this);
    markImageSelected(dom, this.selected);
    return true;
  }

  destroy(dom: HTMLElement) {
    const state = imageWidgetDomState.get(dom);
    if (!state) return;
    state.cancelPress();
    state.cleanImage?.();
    state.widget.view.dom.removeEventListener(
      "keydown",
      state.onViewKeyDown,
      true,
    );
    state.mediaViewer?.close({ restoreFocus: false });
    if (state.imageRecord.root === dom) {
      const { view } = state.widget;
      const releaseRecord = () => {
        if (state.imageRecord.root !== dom) return;
        const records = imageWidgetDomRecords.get(view);
        records?.delete(state.imageRecord);
        if (records?.size === 0) imageWidgetDomRecords.delete(view);
      };
      if (
        view.composing ||
        view.dom.dataset.markraComposing === "true"
      ) {
        // CodeMirror destroys the old content tile before constructing its
        // IME replacement. Keep the decoded image available for that same
        // synchronous reconciliation, then release it if no replacement came.
        queueMicrotask(releaseRecord);
      } else {
        releaseRecord();
      }
    }
    imageWidgetDomState.delete(dom);
  }
}

function resolveImageSource(
  view: CodeMirrorView,
  details: ImageDetails,
  resolver: ImagePreviewPluginOptions["resolveSource"],
) {
  const sourceContext: MarkraImageSourceContext = {
    ...details,
    state: view.state,
    view,
  };
  if (!resolver) return resolveSafeImageSource(details.source);

  try {
    return resolver(sourceContext);
  } catch {
    return null;
  }
}

export function imagePreviewPlugin(options: ImagePreviewPluginOptions = {}) {
  const customClassName = options.className?.trim();
  const className = customClassName
    ? `cm-markra-image ${customClassName}`
    : "cm-markra-image";

  return defineMarkraPlugin({
    id: "markra.image-preview",
    extension: [
      markraRenderer({
        id: "markra.image-preview",
        nodeNames: ["Image"],
        render(context) {
          const startLine = context.state.doc.lineAt(context.node.from).number;
          const endLine = context.state.doc.lineAt(context.node.to).number;
          if (startLine !== endLine) return true;

          const details = imageDetails(context.state, context.node);
          if (!details) return true;
          // 只有选区把整张图片包进去时才算选中；光标停在图片前后不算。
          const selection = context.state.selection.main;
          const selected = !selection.empty && selection.from <= context.node.from && selection.to >= context.node.to;
          const source = resolveImageSource(
            context.view,
            details,
            options.resolveSource,
          );
          if (!source) return true;
          const line = context.state.doc.lineAt(context.node.from);
          const standalone = line.text.trim() === details.markdown;
          const revealed = imageSourceRevealed(
            context.view,
            context.state,
            context.node.from,
            context.node.to,
          );
          if (standalone) {
            context.add(
              Decoration.line({
                class: revealed
                  ? "cm-markra-image-line cm-markra-image-source-line"
                  : "cm-markra-image-line",
              }).range(line.from),
            );
          }
          const widget = new ImageWidget(
            className,
            details,
            context.node.from,
            context.state.facet(EditorState.readOnly),
            options.resolveSource,
            options.mountImage,
            selected,
            source,
            context.node.to,
            context.view,
          );
          if (revealed) {
            context.add(
              Decoration.widget({ widget: new ImageSourceIconWidget(), side: -1 }).range(context.node.from),
            );
            context.add(
              Decoration.mark({ class: "cm-markra-image-source" }).range(context.node.from, context.node.to),
            );
            context.add(Decoration.widget({ widget, side: 1 }).range(context.node.to));
            return false;
          }
          context.add(
            Decoration.replace({
              widget,
            }).range(context.node.from, context.node.to),
          );
          return false;
        },
      }),
      imageSelectionAttributes,
      imageSourceHeld,
      holdImageSourceOnBlur,
      imageSourceKeptAt,
      keepSourceOnEndClick,
      releaseImageOnMarginClick,
      imageTheme,
    ],
  });
}
