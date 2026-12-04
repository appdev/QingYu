import './note-gallery.css';
import { cachedNotePreview, type NotePreview, type PreviewBlock, type PreviewSpan } from './card-preview';
import { canAnimate, springEasing } from './motion';
import type { Note, Notebook } from './notebook';

// 笔记列表的画廊显示：分组标题和卡片排成一行行，只挂可见的几行，几千篇笔记时 DOM 里的卡片数也基本不变。
// 数据、分组、选择、菜单都由 sidebar.ts 提供，这里只管摆放和画卡片。

export type GalleryGroup = { label: string; notes: Note[] };
export type GalleryTier = 'phone' | 'tablet' | 'desktop';
export type GalleryMetrics = {
  columns: number; inset: number; gap: number; cardWidth: number; thumbHeight: number;
  cardHeight: number; rowHeight: number; headerHeight: number;
};
export type GalleryRow =
  | { kind: 'header'; label: string; top: number; height: number }
  | { kind: 'cards'; notes: Note[]; top: number; height: number; first: number };

/** 与弹出菜单相同的三档：手机小于 780px，平板 780–900px，桌面 901px 起。 */
export function galleryTier(viewportWidth: number): GalleryTier {
  return viewportWidth < 780 ? 'phone' : viewportWidth <= 900 ? 'tablet' : 'desktop';
}

// 照系统备忘录：平板和桌面的卡片宽度、卡片间距、左边距都固定，左边距和间距一样大；
// 窗口变宽只多放一列，放不下的余量留在右边，靠左排，侧栏收起、展开时卡片不放大缩小。
// 手机上两列平分屏幕宽度（card 为 0）。
const tiers: Record<GalleryTier, { gap: number; card: number; minCard: number; rowGap: number; header: number; title: number; meta: number }> = {
  phone: { gap: 12, card: 0, minCard: 140, rowGap: 22, header: 46, title: 20, meta: 18 },
  tablet: { gap: 16, card: 182, minCard: 170, rowGap: 26, header: 48, title: 18, meta: 16 },
  desktop: { gap: 16, card: 182, minCard: 170, rowGap: 26, header: 48, title: 18, meta: 16 },
};
/** 缩略图和标题之间的空隙。 */
const TITLE_GAP = 10;
/** 缩略图按 4:3 左右的比例，与系统备忘录的画廊一致。 */
const THUMB_RATIO = 0.74;

/** edge：画廊外面（笔记列表）已有的左右内边距，左边距算上它正好等于卡片间距。 */
export function galleryMetrics(width: number, tier: GalleryTier, showFolder: boolean, edge = 0): GalleryMetrics {
  const spec = tiers[tier];
  const inset = spec.card ? Math.max(0, spec.gap - edge) : 0;
  const inner = Math.max(0, width - inset * 2);
  const columns = Math.max(2, Math.floor((inner + spec.gap) / ((spec.card || spec.minCard) + spec.gap)));
  // 窄到放不下两张固定宽度的卡片时才缩窄，平分剩下的宽度。
  const fill = Math.max(60, Math.floor((inner - spec.gap * (columns - 1)) / columns));
  const cardWidth = spec.card ? Math.min(spec.card, fill) : fill;
  const thumbHeight = Math.round(cardWidth * THUMB_RATIO);
  // 文字区：标题一行、日期一行，聚合视图里再加一行所在文件夹。
  const text = TITLE_GAP + spec.title + 2 + spec.meta + (showFolder ? 2 + spec.meta : 0);
  const cardHeight = thumbHeight + text;
  return { columns, inset, gap: spec.gap, cardWidth, thumbHeight, cardHeight, rowHeight: cardHeight + spec.rowGap, headerHeight: spec.header };
}

/** 分组展开成标题行和卡片行，每行记下自己的纵向位置，滚动时二分查找。 */
export function buildGalleryRows(groups: GalleryGroup[], metrics: GalleryMetrics) {
  const rows: GalleryRow[] = [];
  let top = 0, first = 0;
  for (const { label, notes } of groups) {
    if (label) {
      rows.push({ kind: 'header', label, top, height: metrics.headerHeight });
      top += metrics.headerHeight;
    }
    for (let index = 0; index < notes.length; index += metrics.columns) {
      rows.push({ kind: 'cards', notes: notes.slice(index, index + metrics.columns), top, height: metrics.rowHeight, first });
      top += metrics.rowHeight;
      first += Math.min(metrics.columns, notes.length - index);
    }
  }
  return { rows, height: top };
}

