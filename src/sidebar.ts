import './sidebar.css';
import brandIcon from '../public/brand/qingyu-mark.svg?raw';
import allIcon from '../public/preview/icons/allNotes.svg?raw';
import folderIcon from '../public/preview/icons/folder.svg?raw';
import newNoteIcon from '../public/preview/icons/newNote.svg?raw';
import folderPlusIcon from '../public/preview/icons/folder-badge-plus.svg?raw';
import { defaultNoteOrder, folderNoteCounts, groupNotes, isShared, noteListDate, noteTitle, visibleNotes, type Note, type Notebook, type NoteOrder } from './notebook';
import { noteSummary } from './document-text';
import { folderFit, nextSidebarLayout, type SidebarCommand, type SidebarLayout } from './sidebar-layout';
import { createNoteMenu } from './note-menu';
import { createFolderMenu } from './folder-menu';
import { folderRows } from './folder-tree';
import { setupSidebarResize } from './sidebar-resize';
import { dismissPopupMenu, showMenu, type MenuItem, type MenuOptions } from './popup-menu';
import { ArrowUpDown, CalendarDays, Check, LayoutGrid, List as ListIcon, ChevronRight, Folder as FolderIcon, FolderPlus, Hash, Inbox, Link as LinkIcon, ListTodo, NotebookPen, Search, SquarePen, Trash2, X } from 'lucide';
import { createLucideIcon } from './vendor/markra/shared/lucide';
import { formatLabel, translatedLabel, uiText } from './ui-language';
import { allMemos, findMemoFolder, memoNotes, memoTagCounts, memoTagKey, regularNotes, type MemoFilter } from './memo';
import type { createMemoView } from './memo-view';
import { bounce, canAnimate, springEasing } from './motion';
import { preferences } from './preferences';
import { createNoteGallery, type GalleryKey } from './note-gallery';

const pageDepth = { folders: 0, notes: 1, memos: 1, note: 2 } as const;
type MobilePage = keyof typeof pageDepth;
type MobileRoute = { page: MobilePage; folderId: string | null; trash: boolean };
const backIcon = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m15 5-7 7 7 7"/></svg>';
// Resting sidebar geometry for desktop webview.
const sidebarIcon = `<svg viewBox="2 2 20 20" fill="none" stroke="currentColor" aria-hidden="true">
  <rect x="2.8" y="5" width="18.4" height="14" rx="3.3" stroke-width="1.55"/>
  <path d="M9 5v14" stroke-width="1.35"/>
  <path d="M5.2 8.5h1.5m-1.5 2.2h1.5m-1.5 2.2h1.5" stroke-width="1" stroke-linecap="round"/>
</svg>`;

