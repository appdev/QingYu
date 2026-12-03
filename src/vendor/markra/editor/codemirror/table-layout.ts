import type { EditorView } from "@codemirror/view";
import { activeTableCell, revealTableCellHorizontally } from "./table-selection.ts";

export function tableColumnWidths(text: readonly number[], available: number, fontSize: number, fill = false) {
  const insets = 2 * Math.max(8, Math.round(fontSize * 0.6));
  const maximum = Math.max(280, 280 * fontSize / 17);
  const sum = (widths: readonly number[]) => widths.reduce((total, width) => total + width, 0);
  const full = text.map(width => Math.max(width + insets + 8, 64));
  let natural = full.map(width => Math.min(width, maximum));
  let total = sum(natural);
  // 单列上限只是不让长列挤掉别的列。行里还有空位时，先还给被上限截断的列，
  // 不然宽窗口下长列一直是省略号，旁边却空着一大块。
  const clipped = sum(full) - total;
  if (clipped > 0 && total < available) {
    const grow = Math.min(clipped, available - total);
    natural = natural.map((width, index) => width + (full[index]! - width) * grow / clipped);
    total += grow;
  }
  if (total < available && (fill || total >= available * 0.7)) return natural.map(width => width * available / total);
  if (total <= available) return natural;

  const tight = text.map((width, index) => Math.min(Math.max(width + insets, 44), natural[index]!));
  const least = sum(tight);
  const squeeze = (from: readonly number[], to: readonly number[], fromTotal: number, toTotal: number) =>
    from.map((width, index) => width - (width - to[index]!) * (fromTotal - available) / (fromTotal - toTotal));
  if (least < available) return squeeze(natural, tight, total, least);

  // 单行都放不下了，就继续压窄、让单元格换行，每列至少留两个字宽。
  // 连这个都放不下时才横向滚动。
  const floor = tight.map(width => Math.min(width, Math.max(44, insets + fontSize * 2)));
  const smallest = sum(floor);
  if (smallest >= available) return floor;
  return squeeze(tight, floor, least, smallest);
}

const measuringCanvases = new WeakMap<Document, CanvasRenderingContext2D>();
export const tableDisplayChanged = "markra-table-display-changed";

// 撤销、重绘时表格控件会整个重建。先套用上次量好的列宽，
// 避免首帧按自动宽度画出来、下一帧再跳到实测宽度造成闪烁。
const recentColumnWidths = new Map<string, number[]>();
const recentColumnWidthLimit = 64;

function tableWidthKey(table: HTMLTableElement, fill: boolean) {
  return `${fill ? 1 : 0}\u0000${Array.from(table.rows, row => Array.from(row.cells, cell => cell.textContent ?? "").join("\u0001")).join("\u0002")}`;
}

function applyColumnWidths(columns: HTMLTableColElement, table: HTMLTableElement, widths: readonly number[]) {
  widths.forEach((width, index) => { (columns.children[index] as HTMLElement | undefined)?.style.setProperty("width", `${width}px`); });
  table.style.width = `${widths.reduce((total, width) => total + width, 0)}px`;
  table.dataset.measuredColumns = "true";
}

export function layoutTableColumns(view: EditorView, wrapper: HTMLElement, scroller: HTMLElement, table: HTMLTableElement, fill = false) {
  const document = wrapper.ownerDocument;
  const window = document.defaultView;
  if (!window?.ResizeObserver) return;
  const columns = document.createElement("colgroup");
  for (const _cell of table.rows[0]?.cells ?? []) columns.append(document.createElement("col"));
  table.prepend(columns);
  let active = true, font = "", longest: number[] = [], previousWidth = 0;
  const widthKey = tableWidthKey(table, fill);
  const cached = recentColumnWidths.get(widthKey);
  if (cached?.length === columns.childElementCount) applyColumnWidths(columns, table, cached);

  function overflow() {
    scroller.toggleAttribute("data-overflow-left", scroller.scrollLeft > 1);
    scroller.toggleAttribute("data-overflow-right", scroller.scrollWidth - scroller.clientWidth - scroller.scrollLeft > 1);
  }

  function measure() {
    if (!active || !wrapper.isConnected || !window) return;
    view.requestMeasure({
      key: table,
      read() {
        const line = wrapper.closest<HTMLElement>(".cm-line");
        if (!line) return;
        const lineStyle = window.getComputedStyle(line);
        const padding = window.getComputedStyle(wrapper);
        const available = line.clientWidth - parseFloat(lineStyle.paddingLeft) - parseFloat(lineStyle.paddingRight)
          - parseFloat(padding.paddingLeft) - parseFloat(padding.paddingRight) - 2;
        if (available <= 0) return;
        const style = window.getComputedStyle(table);
        const nextFont = `${style.fontSize} ${style.fontFamily}`;
        if (nextFont !== font) {
          const canvas = measuringCanvases.get(document) ?? document.createElement("canvas").getContext("2d");
          if (!canvas) return;
          measuringCanvases.set(document, canvas);
          canvas.font = nextFont;
          const digits = Array.from({ length: 10 }, (_, digit) => canvas.measureText(String(digit)).width);
          const tabular = Math.max(...digits);
          longest = Array.from(columns.children, () => 0);
          for (const row of table.rows) for (const cell of row.cells) {
            const label = cell.textContent ?? "";
            const digitRoom = [...label.matchAll(/[0-9]/gu)].reduce((extra, [digit]) => extra + tabular - digits[Number(digit)]!, 0);
            const rule = cell.cellIndex < columns.childElementCount - 1 ? 1 : 0;
            const width = Math.ceil(canvas.measureText(label).width + digitRoom) + rule;
            longest[cell.cellIndex] = Math.max(longest[cell.cellIndex] ?? 0, width);
          }
          font = nextFont;
          previousWidth = 0;
        }
        if (available !== previousWidth) {
          previousWidth = available;
          return tableColumnWidths(longest, available, parseFloat(style.fontSize), fill);
        }
      },
      write(widths) {
        if (!active || !widths?.length) return;
        applyColumnWidths(columns, table, widths);
        recentColumnWidths.delete(widthKey);
        recentColumnWidths.set(widthKey, widths);
        if (recentColumnWidths.size > recentColumnWidthLimit) recentColumnWidths.delete(recentColumnWidths.keys().next().value!);
      },
    });
  }

  const size = new window.ResizeObserver(() => {
    const cell = table.contains(document.activeElement) ? activeTableCell(table) : null;
    // A new table widget gets its measured widths after the editing cell has regained focus.
    if (cell) revealTableCellHorizontally(cell);
    overflow();
    measure();
  });
  const fonts = new window.MutationObserver(measure);
  const refreshText = () => { font = ""; measure(); };
  queueMicrotask(() => {
    if (!active || !wrapper.isConnected) return;
    size.observe(wrapper.closest(".cm-line") ?? view.contentDOM);
    size.observe(table);
    fonts.observe(document.documentElement, { attributes: true, attributeFilter: ["style"] });
    measure();
  });
  scroller.addEventListener("scroll", overflow, { passive: true });
  table.addEventListener(tableDisplayChanged, refreshText);
  return () => {
    active = false;
    size.disconnect();
    fonts.disconnect();
    scroller.removeEventListener("scroll", overflow);
    table.removeEventListener(tableDisplayChanged, refreshText);
  };
}