/** 第一个底边落在 y 下方的行。 */
export function rowIndexAt(rows: GalleryRow[], y: number) {
  let low = 0, high = rows.length - 1, found = rows.length;
  while (low <= high) {
    const middle = (low + high) >> 1;
    if (rows[middle].top + rows[middle].height > y) { found = middle; high = middle - 1; }
    else low = middle + 1;
  }
  return found;
}

export type GalleryKey = 'ArrowLeft' | 'ArrowRight' | 'ArrowUp' | 'ArrowDown' | 'Home' | 'End';

/** 方向键在网格里移动：左右在整个序列里前后移，上下跳到上一行、下一行的同一列，不够时落到那一行最后一张。 */
export function galleryNeighbor(rows: GalleryRow[], id: string, key: GalleryKey): string | undefined {
  const cardRows = rows.filter((row): row is Extract<GalleryRow, { kind: 'cards' }> => row.kind === 'cards');
  const flat = cardRows.flatMap(row => row.notes);
  if (!flat.length) return;
  if (key === 'Home') return flat[0].id;
  if (key === 'End') return flat.at(-1)!.id;
  const rowIndex = cardRows.findIndex(row => row.notes.some(note => note.id === id));
  if (rowIndex < 0) return flat[0].id;
  const column = cardRows[rowIndex].notes.findIndex(note => note.id === id);
  const index = cardRows[rowIndex].first + column;
  if (key === 'ArrowLeft') return flat[Math.max(0, index - 1)].id;
  if (key === 'ArrowRight') return flat[Math.min(flat.length - 1, index + 1)].id;
  const target = cardRows[rowIndex + (key === 'ArrowDown' ? 1 : -1)];
  if (!target) return id;
  return target.notes[Math.min(column, target.notes.length - 1)].id;
}

/** 封面请求的宽度：按卡片实际像素向上取档，档位少，缓存命中率高。 */
export function coverWidth(cardWidth: number, pixelRatio: number) {
  const pixels = cardWidth * pixelRatio;
  return [256, 384, 512, 768].find(step => step >= pixels) ?? 768;
}

type GalleryOptions = {
  mobile: boolean;
  getBook(): Notebook;
  isSelected(id: string): boolean;
  title(note: Note): string;
  date(note: Note): { text: string; full: string; iso: string };
  folderName(note: Note): string;
  imageUrl(note: Note, path: string, width: number): string | undefined;
  mountImage?(note: Note, image: HTMLImageElement, frame: HTMLElement, url: string, path: string): (() => void) | undefined;
  onPress(id: string, event: MouseEvent, pointerType: string): void;
  onOpen(id: string): void;
  onMenu(id: string, event: MouseEvent): void;
  /** 为真时先不按新宽度重排（侧栏正在滑动），结束后调用 release() 一次排好。 */
  holdLayout?(): boolean;
};

const PREVIEW_CACHE = 300;
const PREVIEW_BATCH = 80;
/** 视口上下各多挂两行，快速滚动时不露白。 */
const BUFFER_ROWS = 2;