export function createSidebar(getBook: () => Notebook, actions: {
  select(id: string | null): Promise<boolean>;
  create(folderId: string, title?: string): Promise<boolean>;
  openToday?(): Promise<void>;
  quickOpen?(): boolean;
  focusEditor?(): void;
  /** 打开的是一篇还没写过字的新笔记：再点新建只把光标放回它里面，不再叠一篇空白笔记。 */
  blankNote?(): boolean;
  libraryChanged?(): void;
  save(): Promise<boolean>;
  share?(anchor: HTMLElement, note: Note): void;
  reload(): void;
  error(message: string): void;
  status?(message: string): void;
  memoView?: ReturnType<typeof createMemoView>;
  restoreTitle?(): void;
  /** 在列表里改了名。改的若是编辑器正打开的笔记，要把编辑器换成新正文，否则自动保存会把旧标题写回去。 */
  noteRenamed?(id: string, before: string): void;
  openNoteWindow?(id: string): Promise<void>;
  localizeRemoteImages?(id: string): Promise<void>;
  /** 列表行尾缩略图的图片地址，没有可显示的图片时返回 undefined。 */
  thumbnail?(note: Note): string | undefined;
  mountThumbnail?(note: Note, image: HTMLImageElement, row: HTMLElement, url: string, source?: string): (() => void) | undefined;
  /** 画廊卡片封面的地址：source 是笔记里的图片路径，width 是要的像素宽度。 */
  galleryImage?(note: Note, source: string, width: number): string | undefined;
  noteWindow?: boolean;
}, mobile = false) {
  const $ = <T extends HTMLElement>(selector: string) => document.querySelector<T>(selector)!;
  const shell = $('#app-shell'), list = $('#notes-list'), folders = $('#folder-list');
  const folderHeading = $('.sidebar-brand');
  const externalWindow = shell.hasAttribute('data-external-window');
  const folderPane = $('#folder-pane'), notesPane = $('#notes-pane'), documentColumn = $('#document-column');
  const folderToolbar = $('.folder-toolbar'), notesToolbar = $('.notes-toolbar');
  const desktopWeb = !mobile && document.documentElement.hasAttribute('data-web');
  const services = $('.sidebar-services'), footer = $('.sidebar-footer');
  const account = $<HTMLButtonElement>('#sidebar-account'), settings = $<HTMLButtonElement>('#settings-button');
  const logout = $('#logout-button');
  const tablet = mobile ? matchMedia('(min-width: 780px)') : undefined;
  const restored = mobile ? history.state?.qingyuNavigation as MobileRoute | undefined : undefined;
  let page: MobilePage = restored?.page ?? 'folders';
  const search = $<HTMLInputElement>('#note-search'), dialog = $<HTMLDialogElement>('#folder-dialog');
  const folderName = $<HTMLInputElement>('#folder-name'), folderError = $('#folder-error'), createFolder = $<HTMLButtonElement>('#create-folder');
  // 和 iOS 提示框一样，名称为空时「创建」不可点。
  folderName.addEventListener('input', () => { createFolder.disabled = !folderName.value.trim(); folderError.textContent = ''; });
  let folderId = restored?.folderId ?? null;
  let trash = restored?.trash ?? Boolean(getBook().current?.trashed);
  let memoFilter: MemoFilter | undefined, memoFolders = false;
  const memoExpandedKey = 'qingyu.memo.expanded';
  let memoExpanded = localStorage.getItem(memoExpandedKey) === 'true';
  const orderKey = 'qingyu.note-order.v1';
  const hideSummaryKey = 'qingyu.list.hideSummary';
  window.addEventListener('storage', event => {
    if (event.key === viewKey) setView(event.newValue === 'gallery');
    else if (event.key === hideSummaryKey || event.key === null) refresh();
  });
  let order = defaultNoteOrder;
  try {
    const saved = JSON.parse(localStorage.getItem(orderKey) ?? 'null') as Partial<NoteOrder> | null;
    if (saved && (saved.key === 'updatedAt' || saved.key === 'createdAt' || saved.key === 'title') &&
      typeof saved.reverse === 'boolean' && typeof saved.grouped === 'boolean') {
      order = { key: saved.key, reverse: saved.reverse, grouped: saved.grouped };
    }
  } catch { /* Keep the default list order. */ }
  const groupingKey = () => `${orderKey}.grouping:${JSON.stringify([getBook().root ?? null, trash, folderId])}`;
  const groupsByDate = (key: string) => {
    const saved = localStorage.getItem(key);
    return saved === 'true' || (saved !== 'false' && order.grouped);
  };
  // 结果记下是基于哪一版笔记列表算的，笔记新建、编辑、删除或同步后重新搜一次。
  let rustSearchQuery = '', rustSearchMatches: Set<string> | null = null, rustSearchRequest = 0;
  let rustSearchNotes: readonly Note[] | undefined, rustSearchPendingNotes: readonly Note[] | undefined;
  const triggerRustSearch = () => {
    const book = getBook(), q = search.value.trim(), notes = book.data.notes;
    if (!book.isSlim || !q) {
      rustSearchQuery = '';
      rustSearchMatches = null;
      rustSearchNotes = rustSearchPendingNotes = undefined;
      return;
    }
    const req = ++rustSearchRequest;
    rustSearchPendingNotes = notes;
    void book.searchNoteIds(q).then(matches => {
      if (req !== rustSearchRequest || search.value.trim() !== q) return;
      rustSearchQuery = q;
      rustSearchMatches = matches;
      rustSearchNotes = notes;
      refresh();
    }).catch(() => {});
  };
  const notesIn = (id: string | null, query = search.value, isTrash = trash) => {
    const book = getBook(), data = book.data;
    const current = book.isSlim && query.trim() && rustSearchQuery === query.trim();
    // 旧结果先接着用，新结果回来再刷新，免得列表闪一下退回只搜摘要的结果。
    if (current && rustSearchNotes !== data.notes && rustSearchPendingNotes !== data.notes && query === search.value) triggerRustSearch();
    const matched = current ? rustSearchMatches : null;
    return visibleNotes(book.external || isTrash ? data : { ...data, notes: regularNotes(data) }, id, query, isTrash, order, matched);
  };
  const hasMemos = () => Boolean(actions.memoView) && !externalWindow && !actions.noteWindow && !getBook().external;
  const libraryFolders = () => {
    const data = getBook().data, memoId = hasMemos() ? findMemoFolder(data)?.id : undefined;
    return memoId ? data.folders.filter(folder => folder.id !== memoId) : data.folders;
  };
  let newFolderParent = 'default';
  let treeRoot = getBook().root;
  let displayedLibrary = getBook().data;
  let selectedNotes = new Set<string>(), selectionAnchor: string | null = null;
  let selectionBook = getBook(), selectionScope = '', selectionActive = getBook().data.activeId;
  list.setAttribute('aria-multiselectable', 'true');
  const noteRows = () => [...list.querySelectorAll<HTMLButtonElement>('[data-note-id]')];
  // 列表或画廊：画廊只挂看得见的卡片，排序、连选都要按完整的笔记顺序算。
  const viewKey = 'qingyu.list.view';
  let galleryView = localStorage.getItem(viewKey) === 'gallery';
  // galleryNote：桌面画廊里打开了一篇笔记，文件夹栏不动，画廊的位置换成编辑区；activeSeen 用来发现别处（快速打开、新建）切换了笔记。
  let galleryNote = false, activeSeen: string | undefined, quietSelect = 0;
  const gallery = createNoteGallery(list, {
    mobile,
    getBook,
    isSelected: id => selectedNotes.has(id),
    title: note => noteTitle(note) + (note.conflictOf ? '（冲突副本）' : ''),
    date(note) {
      const locale = document.documentElement.lang || 'zh-CN';
      const timestamp = order.key === 'createdAt' ? note.createdAt : note.updatedAt;
      return { text: noteListDate(new Date(), locale)(timestamp), full: new Intl.DateTimeFormat(locale, { dateStyle: 'medium', timeStyle: 'short' }).format(timestamp), iso: new Date(timestamp).toISOString() };
    },
    folderName: note => currentFolderNames.get(note.folderId) ?? '',
    imageUrl: (note, source, width) => actions.galleryImage?.(note, source, width),
    mountImage: (note, image, card, url, source) => actions.mountThumbnail?.(note, image, card, url, source),
    onPress: (id, event, pointerType) => { void pressCard(id, event, pointerType); },
    onOpen: id => { void openFromGallery(id); },
    onMenu: (id, event) => { void openNoteRowMenu(id, event.clientX, event.clientY, { preview: touchMenus.has(event) }); },
    // 侧栏滑动时画廊宽度每帧都在变，滑完再按最终宽度排一次，中途不来回换列。
    holdLayout: () => shell.hasAttribute('data-sidebar-sliding'),
  });
  // 临时文件窗口和单篇笔记窗口没有画廊。
  const useGallery = () => galleryView && !externalWindow && !actions.noteWindow;
  // 平板上列表和笔记并排；画廊要占满整屏宽度，不并排。
  const wideMobile = () => Boolean(tablet?.matches) && !useGallery();
  const orderedNoteIds = () => useGallery() ? gallery.ids() : noteRows().map(row => row.dataset.noteId!);
  const focusNote = (id: string) => {
    if (useGallery()) gallery.reveal(id, true);
    else noteRows().find(row => row.dataset.noteId === id)?.focus({ preventScroll: true });
  };
  function renderSelection() {
    for (const row of noteRows()) row.setAttribute('aria-selected', String(selectedNotes.has(row.dataset.noteId!)));
  }
  function extendSelection(id: string, event: Pick<MouseEvent, 'shiftKey' | 'metaKey' | 'ctrlKey'>) {
    const ids = orderedNoteIds();
    if (event.shiftKey) {
      const anchor = ids.indexOf(selectionAnchor ?? ''), end = ids.indexOf(id);
      if (anchor < 0) selectionAnchor = id;
      const start = anchor < 0 ? end : anchor;
      const range = ids.slice(Math.min(start, end), Math.max(start, end) + 1);
      selectedNotes = new Set(event.metaKey || event.ctrlKey ? [...selectedNotes, ...range] : range);
    } else {
      if (selectedNotes.has(id)) selectedNotes.delete(id); else selectedNotes.add(id);
      selectionAnchor = id;
    }
    renderSelection();
    focusNote(id);
  }
  const expansionKey = () => `qingyu.folder-tree.v1:${getBook().root ?? 'web'}`;
  const folderOrderKey = () => `qingyu.folder-order.v1:${getBook().root ?? 'web'}`;
  function readFolderIds(key: string): string[] {
    try { const saved: unknown = JSON.parse(localStorage.getItem(key) ?? '[]'); return Array.isArray(saved) ? saved.filter((id): id is string => typeof id === 'string') : []; }
    catch { return []; }
  }
  let expanded = new Set(readFolderIds(expansionKey())), folderOrder = readFolderIds(folderOrderKey());
  function saveExpansion() { try { localStorage.setItem(expansionKey(), JSON.stringify([...expanded])); } catch { actions.error('文件夹展开状态未能保存'); } }
  let layout: SidebarLayout = { columns: innerWidth > 900 && !actions.noteWindow ? 'all' : 'note', unfolding: false };
  let lastWidth = Infinity, autoHidden = false;
  const editFolders = mobile ? document.createElement('button') : undefined;
  const editingFolders = () => folderPane.hasAttribute('data-editing-folders');
  $('#sidebar-brand-icon').innerHTML = brandIcon;
  $('#new-folder-button').innerHTML = mobile ? folderPlusIcon : '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M12 5v14M5 12h14"/></svg>';
  const compose = $('#new-note-button');
  if (mobile) compose.replaceChildren(createLucideIcon(document, SquarePen, ''));
  else compose.innerHTML = newNoteIcon;
  const today = $<HTMLButtonElement>('#today-note-button');
  const todayGlyph = today.querySelector('text')!;
  let todayTimer: ReturnType<typeof setTimeout>;
  let listDay = '';
  let searchTimer: ReturnType<typeof setTimeout> | undefined, lastSearchRefresh = 0;
  function updateToday() {
    clearTimeout(todayTimer);
    const now = new Date();
    const enabled = preferences.value.todayEnabled;
    todayGlyph.textContent = String(now.getDate());
    today.hidden = !enabled;
    today.disabled = !enabled || !actions.openToday || getBook().external || getBook().loadError;
    const midnight = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1);
    todayTimer = setTimeout(refresh, midnight.getTime() - now.getTime());
  }
  today.onclick = () => { updateToday(); if (!today.disabled) void actions.openToday?.(); };
  preferences.subscribe(updateToday);
  window.addEventListener('focus', () => {
    if (new Date().toDateString() !== listDay) refresh();
    else updateToday();
  });
  const toggle = $<HTMLButtonElement>('#sidebar-button'), foldersBack = $<HTMLButtonElement>('#folders-back');
  const titlebarTools = toggle.closest('.desktop-window-tools');
  toggle.innerHTML = mobile ? backIcon : sidebarIcon;
  if (editFolders) {
    footer.classList.replace('sidebar-footer', 'folder-toolbar-actions');
    account.classList.add('icon-button');
    settings.hidden = true;
    footer.prepend(account);
    folderToolbar.prepend(footer);
    $('.titlebar').prepend(toggle);
    toggle.title = toggle.ariaLabel = translatedLabel('返回笔记列表');
    toggle.setAttribute('aria-controls', 'notes-pane');
    toggle.removeAttribute('aria-expanded'); toggle.removeAttribute('aria-pressed');
    foldersBack.hidden = false; foldersBack.innerHTML = backIcon;
    editFolders.type = 'button'; editFolders.id = 'edit-folders'; editFolders.className = 'icon-button';
    editFolders.textContent = translatedLabel('menu.edit'); editFolders.ariaLabel = translatedLabel('编辑文件夹');
    editFolders.setAttribute('aria-controls', 'folder-list');
    editFolders.onclick = async () => { if (await folderMenu.finishRename()) setFolderEditing(!editingFolders()); };
    folderToolbar.append($('#new-folder-button'), editFolders);
    $('.notes-navigation-title').replaceWith($('.notes-summary'));
    const bottom = document.createElement('div'); bottom.className = 'mobile-library-tools';
    const searchField = document.createElement('label'); searchField.className = 'mobile-library-search';
    searchField.append(createLucideIcon(document, Search, ''), search);
    // 搜索时收起顶栏，右侧的今日笔记和新建换成一个关闭按钮。
    const cancelSearch = document.createElement('button');
    cancelSearch.type = 'button'; cancelSearch.className = 'icon-button mobile-search-cancel'; cancelSearch.ariaLabel = translatedLabel('取消搜索');
    cancelSearch.append(createLucideIcon(document, X, ''));
    cancelSearch.onclick = () => endMobileSearch(true);
    bottom.append(searchField, today, compose, cancelSearch); $('#library-sidebar').append(bottom);
    document.querySelector<HTMLElement>('#library-search-button')?.setAttribute('hidden', '');
    search.addEventListener('focus', () => {
      if (!shell.hasAttribute('data-mobile-search')) { searchFrom = page; shell.toggleAttribute('data-mobile-search', true); }
      if (page !== 'folders' && page !== 'memos') return;
      folderId = null; trash = false; list.scrollTop = 0;
      refresh(); navigate('notes');
    });
  }
  const contextMenu = createNoteMenu(getBook, { save: actions.save, share: actions.share, error: actions.error, status: actions.status, mobile, activate: actions.select, selection: () => [...selectedNotes], folderOrder: () => folderOrder, openNoteWindow: actions.openNoteWindow, localizeRemoteImages: actions.localizeRemoteImages, noteWindow: actions.noteWindow, renamed: actions.noteRenamed, revealTitle() {
    if (documentColumn.inert) navigate('note');
  }, async change(mutate, reload) {
    if (document.body.dataset.libraryBusy === 'true') { actions.error('笔记库正在处理其他操作，请完成后重试'); return; }
    const focusedNote = document.activeElement?.closest<HTMLElement>('[data-note-id]')?.dataset.noteId;
    document.body.dataset.libraryBusy = 'true'; shell.inert = true;
    try {
      try { await mutate(); }
      finally {
        if (reload) actions.reload();
        if (!actions.noteWindow) {
          const notes = notesIn(folderId);
          if (!notes.some(note => note.id === getBook().data.activeId)) await quietly(() => actions.select(notes[0]?.id ?? null));
        }
        refresh();
      }
    } catch (error) { actions.error(error instanceof Error ? error.message : String(error)); }
    finally {
      document.body.dataset.libraryBusy = 'false'; shell.inert = false;
      if (focusedNote) {
        if (useGallery()) gallery.reveal(focusedNote, true);
        else (noteRows().find(row => row.dataset.noteId === focusedNote) ?? list.querySelector<HTMLElement>('[aria-selected=true]'))?.focus({ preventScroll: true });
      }
    }
  } });
  const folderMenu = createFolderMenu(getBook, { create: newFolder, createNote: id => newNote('', id), error: actions.error, change: changeFolder, mobile, reorder(id, direction, apply) {
    const rows = folderRows(libraryFolders(), expanded, folderOrder);
    const target = rows.find(row => row.folder.id === id);
    if (!target) return false;
    const siblings = rows.filter(row => row.parentId === target.parentId).map(row => row.folder.id);
    const index = siblings.indexOf(id), next = index + direction;
    if (next < 0 || next >= siblings.length) return false;
    if (apply) {
      siblings.splice(index, 1); siblings.splice(next, 0, id);
      const valid = new Set(getBook().data.folders.map(folder => folder.id));
      const order = [...new Set([...siblings, ...folderOrder.filter(id => valid.has(id))])];
      localStorage.setItem(folderOrderKey(), JSON.stringify(order)); folderOrder = order;
      refresh(); folders.querySelector<HTMLElement>(`[data-folder-id="${CSS.escape(id)}"]`)?.focus({ preventScroll: true });
    }
    return true;
  } });
  async function changeFolder(run: () => Promise<void | false>) {
    if (document.body.dataset.libraryBusy === 'true') throw new Error('笔记库正在处理其他操作，请完成后重试');
    document.body.dataset.libraryBusy = 'true'; shell.inert = true;
    try {
      if (!await actions.save()) throw new Error('当前输入尚未保存，请完成后重试');
      const previousPath = getBook().data.folders.find(folder => folder.id === folderId)?.path;
      if (await run() === false) return;
      if (folderId && !getBook().data.folders.some(folder => folder.id === folderId)) { folderId = null; trash = false; }
      if (folderId && previousPath !== getBook().data.folders.find(folder => folder.id === folderId)?.path) {
        revealAncestors(folderId);
      }
      actions.reload();
      const notes = notesIn(folderId);
      if (!notes.some(note => note.id === getBook().data.activeId)) await quietly(() => actions.select(notes[0]?.id ?? null));
      refresh();
    } finally { document.body.dataset.libraryBusy = 'false'; shell.inert = false; }
  }

  // 桌面上收起或展开侧栏时，被收起的那一栏保持原宽度，用负的 margin-left 整栏移出去，父级裁掉移出去的部分。
  // 栏里的内容不跟着变窄重排，只有右边的编辑区随占用宽度变化。
  const library = $('#library-sidebar');
  type Slide = { pane: 'folders' | 'library'; element: HTMLElement; width: number; animations: Animation[] };
  let slide: Slide | undefined;
  const endSlide = () => {
    if (!slide) return;
    const current = slide;
    slide = undefined;
    for (const animation of current.animations) animation.cancel();
    shell.removeAttribute('data-sidebar-sliding');
    for (const property of ['width', '--folder-width', '--notes-width']) library.style.removeProperty(property);
    folderPane.style.removeProperty('width'); folderPane.style.removeProperty('display');
    if (useGallery()) gallery.release();
  };
  // 切换布局时会换位置的元素：切换按钮和文件夹工具栏会换到另一栏，标题会因为让出红绿灯的位置而左右挪，
  // 文件夹列表会因为工具栏被拿走往上跳。不处理的话它们第一帧就瞬间跳过去，再跟着整栏一起移动，看起来就是一闪。
  // 工具栏在两栏里的对齐方式不同，要跟踪里面的每个按钮，而不是工具栏本身。
  const slideFollowers = () => [toggle, ...folderToolbar.children, $('.notes-summary'), $('#folder-list'), services,
    ...$('#document-column .titlebar').children].filter((element): element is HTMLElement => element instanceof HTMLElement);
  function prepareSidebarSlide() {
    const before = shell.dataset.sidebar;
    const widths = { folders: folderPane.offsetWidth, notes: notesPane.offsetWidth, library: library.offsetWidth };
    // 记下切换前（含上一次动画走到一半时）各元素在屏幕上的位置。
    const origins = new Map(slideFollowers().map(element => [element, element.getBoundingClientRect()]));
    // 上一次还没走完又点了一下：记下这一栏现在露出多少，新动画从这里接着走，不跳回起点。
    const running = slide && { pane: slide.pane, shown: 1 + parseFloat(getComputedStyle(slide.element).marginLeft) / slide.width };
    endSlide();
    return () => {
      const after = shell.dataset.sidebar;
      if (!before || before === after || mobile || externalWindow || memoFilter || innerWidth <= 900 || !canAnimate(library)) return;
      const pane = before === 'note' || after === 'note' ? 'library' : 'folders';
      const hiding = after === 'note' || after === 'list' && pane === 'folders';
      const element = pane === 'library' ? library : folderPane;
      shell.dataset.sidebarSliding = pane;
      const width = hiding ? widths[pane] : element.offsetWidth;
      if (!width) { shell.removeAttribute('data-sidebar-sliding'); return; }
      // 收起时这一栏已经按收起后的状态算成 0 宽，先按原来的尺寸撑住，走完再放开。
      element.style.width = `${width}px`;
      if (hiding && pane === 'library') {
        library.style.setProperty('--folder-width', `${widths.folders}px`);
        library.style.setProperty('--notes-width', `${widths.notes}px`);
        if (!widths.folders) folderPane.style.display = 'none';
      }
      const to = hiding ? 0 : 1;
      const from = running?.pane === pane ? Math.max(0, Math.min(1, running.shown)) : 1 - to;
      const spring = springEasing(0.28, 1);
      const timing = { duration: spring.duration * Math.max(0.4, Math.abs(to - from)), easing: spring.easing };
      const margin = (shown: number) => `${-width * (1 - shown)}px`;
      const animations = [element.animate([{ marginLeft: margin(from) }, { marginLeft: margin(to) }], timing)];
      if (pane === 'folders') {
        // 外层侧栏的宽度和文件夹栏露出的部分同步变化。
        const notes = notesPane.offsetWidth;
        animations.push(library.animate([{ width: `${notes + width * from}px` }, { width: `${notes + width * to}px` }], timing));
      }
      // FLIP：布局已经是切换后的样子，整栏的位移动画也已经停在起点，这时量到的就是元素在起点的自然位置。
      // 用反向位移把它们放回原来的位置，再和整栏用同一条缓动收回到 0：自然位置和补偿量都随露出比例线性变化，
      // 两者相加就是从原位直线走到新位，切换按钮这类前后位置相同的元素看起来全程不动。
      const followers = slideFollowers();
      for (const follower of followers) {
        if (followers.some(other => other !== follower && other.contains(follower))) continue;
        const origin = origins.get(follower);
        if (!origin?.width) continue; // 之前没显示出来的，没有原位置可回
        const measured = follower.getBoundingClientRect();
        if (!measured.width) continue; // 切换后藏起来了
        const dx = origin.left - measured.left;
        const dy = origin.top - measured.top;
        if (Math.abs(dx) < 0.5 && Math.abs(dy) < 0.5) continue;
        const start = `translate(${dx}px, ${dy}px)`;
        // 跟着收起的那一栏走掉的内容保持原样就好，不必再往新位置挪。
        const end = hiding && element.contains(follower) ? start : 'translate(0px, 0px)';
        animations.push(follower.animate([{ transform: start }, { transform: end }], { ...timing, composite: 'add' }));
      }
      const current: Slide = slide = { pane, element, width, animations };
      void animations[0].finished.then(() => { if (slide === current) endSlide(); }, () => undefined);
    };
  }
  function applyLayout(next: SidebarLayout) {
    autoHidden = false;
    const finishSlide = prepareSidebarSlide();
    renderLayout(next);
    finishSlide();
  }
  function renderLayout(next: SidebarLayout) {
    const restoringList = layout.columns === 'note' && next.columns !== 'note';
    const active = document.activeElement;
    const columns = memoFilter ? memoFolders ? 'all' : 'note' : next.columns;
    const hiddenFocus = columns === 'note' ? $('#library-sidebar').contains(active) : columns === 'list' && $('#folder-pane').contains(active);
    layout = next;
    shell.dataset.sidebar = columns;
    let restoreFooterFocus: HTMLElement | undefined;
    const wideList = innerWidth > 900 && columns === 'list';
    const showServices = innerWidth > 900 && columns !== 'note';
    if (desktopWeb) {
      const servicesOwner = wideList ? notesPane : folderPane;
      if (services.parentElement !== servicesOwner) {
        servicesOwner.append(services);
        if (showServices && active instanceof HTMLElement && services.contains(active)) restoreFooterFocus = active;
      }
      shell.toggleAttribute('data-web-sidebar-services', showServices);
      const owner = showServices ? services : footer;
      if (logout.parentElement !== owner) {
        if (showServices) owner.append(logout);
        else owner.prepend(logout);
        if (active === logout && columns !== 'note') restoreFooterFocus = logout;
        else if (active === account && columns === 'list') restoreFooterFocus = settings;
        else if (active === settings && showServices) restoreFooterFocus = account;
      }
    }
    resizing.update();
    const toolbarOwner = wideList ? notesToolbar : folderPane;
    const restoreToolFocus = folderToolbar.parentElement !== toolbarOwner && folderToolbar.contains(active) && (wideList || columns === 'all');
    if (folderToolbar.parentElement !== toolbarOwner) toolbarOwner.prepend(folderToolbar);
    const parent = titlebarTools ?? (externalWindow ? shell : memoFilter ? memoFolders && innerWidth > 900 ? folderToolbar : $('.titlebar')
      : innerWidth <= 900 ? columns === 'note' || galleryNote ? $('.titlebar') : $('.notes-navigation')
        // 画廊打开了笔记而文件夹栏收着时，画廊和它的工具栏都不在，按钮放到标题栏。
        : columns === 'note' || galleryNote && columns !== 'all' ? $('.titlebar') : folderToolbar);
    if (toggle.parentElement !== parent) {
      parent.prepend(toggle);
    }
    if (memoFilter) {
      toggle.ariaLabel = toggle.title = translatedLabel(memoFolders ? '隐藏文件夹栏' : '显示文件夹栏');
      toggle.setAttribute('aria-expanded', String(memoFolders));
      toggle.setAttribute('aria-controls', 'folder-pane');
      toggle.removeAttribute('aria-pressed');
    } else if (externalWindow) {
      toggle.ariaLabel = toggle.title = translatedLabel('切换笔记列表');
      toggle.setAttribute('aria-expanded', String(layout.columns === 'list'));
      toggle.setAttribute('aria-controls', 'notes-pane');
      toggle.removeAttribute('aria-pressed');
    } else if (innerWidth > 900) {
      const showFolders = layout.columns === 'all';
      toggle.ariaLabel = toggle.title = translatedLabel(showFolders ? '隐藏文件夹栏' : layout.columns === 'list' ? '显示文件夹栏' : '显示笔记列表');
      toggle.setAttribute('aria-expanded', String(showFolders));
      toggle.setAttribute('aria-controls', layout.columns === 'note' ? 'library-sidebar' : 'folder-pane');
      toggle.removeAttribute('aria-pressed');
    } else {
      toggle.ariaLabel = toggle.title = translatedLabel('切换笔记列表');
      toggle.setAttribute('aria-expanded', String(layout.columns !== 'note'));
      toggle.setAttribute('aria-controls', 'library-sidebar');
      toggle.setAttribute('aria-pressed', String(layout.columns !== 'all'));
    }
    const overlay = columns !== 'note' && innerWidth <= 900;
    $('#workspace').inert = $('#empty-note').inert = overlay;
    const memoPane = document.querySelector<HTMLElement>('#memo-pane');
    if (memoPane) memoPane.inert = overlay;
    for (const button of document.querySelectorAll<HTMLButtonElement>('.actions button')) if (button !== toggle) button.inert = overlay;
    if (restoringList && !memoFilter && useGallery()) {
      const id = getBook().data.activeId;
      if (id) gallery.reveal(id);
    } else if (restoringList && !memoFilter) {
      const selected = list.querySelector<HTMLElement>('[aria-selected="true"]');
      selected?.scrollIntoView({ block: 'nearest' });
      if (selected) {
        const header = selected.parentElement?.querySelector('.notes-year');
        // 标题栏浮在列表上方时，被它盖住的高度也要让出来。
        const covered = parseFloat(getComputedStyle(list).scrollPaddingTop) || 0;
        const overlap = list.getBoundingClientRect().top + Math.max(covered, header?.getBoundingClientRect().height ?? 0) - selected.getBoundingClientRect().top;
        if (overlap > 0) list.scrollTop -= overlap;
      }
    }
    if (restoreFooterFocus) restoreFooterFocus.focus({ preventScroll: true });
    else if (restoreToolFocus && active instanceof HTMLElement) active.focus({ preventScroll: true });
    else if (hiddenFocus || active === toggle) toggle.focus({ preventScroll: true });
  }
  function fitDesktopLayout() {
    const previousWidth = lastWidth;
    lastWidth = innerWidth;
    if (memoFilter && (previousWidth >= folderFit.hideBelow) !== (lastWidth >= folderFit.hideBelow)) {
      memoFolders = lastWidth >= folderFit.hideBelow;
    }
    if (autoHidden && lastWidth >= folderFit.restoreAt) {
      autoHidden = false;
      renderLayout({ columns: 'all', unfolding: false });
    } else if (layout.columns === 'all' && previousWidth >= folderFit.hideBelow && lastWidth < folderFit.hideBelow) {
      autoHidden = true;
      renderLayout({ columns: 'list', unfolding: false });
    } else renderLayout(layout);
  }
  let searchFrom: MobilePage | undefined;
  function endMobileSearch(goBack: boolean) {
    if (!shell.hasAttribute('data-mobile-search')) return false;
    const from = searchFrom;
    searchFrom = undefined;
    shell.removeAttribute('data-mobile-search');
    search.value = ''; search.blur(); delete notesPane.dataset.searching;
    refresh();
    if (goBack && from === 'folders' && page === 'notes') navigate('folders');
    return true;
  }
  function renderMobile(next: MobilePage, animate = false) {
    const previous = page;
    if (next === 'folders') endMobileSearch(false);
    const active = document.activeElement;
    page = next;
    if (next === 'memos' && hasMemos()) {
      if (!memoFilter) setMemoView(allMemos);
    } else if (memoFilter) { closeMemos(); refresh(); }
    if (page !== 'folders' && editingFolders()) setFolderEditing(false);
    const wide = wideMobile();
    shell.toggleAttribute('data-mobile-motion', animate);
    shell.toggleAttribute('data-mobile-wide', wide);
    shell.dataset.mobilePage = page;
    folderPane.inert = page !== 'folders' && !(wide && page === 'memos');
    notesPane.inert = page === 'folders' || page === 'memos' || !wide && page === 'note';
    documentColumn.inert = !wide && page !== 'note' && page !== 'memos';
    toggle.hidden = wide;
    toggle.ariaLabel = toggle.title = translatedLabel(page === 'memos' ? '返回文件夹' : '返回笔记列表');
    toggle.setAttribute('aria-controls', page === 'memos' ? 'folder-pane' : 'notes-pane');
    if (active === search && page === 'notes') return;
    if (page !== previous || documentColumn.inert && documentColumn.contains(active) || notesPane.inert && notesPane.contains(active)) {
      if (page === 'folders') (previous === 'memos' ? folders.querySelector<HTMLElement>('[data-memo-filter="all"]') : folders.querySelector<HTMLElement>('.folder-row[aria-pressed=true]'))?.focus({ preventScroll: true });
      else if (page === 'memos') { if (!wide) toggle.focus({ preventScroll: true }); }
      else if (page === 'notes' || wide) {
        const selected = page === 'note' || previous === 'note' ? list.querySelector<HTMLElement>('[aria-selected=true]') : null;
        const target = selected ?? foldersBack;
        target.focus({ preventScroll: true });
      } else toggle.focus({ preventScroll: true });
    }
  }
  function setFolderEditing(editing: boolean) {
    if (!editFolders) return;
    folderPane.toggleAttribute('data-editing-folders', editing);
    editFolders.replaceChildren(editing ? createLucideIcon(document, Check, '') : '编辑');
    editFolders.ariaLabel = editing ? translatedLabel('完成编辑') : translatedLabel('编辑文件夹');
    refresh();
  }
  const routeState = (next: MobilePage) => ({ qingyuNavigation: { page: next, folderId, trash } satisfies MobileRoute });
  function navigate(next: MobilePage) {
    if (page === next) return;
    if (pageDepth[next] < pageDepth[page]) { history.go(pageDepth[next] - pageDepth[page]); return; }
    if (page === 'memos' && next === 'notes' || page === 'notes' && next === 'memos') {
      history.replaceState(routeState(next), '');
      renderMobile(next, true); return;
    }
    if (next === 'note') {
      if (page === 'folders') history.pushState(routeState('notes'), '');
      else if (page === 'memos') history.replaceState(routeState('notes'), '');
    }
    history.pushState(routeState(next), '');
    renderMobile(next, true);
  }
  const changeLayout = (command: SidebarCommand) => {
    if (externalWindow && command === 'folders') return;
    if (memoFilter) { memoFolders = !memoFolders; renderLayout(layout); return; }
    // 窄窗口里画廊打开的笔记占满整个窗口，侧栏按钮就是返回画廊。
    if (galleryNote && innerWidth <= 900 && command !== 'folders') { leaveGalleryNote(); return; }
    applyLayout(nextSidebarLayout(layout, externalWindow ? 'notes' : command));
  };
  const resizing = setupSidebarResize(shell,
    () => memoFilter ? { columns: memoFolders ? 'all' : 'note', unfolding: false } : layout,
    next => {
      if (memoFilter) { memoFolders = next.columns === 'all'; renderLayout(layout); }
      else applyLayout(next);
    }, actions.error, externalWindow, () => autoHidden ? 'all' : layout.columns);
  if (!mobile && innerWidth > 900 && !actions.noteWindow) layout = { ...layout, columns: resizing.columns };
  async function selectFolder(id: string | null, isTrash = false, openList = false) {
    if (!await folderMenu.finishRename()) return false;
    if (mobile && openList) {
      const changed = folderId !== id || trash !== isTrash;
      folderId = id; trash = isTrash;
      if (changed) { search.value = ''; list.scrollTop = 0; }
      refresh(); navigate('notes'); return true;
    }
    const notes = notesIn(id, '', isTrash);
    const next = notes.find(note => note.id === getBook().data.activeId) ?? notes[0];
    if (!await quietly(() => actions.select(next?.id ?? null))) return false;
    // 画廊里打开着笔记时点文件夹，回到那个文件夹的画廊。
    leaveGalleryNote(false);
    closeMemos();
    folderId = id; trash = isTrash; search.value = ''; refresh(); return true;
  }
  async function toggleFolder(id: string) {
    if (!await folderMenu.finishRename()) return;
    if (expanded.has(id)) {
      const folder = getBook().data.folders.find(folder => folder.id === id), selected = getBook().data.folders.find(folder => folder.id === folderId);
      const path = folder?.path ?? folder?.name, selectedPath = selected?.path ?? selected?.name;
      if (path && selectedPath?.startsWith(path + '/') && !await selectFolder(id)) return;
      expanded.delete(id);
    } else expanded.add(id);
    saveExpansion(); refresh();
    folders.querySelector<HTMLElement>('.folder-row[aria-pressed=true]')?.focus({ preventScroll: true });
  }
  function folderRow(id: string | null, name: string, count: number, isTrash = false) {
    const button = document.createElement('button');
    button.className = 'folder-row';
    button.setAttribute('aria-pressed', String(!memoFilter && folderId === id && trash === isTrash));
    button.dataset.folderId = id ?? '';
    button.dataset.folderPath = getBook().data.folders.find(folder => folder.id === id)?.path ?? '';
    const icon = document.createElement('span');
    icon.className = 'sidebar-icon'; icon.ariaHidden = 'true';
    if (mobile) icon.append(createLucideIcon(document, isTrash ? Trash2 : id === null ? Inbox : FolderIcon, ''));
    else icon.innerHTML = id === null ? allIcon : folderIcon;
    const text = document.createElement('span'); text.className = 'folder-name'; text.textContent = name;
    const total = document.createElement('span'); total.className = 'folder-count'; total.textContent = !mobile && count === 0 ? '' : String(count);
    button.append(icon, text, total);
    if (editingFolders()) {
      if (!id) button.disabled = true;
      else {
        button.ariaLabel = formatLabel('编辑文件夹 {name}', { name });
        button.setAttribute('aria-haspopup', 'menu');
        const more = document.createElement('span'); more.className = 'folder-edit-more'; more.ariaHidden = 'true';
        more.innerHTML = '<svg viewBox="0 0 24 24"><use href="#toolbar-ellipsis"/></svg>';
        button.append(more);
      }
    }
    button.onclick = async event => {
      if (id && editingFolders()) {
        await openFolderMenu(button, { anchor: button, keyboard: event.detail === 0 });
        return;
      }
      if (!await selectFolder(id, isTrash, true) || mobile) return;
      folders.querySelector<HTMLElement>('.folder-row[aria-pressed=true]')?.focus({ preventScroll: true });
    };
    return button;
  }
  function setMemoView(filter: MemoFilter) {
    memoFilter = filter; shell.dataset.view = 'memos';
    actions.memoView?.show(filter);
    memoTitle();
  }
  function closeMemos() {
    if (!memoFilter) return;
    memoFilter = undefined; delete shell.dataset.view;
    actions.memoView?.hide(); actions.restoreTitle?.();
    if (!mobile) renderLayout(layout);
  }
  function memoTitle() {
    if (!memoFilter) return;
    const name = memoFilter.kind === 'tag' ? '#' + memoFilter.tag : memoFilter.kind === 'todo' ? uiText('memoTodo') : '';
    $('#note-title').textContent = uiText('memos') + (name ? ' · ' + name : '');
    $('#note-location').textContent = '';
  }
  async function openMemos(filter: MemoFilter) {
    if (!hasMemos() || !await folderMenu.finishRename()) return;
    if (!memoFilter && !getBook().loadError && !await actions.save()) return;
    if (!memoFilter) memoFolders = layout.columns === 'all' && innerWidth >= folderFit.hideBelow;
    setMemoView(filter);
    if (mobile) navigate('memos');
    else {
      renderLayout(layout);
      // 进入随记就能直接打字；放到下一帧，等侧栏刷新和点击后的焦点处理都结束，免得被抢回到侧栏行上。
      requestAnimationFrame(() => { if (memoFilter) actions.memoView?.focusComposer(); });
    }
  }
  const memoFilterId = (filter: MemoFilter) => filter.kind === 'tag' ? 'tag:' + memoTagKey(filter.tag) : filter.kind;
  function toggleMemos() {
    memoExpanded = !memoExpanded;
    try { localStorage.setItem(memoExpandedKey, String(memoExpanded)); } catch { /* Keep this window's setting. */ }
    refresh();
    folders.querySelector<HTMLElement>('[data-memo-filter="all"]')?.focus({ preventScroll: true });
  }
  function memoRows(count: number) {
    const { data } = getBook();
    const entry = document.createElement('div'); entry.className = 'memo-sidebar';
    const head = document.createElement('div'); head.className = 'folder-entry';
    const row = (filter: MemoFilter, name: string, total: number, glyph: Parameters<typeof createLucideIcon>[1]) => {
      const item = document.createElement('button'); item.type = 'button';
      item.className = 'folder-row ' + (filter.kind === 'all' ? 'memo-row' : 'memo-subrow');
      item.dataset.memoFilter = memoFilterId(filter);
      item.setAttribute('aria-pressed', String(memoFilter !== undefined && memoFilterId(memoFilter) === item.dataset.memoFilter));
      item.disabled = editingFolders();
      const icon = document.createElement('span'); icon.className = 'sidebar-icon'; icon.ariaHidden = 'true';
      icon.append(createLucideIcon(document, glyph, ''));
      const text = document.createElement('span'); text.className = 'folder-name'; text.textContent = name;
      const counter = document.createElement('span'); counter.className = 'folder-count'; counter.textContent = total ? String(total) : '';
      item.append(icon, text, counter);
      item.onclick = () => { void openMemos(filter); };
      return item;
    };
    const primary = row(allMemos, uiText('memos'), count, NotebookPen);
    head.append(primary); entry.append(head);
    const todos = memoNotes(data, { kind: 'todo' }, '').length, tags = memoTagCounts(data);
    if (!todos && !tags.length) return entry;
    const disclosure = document.createElement('button'); disclosure.type = 'button'; disclosure.className = 'folder-disclosure memo-disclosure';
    disclosure.disabled = editingFolders();
    disclosure.ariaLabel = formatLabel(memoExpanded ? '折叠文件夹 {name}' : '展开文件夹 {name}', { name: uiText('memos') });
    primary.ariaExpanded = disclosure.ariaExpanded = String(memoExpanded);
    disclosure.append(createLucideIcon(document, ChevronRight, ''));
    disclosure.onclick = toggleMemos; head.append(disclosure);
    if (!memoExpanded) return entry;
    if (todos) entry.append(row({ kind: 'todo' }, uiText('memoTodo'), todos, ListTodo));
    for (const [tag, total] of tags) entry.append(row({ kind: 'tag', tag }, tag, total, Hash));
    return entry;
  }
  function revealAncestors(id: string) {
    const rows = folderRows(getBook().data.folders, new Set(getBook().data.folders.map(folder => folder.id)));
    let parent = rows.find(row => row.folder.id === id)?.parentId;
    while (parent) { expanded.add(parent); parent = rows.find(row => row.folder.id === parent)?.parentId; }
    saveExpansion();
  }
  const thumbnailCleanups = new Map<string, () => void>();
  let currentFolderNames = new Map<string, string>();
  const folderIconTemplate = document.createElement('span');
  folderIconTemplate.className = 'sidebar-icon'; folderIconTemplate.ariaHidden = 'true';
  folderIconTemplate.innerHTML = folderIcon;
  // 缩略图地址去掉笔记库版本号 v=，用来判断前后是不是同一张图。
  function withoutRevision(url: string) {
    return url.replace(/([?&])v=[^&#]*&?/u, '$1');
  }
  function cleanupThumbnail(id: string) {
    const cleanup = thumbnailCleanups.get(id);
    if (cleanup) { thumbnailCleanups.delete(id); cleanup(); }
  }
  function clearNoteList() {
    for (const cleanup of thumbnailCleanups.values()) cleanup();
    thumbnailCleanups.clear();
    gallery.clear();
    list.replaceChildren();
  }
  // 文件夹切换、删除后补选这类顺带换掉当前笔记的操作，不算用户要打开笔记，画廊不跟着进入笔记。
  async function quietly<T>(run: () => Promise<T>) {
    quietSelect++;
    try { return await run(); } finally { quietSelect--; activeSeen = getBook().data.activeId; }
  }
  // 画廊和笔记之间的缩放，照系统备忘录：工具栏原地立刻切换，不参与缩放；只有正文从卡片的位置放大到占满，
  // 返回时缩回那张卡片，背后的画廊跟着淡出淡入。动画期间画廊照常排版，编辑区用 fixed 定位钉在最终位置盖在上面，
  // 结束后去掉，布局和动画最后一帧完全重合。
  const galleryBack = $<HTMLButtonElement>('#gallery-back');
  galleryBack.onclick = () => leaveGalleryNote();
  galleryBack.onpointerdown = event => event.preventDefault();
  const workspace = $('#workspace');
  const zoomMotion = springEasing(0.38, 0.92);
  let zoom: { animations: Animation[]; done(): void } | undefined;
  const thumbOf = (id: string | null | undefined) => id ? gallery.reveal(id)?.querySelector<HTMLElement>('.gallery-thumb') ?? undefined : undefined;
  function stopZoom() {
    const current = zoom;
    zoom = undefined;
    if (!current) return;
    for (const animation of current.animations) animation.cancel();
    current.done();
  }
  function syncGalleryNote() {
    const shown = galleryNote && useGallery() && !mobile;
    shell.toggleAttribute('data-gallery-note', shown);
    galleryBack.hidden = !shown;
  }
  function pinDocument(full: DOMRect) {
    Object.assign(documentColumn.style, { position: 'fixed', left: `${full.left}px`, top: `${full.top}px`, width: `${full.width}px`, height: `${full.height}px`, zIndex: '6' });
    shell.setAttribute('data-gallery-zoom', '');
  }
  function unpinDocument() {
    for (const property of ['position', 'left', 'top', 'width', 'height', 'z-index']) documentColumn.style.removeProperty(property);
    workspace.style.removeProperty('transform-origin');
    shell.removeAttribute('data-gallery-zoom');
  }
  /** 卡片框和正文之间的变换：按宽度等比缩放，超出卡片高度的部分裁掉，圆角按缩放比换算。 */
  function zoomFrames(card: DOMRect, page: DOMRect): Keyframe[] {
    const scale = card.width / page.width;
    const clip = Math.max(0, page.height - card.height / scale);
    const radius = 8 / scale;
    return [
      { transform: `translate(${card.left - page.left}px, ${card.top - page.top}px) scale(${scale})`, clipPath: `inset(0px 0px ${clip}px 0px round ${radius}px)` },
      { transform: 'translate(0px, 0px) scale(1)', clipPath: 'inset(0px 0px 0px 0px round 0px)' },
    ];
  }
  /** 编辑区已经钉在最终位置时调用：正文在卡片和最终位置之间缩放。 */
  function runZoom(thumb: HTMLElement, opening: boolean, done: () => void) {
    const card = thumb.getBoundingClientRect();
    const page = workspace.getBoundingClientRect();
    workspace.style.transformOrigin = '0 0';
    // 两个方向都正向播放（缩回用反过来的关键帧），弹簧都是先快后稳；倒放会变成开头拖、结尾猛地停住。
    const timing: KeyframeAnimationOptions = { ...zoomMotion, fill: 'both' };
    const frames = zoomFrames(card, page);
    const fade = [{ opacity: 1 }, { opacity: 0 }];
    // 卡片上的迷你页和缩小的整页排版不同，直接换会跳一下：打开时开头一段由卡片淡出、正文淡入，
    // 返回时正文落到卡片位置前的最后一段再换回卡片（连同选中框），中间不让两者叠着露出来。
    const swap = { duration: zoomMotion.duration, easing: 'linear', fill: 'both' } as const;
    const handoff = opening ? 0.12 : 0.55;
    const pageFade = opening
      ? [{ opacity: 0 }, { opacity: 1, offset: handoff }, { opacity: 1 }]
      : [{ opacity: 1 }, { opacity: 1, offset: handoff }, { opacity: 0 }];
    const thumbFade = opening
      ? [{ opacity: 1 }, { opacity: 0, offset: handoff }, { opacity: 0 }]
      : [{ opacity: 0 }, { opacity: 0, offset: handoff }, { opacity: 1 }];
    const animations = [
      workspace.animate(opening ? frames : [...frames].reverse(), timing),
      workspace.animate(pageFade, swap),
      thumb.animate(thumbFade, swap),
      notesPane.animate(opening ? fade : [...fade].reverse(), { ...timing, duration: zoomMotion.duration * 0.6, easing: 'ease-out' }),
    ];
    const finish = () => { unpinDocument(); done(); };
    const current = zoom = { animations, done: finish };
    const settle = () => {
      if (zoom !== current) return;
      zoom = undefined;
      for (const animation of animations) animation.cancel();
      finish();
    };
    void animations[0].finished.then(settle, () => undefined);
    // 窗口在后台时动画可能不往前走，到点还没结束就直接收尾，界面不会停在缩放一半的样子。
    window.setTimeout(settle, zoomMotion.duration + 200);
  }
  /** 桌面画廊里打开笔记：文件夹栏不动，画廊的位置换成编辑区，标题栏左侧换成「返回」。 */
  function showGalleryNote(id = getBook().data.activeId) {
    if (mobile || !useGallery() || memoFilter || galleryNote) return;
    stopZoom();
    const thumb = thumbOf(id);
    const card = thumb?.getBoundingClientRect();
    galleryNote = true;
    syncGalleryNote();
    renderLayout(layout);
    const full = documentColumn.getBoundingClientRect();
    if (!thumb || !card?.width || !full.width || !canAnimate(documentColumn)) return;
    pinDocument(full);
    runZoom(thumb, true, () => undefined);
  }
  /** 返回画廊：工具栏立刻换回画廊的，正文缩回它的卡片，卡片选中并拿到焦点。 */
  function leaveGalleryNote(animate = true) {
    if (!galleryNote) return;
    stopZoom();
    const id = getBook().data.activeId;
    const full = documentColumn.getBoundingClientRect();
    galleryNote = false;
    syncGalleryNote();
    renderLayout(layout);
    const select = () => {
      if (!id) return;
      selectedNotes = new Set([id]); selectionAnchor = id; renderSelection();
      gallery.reveal(id, true);
    };
    if (!animate || !full.width || !canAnimate(documentColumn)) { select(); return; }
    // 画廊先显示出来排好版，才量得到那张卡片现在的位置。
    pinDocument(full);
    // 卡片先标成选中，选中框随卡片在最后一段淡入，落定时不再多出一次变化。
    if (id) { selectedNotes = new Set([id]); selectionAnchor = id; renderSelection(); }
    const thumb = thumbOf(id);
    if (!thumb?.getBoundingClientRect().width) { unpinDocument(); select(); return; }
    runZoom(thumb, false, select);
  }
  async function pressCard(id: string, event: MouseEvent, pointerType: string) {
    if (event.shiftKey || event.metaKey || event.ctrlKey) { extendSelection(id, event); return; }
    // 触屏点一下、键盘回车直接打开；鼠标和触控板单击只选中，双击再打开，和系统备忘录的画廊一样。
    if (mobile || pointerType === 'touch' || pointerType === 'keyboard') { await openFromGallery(id); return; }
    selectedNotes = new Set([id]); selectionAnchor = id; renderSelection();
    gallery.reveal(id, true);
  }
  async function openFromGallery(id: string) {
    selectedNotes = new Set([id]); selectionAnchor = id; renderSelection();
    if (!await actions.select(id)) return;
    selectedNotes = new Set([id]); selectionAnchor = id;
    activeSeen = getBook().data.activeId;
    refresh();
    if (mobile) { if (page !== 'folders') navigate('note'); return; }
    showGalleryNote(id);
  }
  function setView(next: boolean) {
    if (galleryView === next) return;
    stopZoom();
    galleryView = next;
    galleryNote = false;
    syncGalleryNote();
    try { localStorage.setItem(viewKey, next ? 'gallery' : 'list'); } catch { /* 只在这个窗口里生效。 */ }
    clearNoteList();
    if (mobile) renderMobile(page); else renderLayout(layout);
    refresh(); list.scrollTop = 0;
    const id = getBook().data.activeId;
    if (id && useGallery()) gallery.reveal(id);
  }
  function syncChildren(parent: Element, desired: Element[]) {
    const keep = new Set(desired);
    for (let child = parent.firstElementChild; child;) {
      const next = child.nextElementSibling;
      if (!keep.has(child)) child.remove();
      child = next;
    }
    let cursor = parent.firstElementChild;
    for (const node of desired) {
      if (node === cursor) cursor = cursor.nextElementSibling;
      else parent.insertBefore(node, cursor);
    }
  }
  function createNoteRow(noteId: string) {
    const row = document.createElement('button');
    row.className = 'note-row'; row.role = 'option'; row.dataset.noteId = noteId;
    const title = document.createElement('span'); title.className = 'note-row-title';
    const info = document.createElement('span'); info.className = 'note-row-info';
    const stamp = document.createElement('span'); stamp.className = 'note-row-date';
    stamp.append(document.createElement('time'));
    info.append(stamp);
    row.append(title, info);
    row.onclick = async event => {
      if (event.shiftKey || event.metaKey || event.ctrlKey) {
        event.preventDefault(); extendSelection(noteId, event); return;
      }
      // 先把高亮画出来再换编辑器内容，点下去马上有反馈；切换失败再退回原来的选中。
      const previous = selectedNotes, previousAnchor = selectionAnchor, before = getBook().data;
      selectedNotes = new Set([noteId]); selectionAnchor = noteId; renderSelection();
      await new Promise<void>(resolve => requestAnimationFrame(() => setTimeout(resolve, 0)));
      if (!await actions.select(noteId)) {
        if (selectedNotes.size === 1 && selectedNotes.has(noteId)) { selectedNotes = previous; selectionAnchor = previousAnchor; renderSelection(); }
        return;
      }
      selectedNotes = new Set([noteId]); selectionAnchor = noteId;
      const after = getBook().data;
      // 只换了当前笔记时列表内容没变，不用整列重建（几百行加缩略图）。
      if (after.notes === before.notes && after.folders === before.folders && displayedLibrary === before) {
        displayedLibrary = after; selectionActive = after.activeId; renderSelection();
        const location = document.querySelector('#note-location');
        const current = getBook().current;
        if (location) location.textContent = (current ? currentFolderNames.get(current.folderId) : undefined) ?? '';
      } else refresh();
      if (!mobile || tablet?.matches) list.querySelector<HTMLElement>(`[data-note-id="${CSS.escape(noteId)}"]`)?.focus({ preventScroll: true });
      if (mobile) { if (page !== 'folders') navigate('note'); return; }
      if (innerWidth <= 900 && layout.columns !== 'note') changeLayout('notes');
    };
    row.oncontextmenu = event => {
      event.preventDefault();
      void openNoteRowMenu(noteId, event.clientX, event.clientY, { preview: touchMenus.has(event) });
    };
    return row;
  }
  function updateNoteRow(
    row: HTMLButtonElement,
    note: Note,
    date: (timestamp: number, previous?: number) => string,
    fullDate: Intl.DateTimeFormat,
    previous: number | undefined,
    hideSummary: boolean,
    folderNames: Map<string, string>,
  ) {
    const selected = String(selectedNotes.has(note.id));
    if (row.getAttribute('aria-selected') !== selected) row.setAttribute('aria-selected', selected);
    const title = row.querySelector<HTMLElement>('.note-row-title')!;
    const titleText = noteTitle(note) + (note.conflictOf ? '（冲突副本）' : '');
    if (title.textContent !== titleText) title.textContent = titleText;
    const info = row.querySelector<HTMLElement>('.note-row-info')!;
    const stamp = info.querySelector<HTMLElement>('.note-row-date')!;
    const time = stamp.querySelector('time')!;
    const timestamp = order.key === 'createdAt' ? note.createdAt : note.updatedAt;
    const iso = new Date(timestamp).toISOString();
    const dateText = date(timestamp, previous);
    const fullText = fullDate.format(timestamp);
    if (time.dateTime !== iso) time.dateTime = iso;
    if (time.textContent !== dateText) time.textContent = dateText;
    if (time.title !== fullText) { time.title = fullText; time.setAttribute('aria-label', fullText); }
    // 已分享的笔记在日期前放一个弱化的链接图标。
    const shared = isShared(note);
    const sharedIcon = stamp.querySelector('.note-row-shared');
    if (shared) {
      if (!sharedIcon) stamp.prepend(createLucideIcon(document, LinkIcon, 'note-row-shared'));
      if (row.dataset.shared === undefined) { row.dataset.shared = ''; row.setAttribute('aria-description', '已分享'); }
    } else {
      sharedIcon?.remove();
      if (row.dataset.shared !== undefined) { delete row.dataset.shared; row.removeAttribute('aria-description'); }
    }
    // 列表项分三行：标题独占一行，第二行是时间和摘要，第三行是所在文件夹。
    // 桌面上时间和摘要之间只留空隙，手机上保留「·」。
    if (!hideSummary) {
      const summaryText = noteSummary(note);
      let summary = info.querySelector<HTMLElement>('.note-row-summary');
      if (!summary) {
        if (mobile) {
          const separator = document.createElement('span'); separator.ariaHidden = 'true'; separator.textContent = '·';
          info.append(separator);
        }
        summary = document.createElement('span'); summary.className = 'note-row-summary';
        info.append(summary);
      }
      if (summary.textContent !== summaryText) summary.textContent = summaryText;
    } else {
      while (stamp.nextSibling) stamp.nextSibling.remove();
    }
    // 已经在这个文件夹里浏览时，文件夹那一行就不用再显示了。
    const showFolder = mobile || folderId !== note.folderId;
    const existingFolder = row.querySelector<HTMLElement>('.note-row-folder');
    if (showFolder) {
      const folderName = folderNames.get(note.folderId) ?? '';
      if (existingFolder) {
        const folderLabel = existingFolder.lastElementChild;
        if (folderLabel && folderLabel.textContent !== folderName) folderLabel.textContent = folderName;
      } else {
        const location = document.createElement('span'); location.className = 'note-row-folder';
        const icon = folderIconTemplate.cloneNode(true);
        const folderLabel = document.createElement('span'); folderLabel.textContent = folderName;
        location.append(icon, folderLabel); info.after(location);
      }
    } else {
      existingFolder?.remove();
    }
    const picture = actions.thumbnail?.(note);
    const hasPlaceholder = row.querySelector('.asset-image-placeholder') !== null;
    if (picture) {
      if (row.dataset.picture !== picture || hasPlaceholder) {
        cleanupThumbnail(note.id);
        // 任何一篇笔记保存后笔记库版本号都会变，缩略图地址里的 v= 也跟着变。
        // 还是同一张图时沿用原来的 <img> 只换 src，新图加载完之前浏览器继续显示旧图，列表不会闪。
        const sameImage = !hasPlaceholder && row.dataset.picture !== undefined &&
          withoutRevision(row.dataset.picture) === withoutRevision(picture);
        let image = sameImage ? row.querySelector<HTMLImageElement>('img.note-row-thumbnail') : null;
        for (const el of row.querySelectorAll('.note-row-thumbnail')) if (el !== image) el.remove();
        if (!image) {
          image = document.createElement('img'); image.className = 'note-row-thumbnail';
          image.alt = ''; image.loading = 'lazy'; image.decoding = 'async'; image.draggable = false;
          // 图片读不到时只去掉缩略图，行本身照常显示。
          const failed = image;
          failed.onerror = () => { failed.remove(); delete row.dataset.thumbnail; };
          row.append(image);
        }
        row.dataset.thumbnail = ''; row.dataset.picture = picture;
        const cleanup = actions.mountThumbnail?.(note, image, row, picture);
        if (cleanup) thumbnailCleanups.set(note.id, cleanup);
        else image.src = picture;
      }
    } else if (row.dataset.picture !== undefined || row.dataset.thumbnail !== undefined || row.querySelector('.note-row-thumbnail')) {
      cleanupThumbnail(note.id);
      for (const el of row.querySelectorAll('.note-row-thumbnail')) el.remove();
      delete row.dataset.thumbnail; delete row.dataset.picture;
    }
  }
  function archivedFolderGroup() {
    const book = getBook(), archived = book.trashedFolders;
    // 移到笔记库废纸篓的文件夹：App 移动端和网页客户端都在这里恢复（桌面 App 用的是系统废纸篓）
    if ((mobile || book.server) && trash && archived.length) {
      const group = document.createElement('section'), heading = document.createElement('h3');
      heading.className = 'notes-year'; heading.textContent = uiText('folders');
      group.append(heading);
      for (const name of archived) {
        if (search.value && !name.toLocaleLowerCase().includes(search.value.trim().toLocaleLowerCase())) continue;
        const row = document.createElement('div'), title = document.createElement('span'), restore = document.createElement('button');
        row.className = 'trash-folder-row';
        title.textContent = name;
        restore.type = 'button'; restore.className = 'button quiet-button button-touch';
        restore.textContent = translatedLabel('恢复文件夹'); restore.ariaLabel = formatLabel('恢复文件夹 {name}', { name });
        restore.onclick = () => {
          void changeFolder(() => getBook().folderAction('restore-folder', null, name))
            .catch(reason => actions.error(reason instanceof Error ? reason.message : String(reason)));
        };
        row.append(createLucideIcon(document, FolderIcon, 'sidebar-icon'), title, restore);
        group.append(row);
      }
      if (group.childElementCount > 1) return group;
    }
  }
  function emptyNotice() {
    let empty = list.querySelector<HTMLElement>(':scope > p.notes-empty');
    if (!empty) { empty = document.createElement('p'); empty.className = 'notes-empty'; }
    empty.textContent = uiText(search.value.trim() ? 'noMatch' : trash ? 'emptyTrash' : 'noNotes');
    return empty;
  }
  function refresh() {
    clearTimeout(searchTimer); searchTimer = undefined; lastSearchRefresh = performance.now();
    const now = new Date();
    listDay = now.toDateString();
    updateToday();
    const book = getBook();
    if (displayedLibrary !== book.data) {
      displayedLibrary = book.data;
      actions.libraryChanged?.();
    }
    shell.toggleAttribute('data-gallery', useGallery());
    syncGalleryNote();
    // 画廊浏览时别处换了当前笔记（快速打开、新建、今日笔记），说明用户要看这篇，切到笔记。
    const active = book.data.activeId;
    if (!quietSelect && activeSeen !== undefined && active && active !== activeSeen) showGalleryNote();
    activeSeen = active;
    const allNotes = uiText('allNotes');
    const folderNames = new Map(book.data.folders.map(folder => [folder.id, folder.id === 'default' || folder.path === '' ? allNotes : folder.name]));
    currentFolderNames = folderNames;
    const location = document.querySelector('#note-location');
    if (memoFilter && !hasMemos()) closeMemos();
    if (memoFilter) { memoTitle(); actions.memoView?.refresh(); }
    else if (location) location.textContent = (book.current ? folderNames.get(book.current.folderId) : undefined) ?? '';
    if (actions.noteWindow) return;
    const listTop = list.scrollTop, foldersTop = folders.scrollTop;
    $('#new-folder-button').hidden = book.external;
    if (editFolders) editFolders.hidden = book.external;
    if (treeRoot !== book.root) {
      treeRoot = book.root;
      expanded = new Set(readFolderIds(expansionKey())); folderOrder = readFolderIds(folderOrderKey());
      clearNoteList();
    }
    if (folderId && !folderNames.has(folderId)) { folderId = null; trash = false; }
    const previous = folders.querySelector<HTMLElement>('.folder-row[aria-pressed=true]');
    if (folderId && previous?.dataset.folderId === folderId && previous.dataset.folderPath !== book.data.folders.find(folder => folder.id === folderId)?.path) revealAncestors(folderId);
    const focusedNote = (document.activeElement as HTMLElement | null)?.closest<HTMLElement>('[data-note-id]')?.dataset.noteId;
    // 正在侧栏里改文件夹名时不重建列表，否则输入框会被换掉；改完会再刷新一次。
    const renaming = Boolean(folders.querySelector('.renaming:not([data-committing]) .rename-folder'));
    const memoId = hasMemos() ? findMemoFolder(book.data)?.id : undefined;
    const focusedMemo = (document.activeElement as HTMLElement | null)?.dataset.memoFilter;
    const focusedHeading = document.activeElement instanceof HTMLElement && folderHeading.contains(document.activeElement) ? document.activeElement : undefined;
    let activeCount = 0, trashedCount = 0, memoCount = 0;
    for (const note of book.data.notes) {
      if (note.trashed) trashedCount++;
      else if (note.folderId === memoId) memoCount++;
      else activeCount++;
    }
    if (!renaming) {
      if (!hasMemos() || mobile) {
        if (folderHeading.parentElement === folders) folders.before(folderHeading);
      }
      folders.replaceChildren();
      if (hasMemos()) folders.append(memoRows(memoCount));
      if (hasMemos() && !mobile) folders.append(folderHeading);
      folders.append(folderRow(null, allNotes, activeCount));
    }
    const counts = folderNoteCounts(book.data);
    if (!renaming) {
      const folderFragment = document.createDocumentFragment();
      for (const { folder, depth, hasChildren } of folderRows(libraryFolders(), expanded, folderOrder)) {
        const entry = document.createElement('div'); entry.className = 'folder-entry';
        const row = folderRow(folder.id, folder.name, counts.get(folder.id) ?? 0);
        row.style.setProperty('--folder-depth', String(depth)); entry.style.setProperty('--folder-depth', String(depth));
        entry.append(row);
        if (hasChildren) {
          row.setAttribute('aria-expanded', String(expanded.has(folder.id)));
          const disclosure = document.createElement('button'); disclosure.type = 'button'; disclosure.className = 'folder-disclosure';
          disclosure.ariaLabel = formatLabel(expanded.has(folder.id) ? '折叠文件夹 {name}' : '展开文件夹 {name}', { name: folder.name }); disclosure.setAttribute('aria-expanded', String(expanded.has(folder.id)));
          disclosure.innerHTML = '<svg viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m4 2 4 4-4 4"/></svg>';
          disclosure.onclick = () => { void toggleFolder(folder.id); };
          entry.append(disclosure);
        }
        if (!mobile && !editingFolders() && !book.external) {
          // 鼠标移到行上时，计数的位置换成「⋯」，打开和右键相同的菜单。
          const more = document.createElement('button'); more.type = 'button'; more.className = 'folder-row-more';
          more.tabIndex = -1; more.ariaHidden = 'true'; more.title = translatedLabel('文件夹选项');
          more.innerHTML = '<svg viewBox="0 0 17 17" aria-hidden="true"><circle cx="8.5" cy="8.5" r="7.6" fill="none" stroke="currentColor" stroke-width="1.1"/><circle cx="5.1" cy="8.5" r="1.05" fill="currentColor"/><circle cx="8.5" cy="8.5" r="1.05" fill="currentColor"/><circle cx="11.9" cy="8.5" r="1.05" fill="currentColor"/></svg>';
          more.onclick = event => openFolderMenu(row, { anchor: more, keyboard: event.detail === 0 });
          entry.append(more);
        }
        folderFragment.append(entry);
      }
      const trashRow = folderRow(null, uiText('trash'), trashedCount, true);
      trashRow.dataset.trash = 'true'; folderFragment.append(trashRow);
      folders.append(folderFragment);
      if (focusedMemo) [...folders.querySelectorAll<HTMLElement>('[data-memo-filter]')].find(row => row.dataset.memoFilter === focusedMemo)?.focus({ preventScroll: true });
      else focusedHeading?.focus({ preventScroll: true });
    }
    const notes = notesIn(folderId);
    const scope = JSON.stringify([book.root, folderId, trash, search.value]);
    if (selectionBook !== book || selectionScope !== scope || selectionActive !== book.data.activeId) {
      selectedNotes = new Set([book.data.activeId]);
      selectionAnchor = book.data.activeId;
    }
    selectionBook = book; selectionScope = scope; selectionActive = book.data.activeId;
    const visibleIds = new Set(notes.map(note => note.id));
    selectedNotes = new Set([...selectedNotes].filter(id => visibleIds.has(id)));
    if (selectionAnchor && !visibleIds.has(selectionAnchor)) selectionAnchor = null;
    const name = trash ? uiText('trash') : (folderId ? folderNames.get(folderId) : undefined) ?? allNotes;
    $('#notes-heading').textContent = name;
    const locale = document.documentElement.lang || 'zh-CN';
    $('#notes-count').textContent = uiText('notesCount').replace('{count}', notes.length.toLocaleString(locale));
    list.toggleAttribute('data-show-folders', !folderId);
    // 正在列表里改笔记名时不重建列表，否则输入框会被换掉；改完会再刷新一次。
    if (list.querySelector('.note-row[data-renaming=""]')) return;
    if (useGallery()) {
      for (const id of [...thumbnailCleanups.keys()]) cleanupThumbnail(id);
      const top: Element[] = [];
      const archivedGroup = archivedFolderGroup();
      if (archivedGroup) top.push(archivedGroup);
      top.push(notes.length ? gallery.canvas : emptyNotice());
      syncChildren(list, top);
      gallery.render(notes.length ? groupNotes(notes, { ...order, grouped: groupsByDate(groupingKey()) }, now, locale, true) : [], !folderId || trash);
      if (focusedNote) gallery.reveal(focusedNote, true);
      if (mobile) { list.scrollTop = listTop; folders.scrollTop = foldersTop; }
      return;
    }
    if (gallery.canvas.isConnected) gallery.clear();
    const existingRows = new Map<string, HTMLButtonElement>();
    for (const row of list.querySelectorAll<HTMLButtonElement>('.note-row[data-note-id]')) {
      const id = row.dataset.noteId;
      if (id) existingRows.set(id, row);
    }
    const existingSections = new Map<string, HTMLElement>();
    for (const section of list.querySelectorAll<HTMLElement>(':scope > section[role="group"]')) {
      const label = section.getAttribute('aria-label') ?? '';
      if (!existingSections.has(label)) existingSections.set(label, section);
    }
    const desiredTopLevel: Element[] = [];
    const archivedGroup = archivedFolderGroup();
    if (archivedGroup) desiredTopLevel.push(archivedGroup);
    const date = noteListDate(now, locale);
    const fullDate = new Intl.DateTimeFormat(locale, { dateStyle: 'medium', timeStyle: 'short' });
    const hideSummary = localStorage.getItem(hideSummaryKey) === 'true';
    for (const { label, notes: grouped } of groupNotes(notes, { ...order, grouped: groupsByDate(groupingKey()) }, now, locale, true)) {
      let previous: number | undefined;
      let group = existingSections.get(label);
      if (group) {
        existingSections.delete(label);
      } else {
        group = document.createElement('section'); group.role = 'group'; group.setAttribute('aria-label', label);
      }
      const desiredChildren: Element[] = [];
      if (label) {
        let heading = group.querySelector<HTMLElement>(':scope > h3.notes-year');
        if (!heading) { heading = document.createElement('h3'); heading.className = 'notes-year'; }
        if (heading.textContent !== label) heading.textContent = label;
        desiredChildren.push(heading);
      }
      for (const note of grouped) {
        let row = existingRows.get(note.id);
        if (row) existingRows.delete(note.id);
        else row = createNoteRow(note.id);
        updateNoteRow(row, note, date, fullDate, previous, hideSummary, folderNames);
        const timestamp = order.key === 'createdAt' ? note.createdAt : note.updatedAt;
        if (!mobile && label && order.key !== 'title') previous = timestamp;
        desiredChildren.push(row);
      }
      syncChildren(group, desiredChildren);
      desiredTopLevel.push(group);
    }
    for (const id of existingRows.keys()) cleanupThumbnail(id);
    if (!notes.length) desiredTopLevel.push(emptyNotice());
    syncChildren(list, desiredTopLevel);
    if (focusedNote) {
      const target = list.querySelector<HTMLElement>(`[data-note-id="${CSS.escape(focusedNote)}"]`);
      if (target && document.activeElement !== target) target.focus({ preventScroll: true });
    }
    if (mobile) { list.scrollTop = listTop; folders.scrollTop = foldersTop; }
  }
  const newNoteFolder = (target = folderId) => target ?? getBook().data.folders[0].id;
  // 新笔记建好就打开，光标在正文里，标题就是正文第一行。
  async function newNote(title = '', targetFolder = folderId) {
    if (!await folderMenu.finishRename()) return;
    if (!title && actions.blankNote?.()) {
      closeMemos(); refresh();
      if (mobile) navigate('note');
      actions.focusEditor?.();
      return;
    }
    if (!await actions.create(newNoteFolder(targetFolder), title)) return;
    closeMemos();
    folderId = targetFolder; trash = false; search.value = '';
    if (mobile) {
      refresh(); navigate('note');
      actions.focusEditor?.();
    } else {
      refresh(); list.scrollTop = 0;
      if (innerWidth <= 900 && layout.columns !== 'note') changeLayout('notes');
    }
  }
  async function newFolder(parentId = 'default') {
    if (getBook().external) { actions.error('临时文件模式不管理文件夹，请返回笔记库操作'); return; }
    if (!await folderMenu.finishRename()) return;
    if (!await actions.save()) return;
    newFolderParent = parentId;
    if (!mobile) {
      // 先建一个「新建文件夹」，选中它，并在侧栏里直接改名（名称已全选）。
      const { folders: all } = getBook().data;
      const parent = all.find(folder => folder.id === parentId);
      const prefix = [parent?.path ?? (parentId === 'default' ? '' : parent?.name)].filter(Boolean).map(path => `${path}/`).join('');
      const taken = new Set(all.map(folder => (folder.path ?? folder.name).toLocaleLowerCase()));
      let name = '新建文件夹';
      for (let count = 2; taken.has((prefix + name).toLocaleLowerCase()); count++) name = `新建文件夹 ${count}`;
      let created = '';
      try {
        await changeFolder(async () => { created = await getBook().createFolder(name, parentId); });
      } catch (reason) { actions.error(reason instanceof Error ? reason.message : String(reason)); return; }
      if (!created) return;
      revealAncestors(created);
      if (await selectFolder(created)) folderMenu.rename(created);
      return;
    }
    $('#folder-dialog-title').textContent = parentId === 'default' ? translatedLabel('app.newMarkdownFolder') : translatedLabel('新建子文件夹');
    folderError.textContent = ''; folderName.value = ''; createFolder.disabled = true; dialog.showModal(); folderName.focus();
  }
  $('#folder-form').onsubmit = async event => {
    event.preventDefault();
    if (!await actions.save()) return;
    try {
      await changeFolder(async () => { await getBook().createFolder(folderName.value, newFolderParent); });
      dialog.close();
    } catch (error) {
      folderError.textContent = error instanceof DOMException ? translatedLabel('保存失败，文件夹尚未创建') : error instanceof Error ? error.message : '文件夹创建失败';
      folderName.focus();
    }
  };
  $('#cancel-folder').onclick = () => dialog.close();
  $('#new-folder-button').onclick = () => { void newFolder(); };
  const listMore = $<HTMLButtonElement>('#list-more-button');
  listMore.onclick = event => {
    const keyForGrouping = groupingKey();
    const currentGrouping = groupsByDate(keyForGrouping);
    const update = (patch: Partial<NoteOrder>) => {
      const next = { ...order, ...patch };
      localStorage.setItem(orderKey, JSON.stringify(next)); order = next;
      refresh(); list.scrollTop = 0;
    };
    const views: MenuItem[] = externalWindow || actions.noteWindow ? [] : [
      { text: '以列表显示', icon: createLucideIcon(document, ListIcon, ''), checked: !galleryView, run: () => setView(false) },
      { text: '以画廊显示', icon: createLucideIcon(document, LayoutGrid, ''), checked: galleryView, run: () => setView(true) },
      { text: '' },
    ];
    void showMenu([
      ...views,
      { text: '排序方式', icon: createLucideIcon(document, ArrowUpDown, ''), items: [
        ...([['updatedAt', '修改日期'], ['createdAt', '创建日期'], ['title', '标题']] as const)
          .map(([key, text]) => ({ text, checked: order.key === key, run: () => update({ key }) })),
        { text: '' },
        ...[false, true].map(reverse => ({ text: (order.key === 'title' ? ['升序', '降序'] : ['最新在前', '最早在前'])[Number(reverse)], checked: order.reverse === reverse, run: () => update({ reverse }) })),
      ] },
      { text: '按日期分组', icon: createLucideIcon(document, CalendarDays, ''), enabled: order.key !== 'title', items: [true, false].map(grouped =>
        ({ text: grouped ? '开启' : '关闭', checked: currentGrouping === grouped, run: () => {
          localStorage.setItem(keyForGrouping, String(grouped));
          refresh();
        } })) },
      { text: uiText('hideNoteSummaries'), enabled: !useGallery(), checked: localStorage.getItem(hideSummaryKey) === 'true', run: () => {
        localStorage.setItem(hideSummaryKey, String(localStorage.getItem(hideSummaryKey) !== 'true')); refresh();
      } },
      ...(!mobile && !getBook().external ? [{ text: '' }, { text: '新建文件夹', icon: createLucideIcon(document, FolderPlus, ''), run: () => newFolder() }] : []),
    ], { anchor: listMore, keyboard: event.detail === 0, label: '列表选项', onError: actions.error });
  };
  $('#new-note-button').onclick = $('#new-empty-note').onclick = () => { void newNote(); };
  search.addEventListener('keydown', event => { if (event.key === 'Enter' && !event.isComposing) { event.preventDefault(); void newNote(search.value); } });
  const searchButton = document.querySelector<HTMLButtonElement>('#library-search-button');
  const focusSearch = () => {
    if (mobile) navigate('notes');
    else if (layout.columns === 'note') changeLayout('notes');
    notesPane.dataset.searching = ''; search.focus();
  };
  if (searchButton) searchButton.onclick = () => { if (!actions.quickOpen?.()) focusSearch(); };
  search.addEventListener('blur', () => { if (!search.value) delete notesPane.dataset.searching; });
  const edge = document.createElement('glass-progressive-blur');
  edge.className = 'notes-scroll-edge';
  edge.setAttribute('edge', 'top'); edge.setAttribute('blur', '20'); edge.setAttribute('layers', '6');
  const wash = document.createElement('div'); wash.className = 'notes-scroll-wash'; wash.ariaHidden = 'true';
  notesToolbar.before(edge, wash);
  if (!mobile) {
    notesToolbar.prepend($('.notes-summary'));
    const scrollTimers = new WeakMap<Element, ReturnType<typeof setTimeout>>();
    shell.addEventListener('scroll', event => {
      const pane = event.target;
      if (!(pane instanceof HTMLElement) || !pane.matches('#folder-list, #notes-list, #document-column .cm-scroller')) return;
      pane.toggleAttribute('data-scrolling', true);
      clearTimeout(scrollTimers.get(pane));
      scrollTimers.set(pane, setTimeout(() => pane.removeAttribute('data-scrolling'), 700));
    }, { capture: true, passive: true });
    let frame = 0;
    const markStuck = () => {
      frame = 0;
      const scrolled = list.scrollTop > 0;
      const headings = [...list.querySelectorAll<HTMLElement>('.notes-year')];
      // 读阶段：集中读取几何信息，避免与写属性交替触发强制同步布局。
      const listTop = list.getBoundingClientRect().top + (parseFloat(getComputedStyle(list).paddingTop) || 0);
      const paneTop = notesPane.getBoundingClientRect().top;
      const headingTop = headings.length ? (parseFloat(getComputedStyle(headings[0]).top) || 0) : 0;
      const threshold = listTop + headingTop + 0.5;
      const atTop = new Set<HTMLElement>();
      let current: HTMLElement | undefined;
      let currentBottom = 0;
      if (scrolled) {
        for (const heading of headings) {
          const rect = heading.getBoundingClientRect();
          if (rect.top <= threshold) {
            atTop.add(heading);
            current = heading;
            currentBottom = rect.bottom;
          }
        }
      }
      // 写阶段：批量更新属性与 CSS 变量。
      for (const heading of headings) {
        heading.toggleAttribute('data-stuck', heading === current);
        heading.toggleAttribute('data-covered', heading !== current && atTop.has(heading));
      }
      // 标题栏和吸顶的分组标题共用一片渐进模糊，延伸到细线下方 14px。
      if (current) notesPane.style.setProperty('--notes-edge', `${Math.round(currentBottom - paneTop + 14)}px`);
      else notesPane.style.removeProperty('--notes-edge');
    };
    list.addEventListener('scroll', () => { frame ||= requestAnimationFrame(markStuck); }, { passive: true });
    new MutationObserver(() => { frame ||= requestAnimationFrame(markStuck); }).observe(list, { childList: true });
  }
  toggle.onclick = event => {
    if (shell.inert) return;
    if (mobile) return navigate(page === 'memos' ? 'folders' : 'notes');
    changeLayout(externalWindow || innerWidth <= 900 ? 'cycle' : layout.columns === 'note' ? 'notes' : 'folders');
    if (externalWindow && event.detail > 0) toggle.blur();
  };
  foldersBack.onclick = () => navigate('folders');
  toggle.onpointerdown = event => event.preventDefault();
  $('#sidebar-backdrop').onclick = () => changeLayout('notes');
  // 搜索每输入一个字都要重建列表。空闲时第一下立即刷新，连续输入时最多每 100ms 刷新一次，最后一下一定会刷新。
  search.oninput = event => {
    if ((event as InputEvent).isComposing) return;
    triggerRustSearch();
    const wait = lastSearchRefresh + 100 - performance.now();
    if (wait <= 0) refresh();
    else { clearTimeout(searchTimer); searchTimer = setTimeout(refresh, wait); }
  };
  // compositionend also covers IMEs that do not emit a final input event.
  search.addEventListener('compositionend', () => { triggerRustSearch(); refresh(); });
  // Keep WebKit from blurring/saving and replacing the clicked row before its click arrives.
  $('#library-sidebar').addEventListener('pointerdown', event => {
    if (event.pointerType !== 'touch' && !(event.target as HTMLElement).closest('input') && (event.target as HTMLElement).closest('button')) event.preventDefault();
  });
  const touchMenus = new WeakSet<Event>();
  async function openNoteRowMenu(id: string, x: number, y: number, surface: { preview?: boolean; keyboard?: boolean }) {
    if (document.body.dataset.libraryBusy === 'true' || !await actions.save()) return;
    if (!selectedNotes.has(id)) {
      selectedNotes = new Set([id]); selectionAnchor = id; renderSelection();
    }
    await contextMenu(id, x, y, surface);
  }
  if (!mobile) {
    // 桌面上按住笔记拖到侧栏文件夹，效果和「移动到…」相同。用指针事件自己做，WebView 里的原生拖放各平台表现不一。
    type NoteDrag = { id: string; pointerId: number; x: number; y: number; ghost?: HTMLElement; lift?: HTMLElement; target?: HTMLElement; expandTimer?: number; scroll?: number };
    // 拖动卡片的几何：拿起后缩到 0.72 倍，左上角放在光标右下 (10, 8)。
    const liftedTransform = 'translate(10px, 8px) scale(0.72)';
    const calmMotion = () => !canAnimate(document.documentElement);
    // 拿起卡片用一个略带回弹的弹簧，落定后轻轻顶一下，比固定曲线更像被捏起来。
    const liftMotion = springEasing(0.32, 0.8);
    const noteRowOf = (id: string) => list.querySelector<HTMLElement>(`[data-note-id="${CSS.escape(id)}"]`);
    const clearSources = () => { for (const row of list.querySelectorAll('[data-drag-source]')) row.removeAttribute('data-drag-source'); };
    // 卡片做成原来那一行的样子：多选时后面叠两层，右上角标篇数。
    const createGhost = (ids: string[], x: number, y: number) => {
      const row = noteRowOf(ids.includes(drag!.id) ? drag!.id : ids[0]), box = row?.getBoundingClientRect();
      const ghost = document.createElement('div'), lift = document.createElement('div'), stack = document.createElement('div'), card = document.createElement('div');
      ghost.className = 'note-drag-ghost'; ghost.ariaHidden = 'true';
      lift.className = 'note-drag-lift'; stack.className = 'note-drag-stack'; card.className = 'note-drag-card';
      card.style.width = `${Math.round(Math.min(box?.width ?? 260, 300))}px`;
      if (row?.classList.contains('gallery-card')) {
        // 画廊卡片的尺寸写在画廊容器的变量上，拿出来单独显示要带上。
        const style = getComputedStyle(row);
        card.classList.add('note-drag-gallery-card');
        for (const name of ['--gallery-thumb-height', '--gallery-card-width']) card.style.setProperty(name, style.getPropertyValue(name));
      }
      if (row) card.append(...[...row.children].map(child => child.cloneNode(true)));
      else {
        const note = getBook().data.notes.find(note => note.id === drag!.id);
        const title = document.createElement('span'); title.className = 'note-row-title'; title.textContent = note ? noteTitle(note) : '';
        card.append(title);
      }
      for (const depth of [2, 1]) {
        if (ids.length <= depth) continue;
        const layer = document.createElement('div'); layer.className = 'note-drag-layer'; layer.style.setProperty('--layer', String(depth));
        stack.append(layer);
      }
      stack.append(card);
      if (ids.length > 1) {
        const badge = document.createElement('span'); badge.className = 'note-drag-badge';
        badge.textContent = ids.length > 99 ? '99+' : String(ids.length);
        stack.append(badge);
      }
      lift.append(stack); ghost.append(lift);
      ghost.style.transform = `translate(${x}px, ${y}px)`;
      // 和菜单一样挂在 <html> 下，避免触发 body:has(...) 的整页样式重算。
      document.documentElement.append(ghost);
      if (calmMotion() || !box) lift.style.transform = liftedTransform;
      else lift.animate([
        { transform: `translate(${box.left - x}px, ${box.top - y}px) scale(1)` },
        { transform: liftedTransform },
      ], { ...liftMotion, fill: 'forwards' });
      for (const id of ids) noteRowOf(id)?.setAttribute('data-drag-source', '');
      return { ghost, lift };
    };
    // 放下：卡片缩进光标处消失。取消：飞回原来那一行再淡出。
    const settleGhost = (current: NoteDrag, moved: boolean) => {
      const { ghost, lift } = current;
      if (!ghost || !lift) return;
      // 放下时保持悬停时的缩小，免得卡片边缩走边往回弹；取消时恢复原大小再飞回去。
      if (!moved) ghost.removeAttribute('data-over');
      if (calmMotion()) { ghost.remove(); clearSources(); return; }
      const from = getComputedStyle(lift).transform;
      const row = moved ? null : noteRowOf(current.id), box = row?.getBoundingClientRect();
      const listBox = list.getBoundingClientRect();
      const home = box && box.bottom > listBox.top && box.top < listBox.bottom;
      let animation: Animation;
      if (moved) animation = lift.animate([
        { transform: from, opacity: 1 }, { transform: 'translate(0, 0) scale(0.12)', opacity: 0 },
      ], { duration: 180, easing: 'cubic-bezier(0.4, 0, 1, 1)', fill: 'forwards' });
      else if (home) {
        const to = `translate(${box.left - current.x}px, ${box.top - current.y}px) scale(1)`;
        animation = lift.animate([
          { transform: from, opacity: 1 }, { transform: to, opacity: 1, offset: 0.85 }, { transform: to, opacity: 0 },
        ], { duration: 260, easing: 'cubic-bezier(0.2, 0.8, 0.2, 1)', fill: 'forwards' });
      } else animation = lift.animate([
        { transform: from, opacity: 1 }, { transform: from + ' scale(0.8)', opacity: 0 },
      ], { duration: 150, easing: 'ease-out', fill: 'forwards' });
      if (moved) clearSources();
      void animation.finished.catch(() => undefined).then(() => { ghost.remove(); if (!moved) clearSources(); });
    };
    // 放进文件夹后，目标文件夹的图标轻轻弹一下，告诉用户落在了哪里。
    // 连续放进同一个文件夹时从当前大小接着弹，不会跳回原大小重播。
    const bounceFolder = (folderId: string) =>
      bounce(folders.querySelector<HTMLElement>(`.folder-row[data-folder-id="${CSS.escape(folderId)}"] .sidebar-icon`));
    let drag: NoteDrag | undefined, swallowClick = false;
    const dropTarget = (x: number, y: number) => {
      const hit = document.elementFromPoint(x, y) as HTMLElement | null;
      const row = hit?.closest<HTMLElement>('.folder-row') ?? hit?.closest('.folder-entry')?.querySelector<HTMLElement>('.folder-row');
      if (!row || !folders.contains(row) || !row.dataset.folderId || row.dataset.trash || row.dataset.memoFilter) return undefined;
      return contextMenu.movableNotes(drag!.id, row.dataset.folderId).length ? row : undefined;
    };
    const setTarget = (row: HTMLElement | undefined) => {
      if (!drag || drag.target === row) return;
      drag.target?.removeAttribute('data-drop-target');
      window.clearTimeout(drag.expandTimer); drag.expandTimer = undefined;
      drag.target = row;
      drag.ghost?.toggleAttribute('data-over', Boolean(row));
      if (!row) return;
      row.setAttribute('data-drop-target', '');
      // 停在折叠的文件夹上一会儿就展开，方便放进子文件夹。
      const id = row.dataset.folderId!;
      if (row.getAttribute('aria-expanded') === 'false') drag.expandTimer = window.setTimeout(() => {
        if (!drag || drag.target?.dataset.folderId !== id) return;
        expanded.add(id); saveExpansion(); refresh();
        drag.target = undefined; setTarget(folders.querySelector<HTMLElement>(`.folder-row[data-folder-id="${CSS.escape(id)}"]`) ?? undefined);
      }, 700);
    };
    // 指针靠近文件夹列表上下边缘时持续滚动，文件夹多时也能拖到下面。
    const autoScroll = (x: number, y: number) => {
      if (!drag) return;
      cancelAnimationFrame(drag.scroll ?? 0); drag.scroll = undefined;
      const box = folders.getBoundingClientRect(), edge = 28;
      const speed = y < box.top + edge ? -(box.top + edge - y) : y > box.bottom - edge ? y - (box.bottom - edge) : 0;
      if (!speed || x < box.left || x > box.right || y < box.top - edge || y > box.bottom + edge) return;
      const step = () => {
        if (!drag) return;
        folders.scrollTop += Math.max(-12, Math.min(12, speed / 2));
        setTarget(dropTarget(drag.x, y));
        drag.scroll = requestAnimationFrame(step);
      };
      drag.scroll = requestAnimationFrame(step);
    };
    const endDrag = (drop: boolean) => {
      const current = drag;
      if (!current) return;
      drag = undefined;
      cancelAnimationFrame(current.scroll ?? 0); window.clearTimeout(current.expandTimer);
      current.target?.removeAttribute('data-drop-target');
      document.documentElement.removeAttribute('data-note-dragging');
      if (!current.ghost) return;
      swallowClick = true; window.setTimeout(() => { swallowClick = false; });
      const folder = drop && document.body.dataset.libraryBusy !== 'true' ? current.target?.dataset.folderId : undefined;
      settleGhost(current, Boolean(folder));
      if (!folder) return;
      void contextMenu.moveNotes(current.id, folder).then(() => bounceFolder(folder))
        .catch(reason => actions.error(reason instanceof Error ? reason.message : String(reason)));
    };
    list.addEventListener('pointerdown', event => {
      if (event.button !== 0 || event.pointerType === 'touch' || event.shiftKey || event.metaKey || event.ctrlKey || getBook().external) return;
      const id = (event.target as HTMLElement).closest<HTMLElement>('[data-note-id]')?.dataset.noteId;
      if (id) drag = { id, pointerId: event.pointerId, x: event.clientX, y: event.clientY };
    });
    document.addEventListener('pointermove', event => {
      if (!drag || event.pointerId !== drag.pointerId) return;
      if (!drag.ghost) {
        if (Math.hypot(event.clientX - drag.x, event.clientY - drag.y) < 5 || document.body.dataset.libraryBusy === 'true' || folders.offsetParent === null) return;
        const ids = selectedNotes.has(drag.id) ? [...selectedNotes] : [drag.id];
        Object.assign(drag, createGhost(ids, event.clientX, event.clientY));
        document.documentElement.setAttribute('data-note-dragging', '');
      }
      drag.x = event.clientX; drag.y = event.clientY;
      drag.ghost!.style.transform = `translate(${event.clientX}px, ${event.clientY}px)`;
      setTarget(dropTarget(event.clientX, event.clientY));
      autoScroll(event.clientX, event.clientY);
    });
    document.addEventListener('pointerup', event => { if (drag?.pointerId === event.pointerId) endDrag(true); });
    document.addEventListener('pointercancel', event => { if (drag?.pointerId === event.pointerId) endDrag(false); });
    window.addEventListener('blur', () => endDrag(false));
    document.addEventListener('keydown', event => {
      if (event.key === 'Escape' && drag?.ghost) { event.preventDefault(); event.stopPropagation(); endDrag(false); }
    }, true);
    // 拖完松手会补发一次 click，不能让它把笔记选中或切换文件夹。
    document.addEventListener('click', event => {
      if (swallowClick) { swallowClick = false; event.preventDefault(); event.stopImmediatePropagation(); }
    }, true);
  }
  if (mobile) {
    let press: { pointerId: number; x: number; y: number; timer: number } | undefined;
    let held = false;
    function cancelPress() { if (press) window.clearTimeout(press.timer); press = undefined; }
    function sameRow(row: Element, hit: Element | null) {
      const next = hit?.closest<HTMLElement>('.note-row, .gallery-card, .folder-row'), { noteId, folderId, trash } = (row as HTMLElement).dataset;
      return next && next.dataset.noteId === noteId && next.dataset.folderId === folderId && next.dataset.trash === trash ? next : undefined;
    }
    document.addEventListener('pointerdown', event => {
      cancelPress(); held = false;
      if (!event.isPrimary || event.pointerType !== 'touch') return;
      const row = (event.target as HTMLElement).closest('.note-row, .gallery-card, .folder-row');
      if (!row || row.matches('[data-memo-filter]') || !$('#library-sidebar').contains(row)) return;
      const { pointerId, clientX: x, clientY: y } = event;
      const timer = window.setTimeout(() => {
        press = undefined;
        // 同步时侧栏会整列重建，按住的那一行可能已被换掉，按坐标找回同一行。
        const target = row.isConnected ? row : sameRow(row, document.elementFromPoint(x, y));
        if (!target) return;
        target.dispatchEvent(new PointerEvent('contextmenu', { bubbles: true, cancelable: true, clientX: x, clientY: y, pointerType: 'touch' }));
      }, 450);
      press = { pointerId, x, y, timer };
    }, true);
    document.addEventListener('pointermove', event => {
      if (press?.pointerId === event.pointerId && Math.hypot(event.clientX - press.x, event.clientY - press.y) > 10) cancelPress();
    }, true);
    for (const type of ['pointerup', 'pointercancel'] as const) document.addEventListener(type, cancelPress, true);
    $('#library-sidebar').addEventListener('contextmenu', event => {
      const touch = Boolean(press) || 'pointerType' in event && event.pointerType === 'touch';
      cancelPress();
      if (held) { event.preventDefault(); event.stopImmediatePropagation(); }
      if (touch) { touchMenus.add(event); held = true; }
    }, true);
    document.addEventListener('click', event => {
      if (held && event.detail) { held = false; event.preventDefault(); event.stopImmediatePropagation(); }
    }, true);
  }
  $('#folder-pane').oncontextmenu = async event => {
    if (getBook().external) { event.preventDefault(); return; }
    if ((event.target as HTMLElement).closest('input')) return;
    event.preventDefault();
    if ((event.target as HTMLElement).closest('.sidebar-brand, .folder-toolbar')) return;
    const row = (event.target as HTMLElement).closest<HTMLElement>('.folder-row') ?? (event.target as HTMLElement).closest('.folder-entry')?.querySelector<HTMLElement>('.folder-row');
    await openFolderMenu(row, { at: { x: event.clientX, y: event.clientY } }, touchMenus.has(event));
  };
  async function openFolderMenu(row: HTMLElement | null | undefined, position: Pick<MenuOptions, 'anchor' | 'at' | 'keyboard'>, preview = false) {
    if (getBook().external || row?.dataset.memoFilter || editingFolders() && !row?.dataset.folderId) return;
    // 同步期间可以直接打开并执行文件夹菜单操作，仅在本地库互斥写入（libraryBusy）时拦截。
    if (document.body.dataset.libraryBusy === 'true') return;
    const id = row?.dataset.folderId || null;
    if (!await folderMenu.finishRename() || !await actions.save()) return;
    const target = getBook().data.folders.find(folder => folder.id === id);
    const type = row?.dataset.trash === 'true' ? 'trash' : !target ? 'all' : target.id === 'default' || target.path === '' ? 'root' : 'folder';
    await folderMenu.open(id, type, Boolean(row), position, editingFolders(), preview);
  }
  $('#notes-pane').addEventListener('contextmenu', event => {
    if (!(event.target as HTMLElement).closest('input')) event.preventDefault();
  });
  document.addEventListener('contextmenu', event => { if (document.body.dataset.libraryBusy === 'true') event.preventDefault(); }, true);
  $('#folder-pane').addEventListener('keydown', event => {
    if ((event.target as HTMLElement).closest('input') || event.isComposing) return;
    const row = document.activeElement?.closest<HTMLElement>('.folder-row') ?? document.activeElement?.closest('.folder-entry')?.querySelector<HTMLElement>('.folder-row');
    if (!row) return;
    if (!event.metaKey && !event.ctrlKey && ['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End'].includes(event.key)) {
      event.preventDefault();
      const id = row.dataset.folderId, item = folderRows(libraryFolders(), expanded, folderOrder).find(item => item.folder.id === id);
      if (event.key === 'ArrowLeft') {
        if (row.dataset.memoFilter === 'all' && memoExpanded) toggleMemos();
        else if (row.dataset.memoFilter && row.dataset.memoFilter !== 'all') folders.querySelector<HTMLElement>('[data-memo-filter="all"]')?.focus();
        else if (id && expanded.has(id)) void toggleFolder(id);
        else if (item?.parentId) {
          const parent = folders.querySelector<HTMLButtonElement>(`.folder-row[data-folder-id="${CSS.escape(item.parentId)}"]`);
          if (mobile) parent?.focus(); else parent?.click();
        }
      } else if (event.key === 'ArrowRight') {
        if (row.dataset.memoFilter === 'all' && row.hasAttribute('aria-expanded') && !memoExpanded) toggleMemos();
        else if (item?.hasChildren && !expanded.has(item.folder.id)) void toggleFolder(item.folder.id);
      } else {
        const rows = [...folders.querySelectorAll<HTMLButtonElement>('.folder-row')], index = rows.indexOf(row as HTMLButtonElement);
        const next = rows[event.key === 'Home' ? 0 : event.key === 'End' ? rows.length - 1 : Math.max(0, Math.min(rows.length - 1, index + (event.key === 'ArrowDown' ? 1 : -1)))];
        if (mobile || row.dataset.memoFilter || next?.dataset.memoFilter) next?.focus(); else next?.click();
      }
      return;
    }
    if (event.key === 'ContextMenu' || event.key === 'F10' && event.shiftKey) {
      event.preventDefault();
      const box = row.getBoundingClientRect();
      void openFolderMenu(row, { at: { x: box.left + 20, y: box.top + 20 }, keyboard: true });
      return;
    }
    const command = event.metaKey || event.ctrlKey;
    if (event.key === 'F6' && event.shiftKey || command && getBook().root && (event.altKey && event.key.toLowerCase() === 'r' || event.key.toLowerCase() === 'j' || event.shiftKey && event.key === 'Backspace')) {
      event.preventDefault();
      const id = row.dataset.folderId || null;
      if (event.key === 'F6') {
        if (id) folderMenu.rename(id);
      } else {
        const isTrash = row.dataset.trash === 'true';
        if (event.altKey && !id && !isTrash || !event.altKey && event.key.toLowerCase() === 'j' && isTrash || event.key === 'Backspace' && (!id || id === 'default')) return;
        void changeFolder(() => getBook().folderAction(event.altKey ? 'reveal' : event.key.toLowerCase() === 'j' ? 'terminal' : 'trash', isTrash ? 'trash' : id)).catch(reason => actions.error(String(reason)));
      }
    }
  });
  // 画廊里点卡片之间或下面的空白处，取消所有选中，和系统备忘录一样。
  list.addEventListener('click', event => {
    if (!useGallery() || mobile || event.defaultPrevented) return;
    const target = event.target as HTMLElement;
    if (target.closest('.gallery-card, button, a, input')) return;
    if (!selectedNotes.size) return;
    selectedNotes = new Set(); selectionAnchor = null; renderSelection();
  });
  list.onkeydown = event => {
    if (event.isComposing) return;
    if ((event.key === 'F10' && event.shiftKey) || event.key === 'ContextMenu') {
      const row = document.activeElement?.closest<HTMLElement>('[data-note-id]');
      if (row) {
        event.preventDefault(); const box = row.getBoundingClientRect();
        void openNoteRowMenu(row.dataset.noteId!, box.left + 20, box.top + 20, { keyboard: true });
      }
      return;
    }
    if (useGallery()) {
      const current = document.activeElement?.closest<HTMLElement>('.gallery-card')?.dataset.noteId;
      if (!current || !['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End'].includes(event.key)) return;
      event.preventDefault();
      const next = gallery.neighbor(current, event.key as GalleryKey);
      if (!next) return;
      if (event.shiftKey) extendSelection(next, event);
      else { selectedNotes = new Set([next]); selectionAnchor = next; renderSelection(); gallery.reveal(next, true); }
      return;
    }
    const rows = [...list.querySelectorAll<HTMLButtonElement>('[data-note-id]')];
    const index = rows.findIndex(row => row === document.activeElement);
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key) || !rows.length) return;
    event.preventDefault();
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? rows.length - 1 : Math.max(0, Math.min(rows.length - 1, index + (event.key === 'ArrowDown' ? 1 : -1)));
    if (event.shiftKey) {
      extendSelection(rows[next].dataset.noteId!, event);
      rows[next].scrollIntoView?.({ block: 'nearest' });
    } else if (mobile && !tablet?.matches) rows[next].focus(); else rows[next].click();
  };
  document.addEventListener('keydown', event => {
    if (actions.noteWindow || event.isComposing || document.querySelector('dialog[open]')) return;
    if (event.key === 'Escape') {
      if (event.defaultPrevented) return;
      if (mobile && page !== 'folders') navigate(page === 'note' && !wideMobile() ? 'notes' : 'folders');
      else if (!mobile && innerWidth <= 900 && (memoFilter ? memoFolders : layout.columns !== 'note')) changeLayout('notes');
    }
    if (!event.metaKey && !event.ctrlKey) return;
    if (event.key.toLowerCase() === 'n') { event.preventDefault(); if (event.shiftKey) newFolder(); else newNote(); }
    if (event.key === '1' || event.key === '2') {
      event.preventDefault();
      if (mobile) navigate(event.key === '1' ? 'folders' : 'notes');
      else changeLayout(event.key === '1' ? 'folders' : 'notes');
    }
    if (event.key.toLowerCase() === 'f' && event.shiftKey) {
      event.preventDefault();
      if (mobile && notesPane.inert) {
        if (page === 'note') window.addEventListener('popstate', () => { search.focus(); search.select(); }, { once: true });
        navigate('notes');
      } else if (!mobile && layout.columns === 'note') changeLayout('notes');
      notesPane.dataset.searching = ''; search.focus(); search.select();
    }
  });
  if (mobile) {
    if (!restored) history.replaceState({ ...history.state, ...routeState('folders') }, '');
    window.addEventListener('popstate', event => {
      if (event.state?.settings) return;
      const route = event.state?.qingyuNavigation as MobileRoute | undefined;
      const next = route?.page ?? 'folders';
      if (next === page) return;
      if (page === 'note' && !wideMobile()) void actions.save();
      if (route && next !== 'folders' && (route.folderId !== folderId || route.trash !== trash)) {
        folderId = route.folderId; trash = route.trash; search.value = ''; list.scrollTop = 0; refresh();
      }
      renderMobile(next, true);
    });
    tablet?.addEventListener('change', () => renderMobile(page));
    renderMobile(page);
  } else {
    window.addEventListener('resize', fitDesktopLayout);
    fitDesktopLayout();
  }
  /**
   * 保存一篇笔记后只更新它那一行。列表顺序、分组、缩略图都没变时就地改标题、时间和摘要，
   * 否则整列刷新。打字时每次自动保存都会走这里，不能每次都把几百行重建一遍。
   */
  function noteSaved(id: string) {
    const book = getBook(), note = book.data.notes.find(entry => entry.id === id);
    const row = list.querySelector<HTMLElement>(`[data-note-id="${CSS.escape(id)}"]`);
    // 画廊只挂着看得见的卡片，整体刷新也只重画这几张。
    if (!note || !row || actions.noteWindow || search.value.trim() || useGallery()) { refresh(); return; }
    const now = new Date(), locale = document.documentElement.lang || 'zh-CN';
    if (now.toDateString() !== listDay) { refresh(); return; }
    const groups = groupNotes(notesIn(folderId), { ...order, grouped: groupsByDate(groupingKey()) }, now, locale, true);
    const expected = groups.flatMap(({ label, notes }) => notes.map(entry => `${label}\n${entry.id}`));
    const shown = noteRows().map(entry => `${entry.closest('section')?.getAttribute('aria-label') ?? ''}\n${entry.dataset.noteId}`);
    const picture = actions.thumbnail?.(note) ?? '';
    if (expected.join('\0') !== shown.join('\0') || (row.dataset.picture ?? '') !== picture) {
      refresh(); return;
    }
    if (displayedLibrary !== book.data) { displayedLibrary = book.data; actions.libraryChanged?.(); }
    const title = row.querySelector('.note-row-title');
    if (title) title.textContent = noteTitle(note) + (note.conflictOf ? '（冲突副本）' : '');
    const summary = row.querySelector('.note-row-summary');
    if (summary) summary.textContent = noteSummary(note);
    // 下一行的时间要和这一行比是不是同一天，所以一起重算。
    const group = groups.find(({ notes }) => notes.some(entry => entry.id === id))!;
    const index = group.notes.findIndex(entry => entry.id === id);
    const stampOf = (entry: Note) => order.key === 'createdAt' ? entry.createdAt : entry.updatedAt;
    const date = noteListDate(now, locale), full = new Intl.DateTimeFormat(locale, { dateStyle: 'medium', timeStyle: 'short' });
    for (const position of [index, index + 1]) {
      const entry = group.notes[position];
      const time = entry && list.querySelector<HTMLTimeElement>(`[data-note-id="${CSS.escape(entry.id)}"] time`);
      if (!time) continue;
      const before = !mobile && group.label && order.key !== 'title' && position > 0 ? stampOf(group.notes[position - 1]) : undefined;
      const timestamp = stampOf(entry);
      time.dateTime = new Date(timestamp).toISOString(); time.textContent = date(timestamp, before);
      time.title = full.format(timestamp); time.setAttribute('aria-label', time.title);
    }
  }
  refresh();
  return {
    noteSaved,
    updateDraftTitle(note: Note, resolvedTitle?: string) {
      const title = list.querySelector(`[data-note-id="${CSS.escape(note.id)}"] :is(.note-row-title, .gallery-title)`);
      if (title) title.textContent = (resolvedTitle ?? noteTitle(note)) + (note.conflictOf ? '（冲突副本）' : '');
    },
    refresh,
    /** 桌面图标长按菜单的入口：打开随记、新建笔记。 */
    openMemos: (filter: MemoFilter = allMemos) => openMemos(filter),
    newNote: () => newNote(),
    memoFilterChanged(filter: MemoFilter) {
      memoFilter = filter; memoTitle();
      const key = memoFilterId(filter);
      for (const row of folders.querySelectorAll<HTMLElement>('.folder-row')) row.ariaPressed = String(row.dataset.memoFilter === key);
    },
    async openConvertedMemo(id: string, target: string) {
      if (!await actions.select(id)) return;
      closeMemos();
      folderId = target === 'default' ? null : target;
      if (folderId) revealAncestors(folderId);
      trash = false; search.value = '';
      if (mobile) navigate('note');
      refresh();
      actions.focusEditor?.();
    },
    searchAll(query: string) {
      closeMemos();
      folderId = null; trash = false; search.value = query;
      triggerRustSearch(); refresh(); list.scrollTop = 0; focusSearch(); search.select();
    },
    openCurrent() {
      closeMemos();
      const note = getBook().current;
      if (!note) return;
      if (folderId && !notesIn(folderId, '', false).some(item => item.id === note.id)) {
        folderId = note.folderId;
        revealAncestors(folderId);
      }
      trash = false; search.value = ''; refresh();
      if (mobile) navigate('note');
      else if (useGallery()) showGalleryNote();
      else if (innerWidth <= 900 && layout.columns !== 'note') changeLayout('notes');
      if (useGallery()) gallery.reveal(note.id);
      else list.querySelector<HTMLElement>('[aria-selected=true]')?.scrollIntoView({ block: 'nearest' });
    },
    showCurrentMenu(anchor: HTMLButtonElement, keyboard: boolean) { const note = getBook().current; if (note) return contextMenu(note.id, 0, 0, { anchor, keyboard }); },
    showEditorMenu(id: string, event: MouseEvent, editorItems: MenuItem[]) {
      if (getBook().current?.id === id && !getBook().loadError && document.body.dataset.libraryBusy !== 'true') {
        return contextMenu(id, event.clientX, event.clientY, { editorItems, restoreFocus: actions.focusEditor });
      }
    },
    moveCurrentNote() { const note = getBook().current; if (note) return contextMenu(note.id, 0, 0, 'move'); },
    revealCurrent() { folderId = null; trash = Boolean(getBook().current?.trashed); search.value = ''; refresh(); },
    /** 安卓返回键：搜索中先退出搜索。 */
    cancelSearch: () => mobile && (page === 'memos' ? Boolean(actions.memoView?.closeSearch()) : page !== 'note' && endMobileSearch(true)),
  };
}