export function createNoteGallery(list: HTMLElement, options: GalleryOptions) {
  const canvas = document.createElement('div');
  canvas.className = 'note-gallery';
  let groups: GalleryGroup[] = [];
  let showFolder = false;
  let metrics = galleryMetrics(0, 'desktop', false);
  let rows: GalleryRow[] = [];
  let total = 0;
  let laidOutWidth = -1, laidOutTier: GalleryTier | undefined;
  // 分组标题按文字记，列数变了标题换到别的行号时还是同一个元素，才能平移过去。
  const headers = new Map<string, HTMLElement>();
  const cards = new Map<string, HTMLElement>();
  const cleanups = new Map<string, () => void>();
  // 没加载正文的笔记，迷你页从 Rust 按需取，按「id + 修改时间」缓存，修改后自然失效。
  const previews = new Map<string, NotePreview>();
  const queued = new Set<Note>();
  let fetching = false, fetchTimer = 0, previewBook: Notebook | undefined;
  let frame = 0, lastPointer = 'mouse', noteCount = 0;

  const previewKey = (note: Note) => `${note.id}\n${note.updatedAt}`;
  function previewOf(note: Note): NotePreview | undefined {
    if (note.sourceLoaded !== false) return cachedNotePreview(note);
    const key = previewKey(note);
    const hit = previews.get(key);
    if (hit) { previews.delete(key); previews.set(key, hit); return hit; }
    queued.add(note);
    scheduleFetch();
  }
  function scheduleFetch() {
    if (fetching || fetchTimer || !queued.size) return;
    const idle = (window as Window & { requestIdleCallback?: (run: () => void, options?: { timeout: number }) => number }).requestIdleCallback;
    const run = () => { fetchTimer = 0; void fetchPreviews(); };
    fetchTimer = idle ? idle(run, { timeout: 200 }) : window.setTimeout(run, 50);
  }
  async function fetchPreviews() {
    const book = options.getBook();
    if (previewBook !== book) { previews.clear(); previewBook = book; }
    // 只取还挂在画面上的，划走的不要了。
    const batch = [...queued].filter(note => cards.has(note.id)).slice(0, PREVIEW_BATCH);
    queued.clear();
    if (!batch.length) return;
    fetching = true;
    try {
      const replies = await book.cardPreviews(batch.map(note => note.id));
      if (options.getBook() !== book || !replies) return;
      for (const reply of replies) {
        previews.set(`${reply.id}\n${reply.updatedAt}`, { blocks: reply.blocks, ...(reply.images ? { images: reply.images } : {}) });
      }
      while (previews.size > PREVIEW_CACHE) previews.delete(previews.keys().next().value!);
      update();
    } catch { /* 取不到就一直显示骨架，下次刷新再试。 */ }
    finally { fetching = false; scheduleFetch(); }
  }

  // 列数变了（侧栏收起、展开，窗口拉宽拉窄）时，已经挂着的卡片从旧位置平移到新位置，不瞬间跳过去。
  const moveMotion = springEasing(0.32, 1);
  let reflowed = false;
  function moveTo(element: HTMLElement, transform: string) {
    const from = element.style.transform;
    if (from === transform) return;
    element.style.transform = transform;
    if (!reflowed || !from || !canAnimate(element)) return;
    // 上一次平移还没走完又变了：从现在画面上的位置接着走。
    const running = element.getAnimations();
    const start = running.length ? getComputedStyle(element).transform : from;
    for (const animation of running) animation.cancel();
    element.animate([{ transform: start }, { transform }], moveMotion);
  }
  function layout() {
    const tier = galleryTier(innerWidth);
    const width = canvas.clientWidth;
    const columns = metrics.columns;
    metrics = galleryMetrics(width, tier, showFolder, parseFloat(getComputedStyle(list).paddingLeft) || 0);
    reflowed = laidOutWidth > 0 && metrics.columns !== columns;
    ({ rows, height: total } = buildGalleryRows(groups, metrics));
    laidOutWidth = width; laidOutTier = tier;
    canvas.style.height = `${total}px`;
    canvas.dataset.tier = tier;
    canvas.toggleAttribute('data-show-folder', showFolder);
    canvas.style.setProperty('--gallery-card-width', `${metrics.cardWidth}px`);
    canvas.style.setProperty('--gallery-thumb-height', `${metrics.thumbHeight}px`);
    canvas.style.setProperty('--gallery-card-height', `${metrics.cardHeight}px`);
    canvas.style.setProperty('--gallery-header-height', `${metrics.headerHeight}px`);
    canvas.style.setProperty('--gallery-inset', `${metrics.inset}px`);
  }

  function spanElement(span: PreviewSpan) {
    const element = document.createElement(span.code ? 'code' : 'span');
    element.textContent = span.text;
    if (span.strong) element.classList.add('gp-strong');
    if (span.em) element.classList.add('gp-em');
    if (span.strike) element.classList.add('gp-strike');
    if (span.link) element.classList.add('gp-link');
    return element;
  }
  function blockElement(block: PreviewBlock) {
    const element = document.createElement('div');
    element.className = 'gp-block';
    element.dataset.kind = block.kind;
    if (block.depth) element.style.setProperty('--gp-depth', String(block.depth));
    if (block.kind === 'heading') element.dataset.level = String(Math.min(block.level ?? 1, 4));
    if (block.kind === 'bullet' || block.kind === 'ordered' || block.kind === 'task') {
      const marker = document.createElement('span');
      marker.className = 'gp-marker'; marker.ariaHidden = 'true';
      if (block.kind === 'ordered') marker.textContent = `${block.level ?? 1}.`;
      if (block.kind === 'task') marker.toggleAttribute('data-checked', Boolean(block.checked));
      element.append(marker);
    }
    const text = document.createElement('span');
    text.className = 'gp-text';
    for (const span of block.spans ?? []) text.append(spanElement(span));
    element.append(text);
    return element;
  }
  function miniPage(preview: NotePreview) {
    const page = document.createElement('div');
    page.className = 'gallery-page'; page.ariaHidden = 'true';
    for (const block of preview.blocks) page.append(blockElement(block));
    return page;
  }

  function fillThumb(card: HTMLElement, note: Note, preview: NotePreview | undefined) {
    const thumb = card.querySelector<HTMLElement>('.gallery-thumb')!;
    cleanups.get(note.id)?.(); cleanups.delete(note.id);
    thumb.replaceChildren();
    thumb.toggleAttribute('data-loading', !preview);
    if (!preview) return;
    const path = preview.images?.[0];
    const url = path ? options.imageUrl(note, path, coverWidth(metrics.cardWidth, devicePixelRatio || 1)) : undefined;
    if (!path || !url) { thumb.append(miniPage(preview)); return; }
    const image = document.createElement('img');
    image.className = 'gallery-cover'; image.alt = ''; image.decoding = 'async'; image.draggable = false;
    image.onload = () => image.setAttribute('data-ready', '');
    // 封面读不到（格式不支持、文件缺失）时换成文字迷你页，卡片照常显示。
    image.onerror = () => {
      cleanups.get(note.id)?.(); cleanups.delete(note.id);
      if (image.isConnected) image.replaceWith(miniPage(preview));
    };
    thumb.append(image);
    // 同步库里还没下载的附件，占位提示放进缩略图框里。
    const cleanup = options.mountImage?.(note, image, thumb, url, path);
    if (cleanup) cleanups.set(note.id, cleanup);
    else image.src = url;
  }

  function createCard(id: string) {
    const card = document.createElement('button');
    card.type = 'button'; card.className = 'gallery-card'; card.role = 'option';
    card.dataset.noteId = id;
    const thumb = document.createElement('div'); thumb.className = 'gallery-thumb';
    const title = document.createElement('span'); title.className = 'gallery-title';
    const date = document.createElement('span'); date.className = 'gallery-date';
    date.append(document.createElement('time'));
    card.append(thumb, title, date);
    return card;
  }

  function fillCard(card: HTMLElement, note: Note, position: number) {
    const preview = previewOf(note);
    const titleText = options.title(note);
    const date = options.date(note);
    const folder = showFolder ? options.folderName(note) : '';
    const cover = preview?.images?.[0] ?? '';
    const signature = [note.updatedAt, titleText, date.text, folder, preview ? 'p' : '', cover, preview?.blocks.length ?? 0, note.sourceLoaded === false ? '' : note.source.length].join('\u0000');
    card.setAttribute('aria-setsize', String(noteCount));
    card.setAttribute('aria-posinset', String(position + 1));
    card.setAttribute('aria-selected', String(options.isSelected(note.id)));
    if (card.dataset.signature === signature) return;
    card.dataset.signature = signature;
    card.querySelector('.gallery-title')!.textContent = titleText;
    const time = card.querySelector('time')!;
    time.dateTime = date.iso; time.textContent = date.text; time.title = date.full;
    let place = card.querySelector<HTMLElement>('.gallery-folder');
    if (folder) {
      if (!place) {
        place = document.createElement('span'); place.className = 'gallery-folder';
        place.innerHTML = '<svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round" aria-hidden="true"><path d="M2.5 5.5a1.5 1.5 0 0 1 1.5-1.5h3.6l1.8 2h6.6a1.5 1.5 0 0 1 1.5 1.5v7a1.5 1.5 0 0 1-1.5 1.5H4a1.5 1.5 0 0 1-1.5-1.5z"/></svg><span></span>';
        card.append(place);
      }
      place.lastElementChild!.textContent = folder;
    } else place?.remove();
    card.ariaLabel = [titleText, date.text, folder].filter(Boolean).join('，');
    fillThumb(card, note, preview);
  }

  function removeCard(id: string) {
    const card = cards.get(id);
    if (!card) return;
    cleanups.get(id)?.(); cleanups.delete(id);
    // 回收时停掉还没下完的封面，免得白白解码。
    card.querySelector<HTMLImageElement>('img.gallery-cover')?.removeAttribute('src');
    card.remove();
    cards.delete(id);
  }

  function update() {
    frame = 0;
    if (!canvas.isConnected) return;
    if ((canvas.clientWidth !== laidOutWidth || galleryTier(innerWidth) !== laidOutTier) && !options.holdLayout?.()) layout();
    const offset = canvas.offsetTop;
    const top = list.scrollTop - offset;
    const bottom = top + list.clientHeight;
    const start = Math.max(0, rowIndexAt(rows, Math.max(0, top)) - BUFFER_ROWS);
    let end = rowIndexAt(rows, Math.max(0, bottom));
    end = Math.min(rows.length - 1, end + BUFFER_ROWS);
    const keepCards = new Set<string>(), keepHeaders = new Set<string>();
    // 键盘焦点所在的卡片滚出去也留着，焦点才不会掉到页面上。
    const focused = (document.activeElement as HTMLElement | null)?.closest<HTMLElement>('.gallery-card')?.dataset.noteId;
    const place = (row: Extract<GalleryRow, { kind: 'cards' }>) => {
      row.notes.forEach((note, column) => {
        keepCards.add(note.id);
        let card = cards.get(note.id);
        if (!card) { card = createCard(note.id); cards.set(note.id, card); canvas.append(card); }
        const x = metrics.inset + column * (metrics.cardWidth + metrics.gap);
        moveTo(card, `translate(${x}px, ${row.top}px)`);
        fillCard(card, note, row.first + column);
      });
    };
    for (let index = start; index <= end && index >= 0; index++) {
      const row = rows[index];
      if (row.kind === 'header') {
        keepHeaders.add(row.label);
        let header = headers.get(row.label);
        if (!header) { header = document.createElement('h3'); header.className = 'gallery-header'; header.textContent = row.label; headers.set(row.label, header); canvas.append(header); }
        moveTo(header, `translateY(${row.top}px)`);
      } else place(row);
    }
    if (focused && !keepCards.has(focused)) {
      const row = rows.find((entry): entry is Extract<GalleryRow, { kind: 'cards' }> => entry.kind === 'cards' && entry.notes.some(note => note.id === focused));
      if (row) place(row);
    }
    for (const id of [...cards.keys()]) if (!keepCards.has(id)) removeCard(id);
    for (const [label, header] of [...headers]) if (!keepHeaders.has(label)) { header.remove(); headers.delete(label); }
    // 只有这一次重排要平移，之后滚动挂上的卡片直接放到位置上。
    reflowed = false;
  }
  const schedule = () => { frame ||= requestAnimationFrame(update); };
  list.addEventListener('scroll', () => { if (canvas.isConnected) schedule(); }, { passive: true });
  // 第一次真的显示画廊时才开始观察宽度，列表模式下不多挂观察器。
  let resizing: ResizeObserver | undefined;
  const watchWidth = () => {
    if (resizing || typeof ResizeObserver !== 'function') return;
    // 观察器本来就在排版之后、绘制之前回调，直接重排，不再等下一帧。
    resizing = new ResizeObserver(() => { if (canvas.isConnected && canvas.clientWidth !== laidOutWidth && !options.holdLayout?.()) update(); });
    resizing.observe(canvas);
  };

  // 窗口不在前台时选中描边变灰，和系统列表一样。
  const syncActive = () => canvas.toggleAttribute('data-inactive', !document.hasFocus());
  window.addEventListener('focus', syncActive);
  window.addEventListener('blur', syncActive);
  syncActive();
  canvas.addEventListener('pointerdown', event => { lastPointer = event.pointerType || 'mouse'; });
  canvas.addEventListener('click', event => {
    const id = (event.target as HTMLElement).closest<HTMLElement>('.gallery-card')?.dataset.noteId;
    if (id) options.onPress(id, event, event.detail === 0 ? 'keyboard' : lastPointer);
  });
  canvas.addEventListener('dblclick', event => {
    const id = (event.target as HTMLElement).closest<HTMLElement>('.gallery-card')?.dataset.noteId;
    if (id && lastPointer !== 'touch' && !options.mobile) options.onOpen(id);
  });
  canvas.addEventListener('contextmenu', event => {
    const id = (event.target as HTMLElement).closest<HTMLElement>('.gallery-card')?.dataset.noteId;
    if (!id) return;
    event.preventDefault();
    options.onMenu(id, event);
  });

  return {
    canvas,
    /** 换一组笔记：重算行，按当前滚动位置挂卡片。 */
    render(next: GalleryGroup[], folders: boolean) {
      groups = next; showFolder = folders;
      noteCount = next.reduce((sum, group) => sum + group.notes.length, 0);
      // 换成别的笔记后，旧卡片的签名不再可靠（同 id 的笔记对象可能换了），全部重画。
      for (const card of cards.values()) delete card.dataset.signature;
      watchWidth();
      if (canvas.isConnected) { layout(); update(); }
    },
    renderSelection() {
      for (const [id, card] of cards) card.setAttribute('aria-selected', String(options.isSelected(id)));
    },
    /**
     * 侧栏滑完后按最终宽度重排一次：列数变了的话，卡片从原来的位置平滑移过去（FLIP），
     * 滑动过程中不来回换列。
     */
    release() {
      if (!canvas.isConnected || canvas.clientWidth === laidOutWidth) return;
      const origin = canvas.getBoundingClientRect();
      const before = new Map([...cards].map(([id, card]) => [id, card.getBoundingClientRect()]));
      layout();
      update();
      const now = canvas.getBoundingClientRect();
      for (const [id, card] of cards) {
        const from = before.get(id);
        if (!from?.width || !canAnimate(card)) continue;
        const to = card.getBoundingClientRect();
        const scale = from.width / to.width;
        const dx = from.left - origin.left - (to.left - now.left), dy = from.top - origin.top - (to.top - now.top);
        if (Math.abs(dx) < 0.5 && Math.abs(dy) < 0.5 && Math.abs(scale - 1) < 0.005) continue;
        for (const animation of card.getAnimations()) animation.cancel();
        const end = card.style.transform;
        card.animate([{ transform: `${end} translate(${dx}px, ${dy}px) scale(${scale})` }, { transform: `${end} translate(0px, 0px) scale(1)` }], moveMotion);
      }
    },
    /** 按显示顺序排好的全部笔记 id，Shift 连选时用。 */
    ids: () => groups.flatMap(group => group.notes.map(note => note.id)),
    neighbor: (id: string, key: GalleryKey) => galleryNeighbor(rows, id, key),
    /** 把卡片滚进视口，挂上之后返回它。 */
    reveal(id: string, focus = false) {
      if (!canvas.isConnected) return;
      if (canvas.clientWidth !== laidOutWidth) layout();
      const row = rows.find(entry => entry.kind === 'cards' && entry.notes.some(note => note.id === id));
      if (!row) return;
      const offset = canvas.offsetTop;
      const padding = parseFloat(getComputedStyle(list).scrollPaddingTop) || 0;
      const top = offset + row.top, bottom = top + metrics.cardHeight;
      if (top < list.scrollTop + padding) list.scrollTop = top - padding;
      else if (bottom > list.scrollTop + list.clientHeight) list.scrollTop = bottom - list.clientHeight + 8;
      update();
      const card = cards.get(id);
      if (focus) card?.focus({ preventScroll: true });
      return card;
    },
    clear() {
      for (const id of [...cards.keys()]) removeCard(id);
      for (const header of headers.values()) header.remove();
      headers.clear(); groups = []; rows = [];
      canvas.remove();
    },
  };
}
