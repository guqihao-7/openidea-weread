const main = document.querySelector("#main");
const banner = document.querySelector("#banner");
const who = document.querySelector("#who");
const sessionBadge = document.querySelector("#session-badge");
const accountRow = document.querySelector("#account-row");
const tabsBar = document.querySelector("#tabs");
const settingsPanel = document.querySelector("#settings-panel");
const fontValue = document.querySelector("#font-value");
const indentToggle = document.querySelector("#indent-toggle");
const syncToggle = document.querySelector("#sync-toggle");

const LINE_HEIGHTS = { compact: "1.6", normal: "1.9", loose: "2.2" };

const STORE_CATEGORIES = [
  { id: "rising", title: "飙升榜" },
  { id: "newbook", title: "新书榜" },
  { id: "general_novel_rising", title: "小说榜" },
  { id: "all", title: "总榜" },
  { id: "newrating_publish", title: "神作榜" },
  { id: "700000", title: "计算机" },
  { id: "200000", title: "历史" },
  { id: "300000", title: "文学" },
  { id: "800000", title: "心理" },
  { id: "1100000", title: "经济理财" },
  { id: "1000000", title: "个人成长" },
];

const state = {
  prefs: {
    fontSize: 18,
    fontFamily: "serif",
    lineHeight: "normal",
    theme: "auto",
    paper: false,
    indent: true,
    syncProgress: true,
    shelfGroup: "all",
    shelfSort: "recent",
  },
  loggedIn: false,
  name: "",
  hasRefreshToken: false,
  activeTab: "shelf", // "shelf" | "store" | "reader"
  loginMode: "qr", // "qr" | "cookie"
  qrSvg: "",
  qrHint: "",
  qrBlocked: false,
  books: [],
  archives: [],
  lastReadBookId: "",
  lastReading: null,
  shelfSearch: "",
  collapsedGroups: new Set(),
  // Bookstore state
  storeMode: "category", // "category" | "search"
  storeCategory: "rising",
  categoryCache: new Map(), // categoryId -> StoreBook[]
  storeQuery: "",
  storeBooks: [],
  storeTotal: 0,
  storeHasMore: false,
  storeNextMaxIdx: 0,
  storeLoading: false,
  // Reader state
  bookId: "",
  bookTitle: "",
  author: "",
  isMp: false,
  mpHasMore: false,
  mpNextOffset: 0,
  mpSource: "",
  mpDegraded: false,
  mpNotice: "",
  mpLoadingMore: false,
  chapters: [],
  chapterUid: 0,
  cloudChapterUid: 0,
  chapterData: null,
  tocOpen: false,
  tocFilter: "",
  notesOpen: false,
  notesSubTab: "mine", // "mine" | "chapter"
  notesLoading: false,
  notesList: [],
  thoughtsLoading: false,
  thoughtsList: [],
  thoughtsUid: 0,
  findOpen: false,
  findQuery: "",
  findHits: [],
  findIndex: -1,
  pdfModeBookId: "",
};

let pollGeneration = 0;
let nextReqId = 1;
const pendingReqs = {
  shelf: 0,
  book: 0,
  mpMore: 0,
  chapter: 0,
  pdf: 0,
  notes: 0,
  thoughts: 0,
  search: 0,
  category: 0,
};
let scrollTimer = 0;
let prefetchTimer = 0;

function isMpId(id) {
  return typeof id === "string" && id.startsWith("MP_WXS_");
}

function formatPublishDate(unixSecs) {
  if (!unixSecs || unixSecs <= 0) return "";
  const d = new Date(unixSecs * 1000);
  if (Number.isNaN(d.getTime())) return "";
  const now = new Date();
  const sameDay = (a, b) =>
    a.getFullYear() === b.getFullYear() &&
    a.getMonth() === b.getMonth() &&
    a.getDate() === b.getDate();
  if (sameDay(d, now)) return "今天";
  const yesterday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1);
  if (sameDay(d, yesterday)) return "昨天";
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const dd = String(d.getDate()).padStart(2, "0");
  if (d.getFullYear() === now.getFullYear()) return `${mm}-${dd}`;
  return `${d.getFullYear()}-${mm}-${dd}`;
}

function post(message, trackKey) {
  const reqId = nextReqId++;
  if (trackKey) pendingReqs[trackKey] = reqId;
  openidea.postMessage(JSON.stringify({ ...message, reqId }));
  return reqId;
}

function isStale(message, trackKey) {
  return message.reqId != null && pendingReqs[trackKey] && message.reqId !== pendingReqs[trackKey];
}

function showBanner(text, isError = false) {
  banner.hidden = !text;
  banner.textContent = text || "";
  banner.classList.toggle("error", !!isError);
}

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text != null) node.textContent = text;
  return node;
}

/* ==================== Shared Image Proxy & Cache ==================== */

const imageDataCache = new Map(); // url -> dataUrl or blobUrl
const imageErrorCache = new Map(); // url -> message
const imageChunks = new Map(); // url -> { mime, total, received, parts: string[] }
const imageQueue = []; // { url, kind }
const imageQueued = new Set(); // urls waiting in imageQueue (not yet dispatched)
const imageInFlight = new Set(); // urls currently in-flight to host
let imageActiveCount = 0;
const MAX_CONCURRENT_IMAGES = 2;

const imageObserver =
  typeof IntersectionObserver === "function"
    ? new IntersectionObserver(
        (entries) => {
          for (const entry of entries) {
            if (!entry.isIntersecting) continue;
            const node = entry.target;
            imageObserver.unobserve(node);
            const url = node.dataset.lazyUrl;
            const kind = node.dataset.lazyKind || "cover";
            if (url) enqueueImageFetch(url, false, kind);
          }
        },
        { root: main, rootMargin: "180px 0px" }
      )
    : null;

function observeLazyImage(node, url, kind) {
  if (!url || imageDataCache.has(url) || imageErrorCache.has(url)) return;
  if (!imageObserver) {
    enqueueImageFetch(url, false, kind);
    return;
  }
  node.dataset.lazyUrl = url;
  node.dataset.lazyKind = kind;
  imageObserver.observe(node);
}

function clearPendingImageQueue() {
  imageQueue.length = 0;
  imageQueued.clear();
  if (imageObserver) imageObserver.disconnect();
}

function base64ChunksToBlobUrl(chunks, mime) {
  try {
    const byteArrays = chunks.map((b64) => {
      const bin = window.atob(b64);
      const bytes = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i += 1) bytes[i] = bin.charCodeAt(i);
      return bytes;
    });
    const blob = new Blob(byteArrays, { type: mime || "image/jpeg" });
    return URL.createObjectURL(blob);
  } catch {
    return `data:${mime || "image/jpeg"};base64,${chunks.join("")}`;
  }
}

function clearImageMemoryCache() {
  for (const val of imageDataCache.values()) {
    if (typeof val === "string" && val.startsWith("blob:")) {
      try {
        URL.revokeObjectURL(val);
      } catch {}
    }
  }
  imageDataCache.clear();
  imageErrorCache.clear();
  imageChunks.clear();
  clearPendingImageQueue();
  cleanupPdfViewer();
  pdfBytesCache.clear();
  pdfChunks.clear();
}

// ── In-sidebar PDF.js Canvas Viewer (for user-imported CB_* raw PDFs) ──────
const MAX_CACHED_PDFS = 2;
const pdfBytesCache = new Map();
const pdfChunks = new Map();
let pdfjsLoaderPromise = null;
let pdfSessionCounter = 0;
let activePdf = null;

function base64ChunksToBytes(chunks) {
  const decoded = chunks.map((b64) => {
    const bin = window.atob(b64 || "");
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i += 1) bytes[i] = bin.charCodeAt(i);
    return bytes;
  });
  let totalLen = 0;
  for (const part of decoded) totalLen += part.length;
  const merged = new Uint8Array(totalLen);
  let offset = 0;
  for (const part of decoded) {
    merged.set(part, offset);
    offset += part.length;
  }
  return merged;
}

function cachePdfBytes(bookId, bytes) {
  if (!bookId || !bytes) return;
  if (pdfBytesCache.has(bookId)) pdfBytesCache.delete(bookId);
  pdfBytesCache.set(bookId, bytes);
  while (pdfBytesCache.size > MAX_CACHED_PDFS) {
    const oldest = pdfBytesCache.keys().next().value;
    if (oldest) pdfBytesCache.delete(oldest);
    else break;
  }
}

function formatBytesMiB(bytes) {
  if (!bytes || bytes <= 0) return "";
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

function cleanupPdfViewer() {
  pdfSessionCounter += 1;
  if (!activePdf) return;
  if (activePdf.observer) {
    try {
      activePdf.observer.disconnect();
    } catch {}
  }
  if (activePdf.pageObserver) {
    try {
      activePdf.pageObserver.disconnect();
    } catch {}
  }
  if (activePdf.doc) {
    try {
      activePdf.doc.destroy();
    } catch {}
  }
  activePdf = null;
}

function loadClassicScript(src) {
  return new Promise((resolve, reject) => {
    const existing = document.querySelector(`script[data-pdfjs-src="${src}"]`);
    if (existing) {
      if (existing.dataset.loaded === "1") {
        resolve();
        return;
      }
      existing.addEventListener("load", () => resolve(), { once: true });
      existing.addEventListener("error", () => reject(new Error(`加载脚本失败：${src}`)), {
        once: true,
      });
      return;
    }
    const script = document.createElement("script");
    script.src = src;
    script.async = false;
    script.dataset.pdfjsSrc = src;
    script.addEventListener(
      "load",
      () => {
        script.dataset.loaded = "1";
        resolve();
      },
      { once: true }
    );
    script.addEventListener(
      "error",
      () => {
        script.remove();
        reject(new Error(`无法加载 PDF 渲染组件（${src}），请先运行 npm ci && npm run build:web`));
      },
      { once: true }
    );
    document.head.append(script);
  });
}

async function loadPdfJsRuntime() {
  if (!pdfjsLoaderPromise) {
    pdfjsLoaderPromise = (async () => {
      const workerSrc = "./vendor/pdfjs/pdf.worker.min.js";
      const libSrc = "./vendor/pdfjs/pdf.min.js";
      await loadClassicScript(workerSrc);
      await loadClassicScript(libSrc);
      const pdfjs = globalThis.pdfjsLib;
      if (!pdfjs || typeof pdfjs.getDocument !== "function") {
        throw new Error("PDF.js 运行时未正确初始化");
      }
      pdfjs.GlobalWorkerOptions.workerSrc = workerSrc;
      return pdfjs;
    })().catch((err) => {
      pdfjsLoaderPromise = null;
      throw err;
    });
  }
  return pdfjsLoaderPromise;
}

function renderPdfError(hostEl, bookId, message) {
  if (!hostEl) return;
  cleanupPdfViewer();
  hostEl.replaceChildren();
  const card = el("div", "empty-card");
  card.append(
    el("strong", null, "未能直接渲染此 PDF"),
    el("p", "muted", message || "无法获取或解析原始 PDF 文件。"),
    el(
      "p",
      "muted pdf-hint",
      "提示：也可以在微信读书 App 或网页里对此书点「转为电子书」，之后即可在侧边栏使用自适应排版阅读。"
    )
  );
  const row = el("div", "row-actions");
  const retry = el("button", null, "重试加载 PDF");
  retry.addEventListener("click", () => mountPdfViewer(hostEl, bookId, true));
  const openWeb = el("button", "primary", "在浏览器中打开原版");
  openWeb.addEventListener("click", () => post({ type: "open-external", bookId }));
  row.append(retry, openWeb);
  card.append(row);
  hostEl.append(card);
}

function mountPdfViewer(hostEl, bookId, force = false) {
  if (!hostEl || !bookId) return;
  cleanupPdfViewer();
  hostEl.replaceChildren();
  hostEl.dataset.pdfBookId = bookId;

  if (!force && pdfBytesCache.has(bookId)) {
    renderPdfBytes(hostEl, bookId, pdfBytesCache.get(bookId));
    return;
  }

  pdfChunks.delete(bookId);
  const loading = el("div", "empty-card pdf-loading-card");
  const statusEl = el("p", "muted pdf-status", "正在下载原始 PDF…");
  loading.append(el("strong", null, "PDF 阅读模式"), statusEl);
  hostEl.append(loading);
  post({ type: "fetch-pdf", bookId }, "pdf");
}

async function renderPdfBytes(hostEl, bookId, bytes) {
  cleanupPdfViewer();
  const sessionId = ++pdfSessionCounter;
  hostEl.replaceChildren();
  const loading = el("div", "empty-card pdf-loading-card");
  const sizeLabel = formatBytesMiB(bytes.length);
  loading.append(
    el("strong", null, "PDF 阅读模式"),
    el("p", "muted pdf-status", sizeLabel ? `正在解析 PDF（${sizeLabel}）…` : "正在解析 PDF…")
  );
  hostEl.append(loading);

  let pdfjs;
  let doc;
  try {
    pdfjs = await loadPdfJsRuntime();
    if (sessionId !== pdfSessionCounter) return;
    const cMapUrl = new URL("./vendor/pdfjs/cmaps/", window.location.href).href;
    doc = await pdfjs.getDocument({
      data: bytes.slice(),
      cMapUrl,
      cMapPacked: true,
      useSystemFonts: true,
      disableFontFace: false,
      isEvalSupported: false,
    }).promise;
  } catch (err) {
    if (sessionId !== pdfSessionCounter) return;
    renderPdfError(hostEl, bookId, `PDF 解析失败：${err?.message || err}`);
    return;
  }

  if (sessionId !== pdfSessionCounter) {
    try {
      doc.destroy();
    } catch {}
    return;
  }

  const numPages = doc.numPages || 0;
  if (numPages <= 0) {
    try {
      doc.destroy();
    } catch {}
    renderPdfError(hostEl, bookId, "该 PDF 没有可显示的页面。");
    return;
  }

  const ctx = {
    id: sessionId,
    bookId,
    doc,
    numPages,
    zoom: 1.0,
    invert: false,
    currentPage: 1,
    observer: null,
    pageObserver: null,
    slots: [],
    renderedZoom: new Map(),
    renderQueue: [],
    rendering: false,
    pagesWrap: null,
    pageIndicator: null,
    zoomLabel: null,
    prevBtn: null,
    nextBtn: null,
  };
  activePdf = ctx;

  // Compute initial page aspect ratio from page 1 for stable placeholder heights.
  let defaultRatio = 1.414;
  try {
    const p1 = await doc.getPage(1);
    const vp1 = p1.getViewport({ scale: 1 });
    if (vp1.width > 0 && vp1.height > 0) defaultRatio = vp1.height / vp1.width;
  } catch {}
  if (sessionId !== pdfSessionCounter) return;

  hostEl.replaceChildren();
  const viewer = el("div", "pdf-viewer");

  // Compact sticky PDF toolbar
  const toolbar = el("div", "pdf-toolbar");
  const meta = el(
    "span",
    "pdf-meta",
    sizeLabel ? `PDF · ${numPages} 页 · ${sizeLabel}` : `PDF · ${numPages} 页`
  );

  const navGroup = el("div", "pdf-btn-group");
  const prevBtn = el("button", null, "‹");
  prevBtn.title = "上一页";
  const pageIndicator = el("span", "pdf-page-indicator", `1 / ${numPages}`);
  const nextBtn = el("button", null, "›");
  nextBtn.title = "下一页";
  navGroup.append(prevBtn, pageIndicator, nextBtn);

  const zoomGroup = el("div", "pdf-btn-group");
  const zoomOut = el("button", null, "−");
  zoomOut.title = "缩小";
  const zoomLabel = el("button", "pdf-zoom-reset", "100%");
  zoomLabel.title = "重置为适合宽度";
  const zoomIn = el("button", null, "+");
  zoomIn.title = "放大";
  const invertBtn = el("button", null, "反色");
  invertBtn.title = "暗色主题下反转 PDF 纸面颜色";
  zoomGroup.append(zoomOut, zoomLabel, zoomIn, invertBtn);

  toolbar.append(meta, navGroup, zoomGroup);

  const pagesWrap = el("div", "pdf-pages");
  viewer.append(toolbar, pagesWrap);
  hostEl.append(viewer);

  ctx.pagesWrap = pagesWrap;
  ctx.pageIndicator = pageIndicator;
  ctx.zoomLabel = zoomLabel;
  ctx.prevBtn = prevBtn;
  ctx.nextBtn = nextBtn;

  const updateNavUi = () => {
    pageIndicator.textContent = `${ctx.currentPage} / ${numPages}`;
    prevBtn.disabled = ctx.currentPage <= 1;
    nextBtn.disabled = ctx.currentPage >= numPages;
  };

  const scrollToPage = (pageNum) => {
    const clamped = Math.max(1, Math.min(numPages, pageNum));
    ctx.currentPage = clamped;
    updateNavUi();
    const slot = ctx.slots[clamped - 1];
    if (slot) slot.scrollIntoView({ behavior: "smooth", block: "start" });
  };

  prevBtn.addEventListener("click", () => scrollToPage(ctx.currentPage - 1));
  nextBtn.addEventListener("click", () => scrollToPage(ctx.currentPage + 1));

  const getBaseWidth = () => {
    const w = pagesWrap.clientWidth || hostEl.clientWidth || main.clientWidth - 28;
    return Math.max(240, w - 8);
  };

  const setupPageSlots = () => {
    const targetCssWidth = Math.round(getBaseWidth() * ctx.zoom);
    const estHeight = Math.max(180, Math.round(targetCssWidth * defaultRatio));
    pagesWrap.replaceChildren();
    ctx.slots = [];
    ctx.renderedZoom.clear();
    ctx.renderQueue = [];

    for (let p = 1; p <= numPages; p += 1) {
      const slot = el("div", "pdf-page-slot");
      slot.dataset.page = String(p);
      slot.style.width = `${targetCssWidth}px`;
      slot.style.minHeight = `${estHeight}px`;
      slot.append(el("span", "pdf-page-badge", `第 ${p} / ${numPages} 页`));
      pagesWrap.append(slot);
      ctx.slots.push(slot);
    }
  };

  const drainRenderQueue = async () => {
    if (ctx.rendering || ctx.id !== pdfSessionCounter) return;
    ctx.rendering = true;
    try {
      while (ctx.renderQueue.length > 0 && ctx.id === pdfSessionCounter) {
        const pageNum = ctx.renderQueue.shift();
        if (ctx.renderedZoom.get(pageNum) === ctx.zoom) continue;
        const slot = ctx.slots[pageNum - 1];
        if (!slot) continue;

        try {
          const page = await ctx.doc.getPage(pageNum);
          if (ctx.id !== pdfSessionCounter) return;
          const unscaled = page.getViewport({ scale: 1 });
          const targetCssWidth = Math.round(getBaseWidth() * ctx.zoom);
          const cssScale = targetCssWidth / Math.max(1, unscaled.width);
          const dpr = Math.min(window.devicePixelRatio || 1, 2);
          const cssViewport = page.getViewport({ scale: cssScale });
          const renderViewport = page.getViewport({ scale: cssScale * dpr });

          const canvas = document.createElement("canvas");
          canvas.className = "pdf-page-canvas";
          canvas.width = Math.max(1, Math.floor(renderViewport.width));
          canvas.height = Math.max(1, Math.floor(renderViewport.height));
          canvas.style.width = `${Math.round(cssViewport.width)}px`;
          canvas.style.height = `${Math.round(cssViewport.height)}px`;

          const renderCtx = canvas.getContext("2d", { alpha: false });
          if (renderCtx) {
            await page.render({ canvasContext: renderCtx, viewport: renderViewport }).promise;
          }
          if (ctx.id !== pdfSessionCounter) return;

          slot.style.width = `${Math.round(cssViewport.width)}px`;
          slot.style.minHeight = `${Math.round(cssViewport.height)}px`;
          slot.replaceChildren(canvas, el("span", "pdf-page-num", `${pageNum} / ${numPages}`));
          ctx.renderedZoom.set(pageNum, ctx.zoom);
        } catch (err) {
          if (ctx.id !== pdfSessionCounter) return;
          slot.replaceChildren(
            el("span", "pdf-page-badge", `第 ${pageNum} 页渲染失败：${err?.message || err}`)
          );
        }
      }
    } finally {
      ctx.rendering = false;
    }
  };

  const enqueuePageRender = (pageNum) => {
    if (ctx.renderedZoom.get(pageNum) === ctx.zoom) return;
    if (!ctx.renderQueue.includes(pageNum)) {
      ctx.renderQueue.push(pageNum);
    }
    drainRenderQueue();
  };

  const attachObservers = () => {
    if (ctx.observer) ctx.observer.disconnect();
    if (ctx.pageObserver) ctx.pageObserver.disconnect();

    if (typeof IntersectionObserver !== "undefined") {
      ctx.observer = new IntersectionObserver(
        (entries) => {
          for (const entry of entries) {
            if (!entry.isIntersecting) continue;
            const p = Number(entry.target.dataset.page);
            if (p >= 1) enqueuePageRender(p);
          }
        },
        { root: main, rootMargin: "500px 0px" }
      );
      ctx.pageObserver = new IntersectionObserver(
        (entries) => {
          let bestPage = ctx.currentPage;
          let bestRatio = 0;
          for (const entry of entries) {
            if (entry.isIntersecting && entry.intersectionRatio >= bestRatio) {
              bestRatio = entry.intersectionRatio;
              bestPage = Number(entry.target.dataset.page) || bestPage;
            }
          }
          if (bestRatio > 0 && bestPage !== ctx.currentPage) {
            ctx.currentPage = bestPage;
            updateNavUi();
          }
        },
        { root: main, threshold: [0.15, 0.5, 0.85] }
      );
      for (const slot of ctx.slots) {
        ctx.observer.observe(slot);
        ctx.pageObserver.observe(slot);
      }
    } else {
      for (let p = 1; p <= Math.min(numPages, 5); p += 1) enqueuePageRender(p);
    }
    // Always kick off page 1 immediately so the first page paints right away.
    enqueuePageRender(1);
    if (numPages > 1) enqueuePageRender(2);
  };

  const applyZoom = (nextZoom) => {
    const clamped = Math.max(0.8, Math.min(2.4, Math.round(nextZoom * 10) / 10));
    if (clamped === ctx.zoom) return;
    const anchorPage = ctx.currentPage;
    ctx.zoom = clamped;
    zoomLabel.textContent = `${Math.round(ctx.zoom * 100)}%`;
    setupPageSlots();
    attachObservers();
    const slot = ctx.slots[anchorPage - 1];
    if (slot) slot.scrollIntoView({ behavior: "auto", block: "start" });
  };

  zoomOut.addEventListener("click", () => applyZoom(ctx.zoom - 0.2));
  zoomIn.addEventListener("click", () => applyZoom(ctx.zoom + 0.2));
  zoomLabel.addEventListener("click", () => applyZoom(1.0));
  invertBtn.addEventListener("click", () => {
    ctx.invert = !ctx.invert;
    invertBtn.classList.toggle("active", ctx.invert);
    pagesWrap.classList.toggle("pdf-invert", ctx.invert);
  });

  setupPageSlots();
  attachObservers();
  updateNavUi();
}

function enqueueImageFetch(url, force = false, kind = "cover") {
  if (!url) return;
  if (!force && (imageDataCache.has(url) || imageQueued.has(url) || imageInFlight.has(url))) return;
  if (force) {
    const prev = imageDataCache.get(url);
    if (typeof prev === "string" && prev.startsWith("blob:")) {
      try {
        URL.revokeObjectURL(prev);
      } catch {}
    }
    imageDataCache.delete(url);
    imageErrorCache.delete(url);
    imageChunks.delete(url);
  }
  if (!imageQueued.has(url) && !imageInFlight.has(url)) {
    imageQueued.add(url);
    const item = { url, kind };
    if (kind === "chapter") imageQueue.unshift(item);
    else imageQueue.push(item);
  }
  drainImageQueue();
}

function drainImageQueue() {
  while (imageActiveCount < MAX_CONCURRENT_IMAGES && imageQueue.length > 0) {
    const item = imageQueue.shift();
    if (!item || !item.url) continue;
    imageQueued.delete(item.url);
    if (imageDataCache.has(item.url) || imageInFlight.has(item.url)) continue;
    imageInFlight.add(item.url);
    imageActiveCount += 1;
    post({ type: "fetch-image", url: item.url, kind: item.kind });
  }
}

function populateCover(box, url, title, rank) {
  box.replaceChildren();
  const cached = url ? imageDataCache.get(url) : null;
  if (cached) {
    const img = document.createElement("img");
    img.src = cached;
    img.alt = title || "封面";
    box.append(img);
  } else {
    box.append(document.createTextNode((title || "书").trim().slice(0, 1)));
    if (url && !imageErrorCache.has(url)) {
      observeLazyImage(box, url, "cover");
    }
  }
  if (rank && rank > 0) {
    box.append(el("span", rank <= 3 ? "rank-tag top" : "rank-tag", String(rank)));
  }
}

function populateFigure(figure, url, alt) {
  figure.replaceChildren();
  const cached = imageDataCache.get(url);
  if (cached) {
    const img = document.createElement("img");
    img.className = "chapter-img";
    img.src = cached;
    img.alt = alt || "插图";
    img.title = "点击放大查看";
    img.addEventListener("click", () => openImageLightbox(cached, alt || ""));
    figure.append(img);
    if (alt) figure.append(el("figcaption", "chapter-caption", alt));
    return;
  }

  const errMsg = imageErrorCache.get(url);
  if (errMsg) {
    const box = el("div", "img-placeholder img-error-box");
    box.append(el("span", null, alt ? `${alt}（${errMsg}）` : errMsg));
    const actions = el("div", "img-error-actions");
    const retry = el("button", null, "重试加载");
    retry.addEventListener("click", () => {
      imageErrorCache.delete(url);
      populateFigure(figure, url, alt);
      enqueueImageFetch(url, true, "chapter");
    });
    const openBrowser = el("button", null, "浏览器看原图");
    openBrowser.addEventListener("click", () => {
      post({ type: "open-external", bookId: state.bookId || "" });
    });
    actions.append(retry, openBrowser);
    box.append(actions);
    figure.append(box);
    return;
  }

  figure.append(el("div", "img-placeholder", alt ? `正在加载插图：${alt}…` : "正在加载插图…"));
  observeLazyImage(figure, url, "chapter");
}

function refreshImagesForUrl(url) {
  for (const figure of document.querySelectorAll("figure.chapter-figure")) {
    if (figure.dataset.imgSrc === url) {
      populateFigure(figure, url, figure.dataset.imgAlt || "");
    }
  }
  for (const cover of document.querySelectorAll(".book-cover")) {
    if (cover.dataset.coverUrl === url) {
      const rank = Number(cover.dataset.rank || 0) || null;
      populateCover(cover, url, cover.dataset.title || "", rank);
    }
  }
}

function openImageLightbox(dataUrl, caption) {
  closeImageLightbox();
  const overlay = el("div", "lightbox");
  overlay.id = "image-lightbox";
  const closeBtn = el("button", "lightbox-close", "关闭 ×");
  closeBtn.addEventListener("click", closeImageLightbox);
  const img = document.createElement("img");
  img.className = "lightbox-img";
  img.src = dataUrl;
  img.alt = caption || "插图";
  img.addEventListener("click", (event) => {
    event.stopPropagation();
    img.classList.toggle("zoomed");
  });
  overlay.addEventListener("click", (event) => {
    if (event.target === overlay) closeImageLightbox();
  });
  overlay.append(closeBtn, img);
  if (caption) overlay.append(el("p", "lightbox-caption", caption));
  overlay.append(el("p", "lightbox-hint", "点击图片缩放 · Esc 关闭"));
  document.body.append(overlay);
}

function closeImageLightbox() {
  document.querySelector("#image-lightbox")?.remove();
}

/* ==================== Preferences & Chrome ==================== */

function applyPrefs() {
  const p = state.prefs;
  document.documentElement.style.setProperty("--read-size", `${p.fontSize}px`);
  document.documentElement.style.setProperty("--read-lh", LINE_HEIGHTS[p.lineHeight] || "1.9");
  document.body.dataset.theme = p.theme || "auto";
  document.body.dataset.font = p.fontFamily || "serif";
  document.body.classList.toggle("indent", p.indent !== false);

  fontValue.textContent = `${p.fontSize}px`;
  indentToggle.textContent = `首行缩进：${p.indent !== false ? "开" : "关"}`;
  syncToggle.textContent = `云端进度：${p.syncProgress !== false ? "开" : "关"}`;

  for (const btn of document.querySelectorAll("#font-family-group button")) {
    btn.classList.toggle("active-chip", btn.dataset.ff === (p.fontFamily || "serif"));
  }
  for (const btn of document.querySelectorAll("#theme-group button")) {
    btn.classList.toggle("active-chip", btn.dataset.theme === (p.theme || "auto"));
  }
  for (const btn of document.querySelectorAll("#lh-group button")) {
    btn.classList.toggle("active-chip", btn.dataset.lh === (p.lineHeight || "normal"));
  }
}

function savePrefs() {
  post({
    type: "save-prefs",
    fontSize: state.prefs.fontSize,
    fontFamily: state.prefs.fontFamily,
    lineHeight: state.prefs.lineHeight,
    theme: state.prefs.theme,
    indent: state.prefs.indent,
    syncProgress: state.prefs.syncProgress,
    shelfGroup: state.prefs.shelfGroup,
    shelfSort: state.prefs.shelfSort,
  });
}

function syncChrome() {
  const readerTab = document.querySelector("#tab-reader");
  readerTab.hidden = !state.bookId;
  for (const btn of tabsBar.querySelectorAll(".tab")) {
    btn.classList.toggle("active", btn.dataset.tab === state.activeTab);
  }
  accountRow.hidden = !state.loggedIn;
  if (state.loggedIn) {
    who.textContent = state.name || "已登录";
    sessionBadge.textContent = state.hasRefreshToken
      ? "会话支持自动续期"
      : "仅短期会话（导入含 wr_rt 的 Cookie 可自动续期）";
  }
}

function switchTab(tab) {
  clearPendingImageQueue();
  if (tab !== "reader") cleanupPdfViewer();
  state.activeTab = tab;
  syncChrome();
  if (tab === "store") {
    renderStore();
    if (state.storeMode === "category" && !state.categoryCache.has(state.storeCategory) && !state.storeLoading) {
      loadStoreCategory(state.storeCategory);
    }
  } else if (tab === "reader" && state.bookId) {
    if (state.chapterData) renderChapter(state.chapterData, false);
    else openBook({ id: state.bookId, title: state.bookTitle, author: state.author });
  } else {
    state.activeTab = "shelf";
    syncChrome();
    if (!state.loggedIn) {
      renderLogin();
    } else if (state.books.length > 0) {
      renderShelf();
    } else {
      main.replaceChildren(el("p", "muted", "正在加载书架…"));
      post({ type: "shelf" }, "shelf");
    }
  }
}

/* ==================== Login View ==================== */

function renderLogin() {
  if (state.activeTab !== "shelf") return;
  main.replaceChildren();
  const box = el("section", "login-box");

  const switcher = el("div", "login-switch");
  const qrBtn = el("button", state.loginMode === "qr" ? "active-chip" : "", "微信扫码登录");
  const ckBtn = el("button", state.loginMode === "cookie" ? "active-chip" : "", "导入 Cookie 登录");
  qrBtn.addEventListener("click", () => {
    state.loginMode = "qr";
    renderLogin();
    if (!state.qrSvg) post({ type: "start-login" });
  });
  ckBtn.addEventListener("click", () => {
    stopPoll();
    state.loginMode = "cookie";
    renderLogin();
  });
  switcher.append(qrBtn, ckBtn);
  box.append(switcher);

  if (state.loginMode === "qr") {
    const wrap = el("div", "center");
    if (state.qrSvg) {
      const img = document.createElement("img");
      img.className = "qr";
      img.id = "qr";
      img.alt = "微信读书登录二维码";
      img.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(state.qrSvg)}`;
      wrap.append(img);
    }
    wrap.append(el("p", "hint", state.qrHint || "正在获取登录二维码…"));
    wrap.append(
      el("p", "fine muted", "使用微信扫一扫确认登录。会话仅保存在本机插件存储里，不会写入系统浏览器。")
    );
    const row = el("div", "row-actions");
    const refresh = el("button", null, "刷新二维码");
    refresh.addEventListener("click", () => {
      state.qrBlocked = false;
      state.qrHint = "正在刷新二维码…";
      renderLogin();
      post({ type: "start-login" });
    });
    row.append(refresh);
    if (state.qrBlocked) {
      const toCookie = el("button", "primary", "改用 Cookie 登录");
      toCookie.addEventListener("click", () => {
        stopPoll();
        state.loginMode = "cookie";
        renderLogin();
      });
      row.append(toCookie);
    }
    wrap.append(row);
    const otpSlot = el("div");
    otpSlot.id = "otp";
    wrap.append(otpSlot);
    box.append(wrap);
  } else {
    const card = el("div", "cookie-card");
    card.append(el("strong", null, "从浏览器导入微信读书 Cookie"));
    const steps = el("ol", "cookie-steps");
    steps.append(
      el("li", null, "点击下方按钮在系统浏览器打开 weread.qq.com 并扫码登录。"),
      el("li", null, "按 F12 打开开发者工具 › Network，刷新页面后点任意 weread.qq.com 请求。"),
      el("li", null, "复制 Request Headers 中的整段 Cookie（需包含 wr_vid、wr_skey，含 wr_rt 可自动续期）粘贴到下方。")
    );
    const openWeb = el("button", null, "打开微信读书网页版");
    openWeb.addEventListener("click", () => post({ type: "open-external", bookId: "" }));

    const area = document.createElement("textarea");
    area.placeholder = "wr_vid=...; wr_skey=...; wr_rt=...";
    const submit = el("button", "primary", "验证并登录");
    const doImport = () => {
      const value = area.value.trim();
      if (!value) {
        showBanner("请先粘贴 Cookie 字符串", true);
        return;
      }
      submit.disabled = true;
      submit.textContent = "验证中…";
      showBanner("");
      post({ type: "login-cookie", cookie: value });
    };
    submit.addEventListener("click", doImport);
    area.addEventListener("keydown", (event) => {
      if ((event.metaKey || event.ctrlKey) && event.key === "Enter") doImport();
    });

    const row = el("div", "row-actions");
    row.append(submit, openWeb);
    card.append(steps, area, row);
    box.append(card);
  }

  main.append(box);
  syncChrome();
}

function renderOtp(hint) {
  const slot = document.querySelector("#otp");
  if (!slot) return;
  const wrap = el("div", "center");
  wrap.append(el("p", "hint", hint || "请输入验证码"));
  const input = document.createElement("input");
  input.type = "text";
  input.inputMode = "numeric";
  input.autocomplete = "one-time-code";
  input.placeholder = "输入微信读书验证码";
  const button = el("button", "primary", "确认验证码");
  const submit = () => post({ type: "poll", otp: input.value.trim() });
  button.addEventListener("click", submit);
  input.addEventListener("keydown", (event) => {
    if (event.key === "Enter") submit();
  });
  wrap.append(input, button);
  slot.replaceChildren(wrap);
  input.focus();
}

/* ==================== Shelf View ==================== */

function sortBooks(list) {
  const mode = state.prefs.shelfSort || "recent";
  const copy = [...list];
  if (mode === "progress") {
    copy.sort((a, b) => (b.progress ?? -1) - (a.progress ?? -1) || b.updated - a.updated);
  } else if (mode === "title") {
    copy.sort((a, b) => a.title.localeCompare(b.title, "zh-CN"));
  } else {
    copy.sort((a, b) => b.updated - a.updated || a.title.localeCompare(b.title, "zh-CN"));
  }
  return copy;
}

function buildBookBuckets(books) {
  const mode = state.prefs.shelfGroup || "all";
  if (mode === "all") return [{ key: "all", name: "", books }];
  if (mode === "books") {
    const onlyBooks = books.filter((b) => !isMpId(b.id));
    return onlyBooks.length > 0 ? [{ key: "books", name: "", books: onlyBooks }] : [];
  }
  if (mode === "mp") {
    const onlyMp = books.filter((b) => isMpId(b.id));
    return onlyMp.length > 0 ? [{ key: "mp", name: "", books: onlyMp }] : [];
  }
  if (mode === "status") {
    const reading = [];
    const unread = [];
    const done = [];
    for (const b of books) {
      if (b.finished || (b.progress != null && b.progress >= 100)) done.push(b);
      else if (b.progress != null && b.progress > 0) reading.push(b);
      else unread.push(b);
    }
    return [
      { key: "st-reading", name: `在读（${reading.length}）`, books: reading },
      { key: "st-unread", name: `未开始（${unread.length}）`, books: unread },
      { key: "st-done", name: `已读完（${done.length}）`, books: done },
    ].filter((g) => g.books.length > 0);
  }
  const byId = new Map(books.map((b) => [b.id, b]));
  const assigned = new Set();
  const buckets = [];
  for (const arc of state.archives) {
    const matched = [];
    for (const id of arc.bookIds || []) {
      const b = byId.get(id);
      if (b) {
        matched.push(b);
        assigned.add(id);
      }
    }
    if (matched.length > 0) {
      buckets.push({
        key: `arc-${arc.name}`,
        name: `${arc.name}（${matched.length}）`,
        books: sortBooks(matched),
      });
    }
  }
  const ungrouped = books.filter((b) => !assigned.has(b.id));
  if (ungrouped.length > 0) {
    buckets.push({ key: "arc-other", name: `未分组（${ungrouped.length}）`, books: ungrouped });
  }
  return buckets;
}

function renderBookCard(book) {
  const isMp = isMpId(book.id);
  const card = el("div", "book-card clickable");

  const cover = el("div", "book-cover");
  if (book.cover) cover.dataset.coverUrl = book.cover;
  cover.dataset.title = book.title || "";
  populateCover(cover, book.cover, book.title, null);

  const info = el("div", "book-info");
  const head = el("div", "book-head");
  const title = el("div", "book-title", book.title);
  head.append(title);
  if (!isMp) {
    const notesBtn = el("button", null, "笔记");
    notesBtn.title = "查看本书划线与想法";
    notesBtn.addEventListener("click", (event) => {
      event.stopPropagation();
      openBookNotesDirectly(book);
    });
    head.append(notesBtn);
  }

  const meta = el("div", "book-meta");
  if (isMp) meta.append(el("span", "badge", "公众号"));
  if (book.author) meta.append(el("span", null, book.author));
  if (!isMp) {
    if (book.finished || (book.progress != null && book.progress >= 100)) {
      meta.append(el("span", "badge accent", "已读完"));
    } else if (book.progress != null && book.progress > 0) {
      meta.append(el("span", "badge", `进度 ${book.progress}%`));
    } else {
      meta.append(el("span", null, "未开始"));
    }
  }

  info.append(head, meta);
  if (!isMp && book.progress != null && book.progress > 0) {
    const track = el("div", "progress-track");
    const fill = el("div", "progress-fill");
    fill.style.width = `${Math.min(100, book.progress)}%`;
    track.append(fill);
    info.append(track);
  }
  card.append(cover, info);
  card.addEventListener("click", () => openBook(book));
  return card;
}

function renderShelf() {
  if (state.activeTab !== "shelf") return;
  main.replaceChildren();
  const wrap = el("section", "shelf-wrap");

  const resumeSource =
    (state.lastReading && state.lastReading.bookId
      ? {
          id: state.lastReading.bookId,
          title: state.lastReading.bookTitle || "继续阅读",
          author: state.lastReading.author || "",
          chapterTitle: state.lastReading.title || "",
        }
      : null) ||
    (state.lastReadBookId
      ? (() => {
          const found = state.books.find((b) => b.id === state.lastReadBookId);
          return found ? { id: found.id, title: found.title, author: found.author, chapterTitle: "" } : null;
        })()
      : null);

  if (resumeSource) {
    const resume = el("div", "resume-card");
    const info = el("div", "resume-info");
    info.append(el("span", "muted", "上次阅读"), el("strong", null, resumeSource.title));
    if (resumeSource.chapterTitle) info.append(el("span", "muted", resumeSource.chapterTitle));
    const go = el("button", "primary", "继续阅读");
    go.addEventListener("click", () =>
      openBook({ id: resumeSource.id, title: resumeSource.title, author: resumeSource.author })
    );
    resume.append(info, go);
    wrap.append(resume);
  }

  const toolbar = el("div", "toolbar-row");
  const search = document.createElement("input");
  search.type = "search";
  search.placeholder = `筛选书架（${state.books.length} 项，按书名/作者）`;
  search.value = state.shelfSearch;
  const refresh = el("button", null, "刷新");
  refresh.addEventListener("click", () => {
    showBanner("正在同步书架…");
    post({ type: "shelf" }, "shelf");
  });
  toolbar.append(search, refresh);
  wrap.append(toolbar);

  const mpCount = state.books.filter((b) => isMpId(b.id)).length;
  const bookCount = state.books.length - mpCount;
  if (mpCount === 0 && (state.prefs.shelfGroup === "books" || state.prefs.shelfGroup === "mp")) {
    state.prefs.shelfGroup = "all";
  }

  const filterRow = el("div", "filter-row");
  const groupChips = el("div", "chip-row");
  const chipDefs = [
    ["all", "全部"],
    ...(mpCount > 0
      ? [
          ["books", `书籍 (${bookCount})`],
          ["mp", `公众号 (${mpCount})`],
        ]
      : []),
    ["archive", "云端分组"],
    ["status", "阅读状态"],
  ];
  for (const [key, label] of chipDefs) {
    const chip = el("button", state.prefs.shelfGroup === key ? "active-chip" : "", label);
    chip.addEventListener("click", () => {
      state.prefs.shelfGroup = key;
      savePrefs();
      renderShelf();
    });
    groupChips.append(chip);
  }

  const sortSelect = document.createElement("select");
  sortSelect.title = "排序方式";
  for (const [val, label] of [
    ["recent", "最近阅读"],
    ["progress", "阅读进度"],
    ["title", "按书名"],
  ]) {
    const opt = document.createElement("option");
    opt.value = val;
    opt.textContent = label;
    opt.selected = state.prefs.shelfSort === val;
    sortSelect.append(opt);
  }
  sortSelect.addEventListener("change", () => {
    state.prefs.shelfSort = sortSelect.value;
    savePrefs();
    renderShelf();
  });

  filterRow.append(groupChips, sortSelect);
  wrap.append(filterRow);

  const listWrap = el("div", "shelf-wrap");
  const drawList = () => {
    listWrap.replaceChildren();
    const q = state.shelfSearch.trim().toLowerCase();
    const filtered = sortBooks(
      q ? state.books.filter((b) => `${b.title} ${b.author}`.toLowerCase().includes(q)) : state.books
    );
    if (filtered.length === 0) {
      const empty = el("div", "empty-card");
      empty.append(
        el("p", "muted", state.books.length ? "没有匹配的书籍，试试其他关键词。" : "书架目前是空的，可以去「书城」逛榜单或搜书。")
      );
      if (!state.books.length) {
        const goStore = el("button", "primary", "去书城发现好书");
        goStore.addEventListener("click", () => switchTab("store"));
        empty.append(goStore);
      }
      listWrap.append(empty);
      return;
    }

    if (state.prefs.shelfGroup === "archive" && state.archives.length === 0) {
      listWrap.append(el("p", "muted", "微信读书账号中尚未建立分组（可在 App 或网页版创建分组后刷新）。"));
    }

    const buckets = buildBookBuckets(filtered);
    if (buckets.length === 0) {
      listWrap.append(el("p", "muted", "当前分类下没有匹配内容。"));
      return;
    }
    for (const bucket of buckets) {
      const block = el("div", "group-block");
      const forceExpand = !!q || buckets.length <= 4;
      const collapsed = !forceExpand && state.collapsedGroups.has(bucket.key);
      if (bucket.name) {
        const header = el("button", "group-header", `${collapsed ? "▸ " : "▾ "}${bucket.name}`);
        header.addEventListener("click", () => {
          if (state.collapsedGroups.has(bucket.key)) state.collapsedGroups.delete(bucket.key);
          else state.collapsedGroups.add(bucket.key);
          drawList();
        });
        block.append(header);
      }
      if (!collapsed) {
        const groupList = el("div", "book-list");
        for (const book of bucket.books) groupList.append(renderBookCard(book));
        block.append(groupList);
      }
      listWrap.append(block);
    }
  };

  search.addEventListener("input", () => {
    state.shelfSearch = search.value;
    drawList();
  });
  search.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && search.value) {
      search.value = "";
      state.shelfSearch = "";
      drawList();
    }
  });

  wrap.append(listWrap);
  main.append(wrap);
  drawList();
  syncChrome();
}

/* ==================== Bookstore View (Rankings + Search) ==================== */

function loadStoreCategory(categoryId, force = false) {
  state.storeMode = "category";
  state.storeCategory = categoryId;
  if (!force && state.categoryCache.has(categoryId)) {
    state.storeBooks = state.categoryCache.get(categoryId);
    state.storeLoading = false;
    renderStore();
    return;
  }
  state.storeLoading = true;
  state.storeBooks = [];
  renderStore();
  post({ type: "category-books", categoryId }, "category");
}

function renderStore() {
  if (state.activeTab !== "store") return;
  main.replaceChildren();
  const wrap = el("section", "shelf-wrap");

  const toolbar = el("div", "toolbar-row");
  const input = document.createElement("input");
  input.type = "search";
  input.placeholder = "搜索微信读书书城（书名 / 作者）";
  input.value = state.storeQuery;
  const searchBtn = el("button", "primary", "搜索");
  const runSearch = () => {
    const kw = input.value.trim();
    if (!kw) {
      state.storeQuery = "";
      loadStoreCategory(state.storeCategory);
      return;
    }
    state.storeMode = "search";
    state.storeQuery = kw;
    state.storeBooks = [];
    state.storeNextMaxIdx = 0;
    state.storeHasMore = false;
    state.storeLoading = true;
    renderStore();
    post({ type: "search-books", keyword: kw, maxIdx: 0 }, "search");
  };
  searchBtn.addEventListener("click", runSearch);
  input.addEventListener("keydown", (event) => {
    if (event.key === "Enter") runSearch();
    if (event.key === "Escape" && input.value) {
      input.value = "";
      state.storeQuery = "";
      loadStoreCategory(state.storeCategory);
    }
  });
  toolbar.append(input, searchBtn);
  if (state.storeMode === "search") {
    const backRank = el("button", null, "看榜单");
    backRank.addEventListener("click", () => {
      state.storeQuery = "";
      loadStoreCategory(state.storeCategory);
    });
    toolbar.append(backRank);
  }
  wrap.append(toolbar);

  // Category & ranking chips
  const chips = el("div", "store-chips");
  for (const cat of STORE_CATEGORIES) {
    const active = state.storeMode === "category" && state.storeCategory === cat.id;
    const chip = el("button", active ? "active-chip" : "", cat.title);
    chip.addEventListener("click", () => {
      state.storeQuery = "";
      loadStoreCategory(cat.id);
    });
    chips.append(chip);
  }
  wrap.append(chips);

  if (state.storeLoading && state.storeBooks.length === 0) {
    wrap.append(el("p", "muted", state.storeMode === "search" ? "正在搜索书城…" : "正在加载榜单…"));
    main.append(wrap);
    return;
  }

  if (state.storeBooks.length === 0) {
    const empty = el("div", "empty-card");
    empty.append(
      el(
        "p",
        "muted",
        state.storeMode === "search"
          ? `没有找到与“${state.storeQuery}”相关的图书。`
          : "榜单暂未加载出结果，可点击重试或直接输入书名搜索。"
      )
    );
    if (state.storeMode === "category") {
      const retry = el("button", null, "重试加载榜单");
      retry.addEventListener("click", () => loadStoreCategory(state.storeCategory, true));
      empty.append(retry);
    }
    wrap.append(empty);
    main.append(wrap);
    return;
  }

  if (state.storeMode === "search") {
    wrap.append(el("span", "muted", `找到约 ${state.storeTotal} 条结果，已显示 ${state.storeBooks.length} 本`));
  }

  const shelfIds = new Set(state.books.map((b) => b.id));
  const list = el("div", "book-list");

  for (const book of state.storeBooks) {
    const card = el("div", "book-card");

    const cover = el("div", "book-cover");
    if (book.cover) cover.dataset.coverUrl = book.cover;
    cover.dataset.title = book.title || "";
    const rankNum = state.storeMode === "category" ? book.rank || null : null;
    if (rankNum) cover.dataset.rank = String(rankNum);
    populateCover(cover, book.cover, book.title, rankNum);

    const info = el("div", "book-info");
    info.append(el("div", "book-title", book.title));
    const meta = el("div", "book-meta");
    if (book.author) meta.append(el("span", null, book.author));
    if (book.category) meta.append(el("span", "badge", book.category));
    if (book.rating) {
      const label = book.ratingTitle ? `${book.rating} · ${book.ratingTitle}` : `推荐值 ${book.rating}`;
      meta.append(el("span", "badge accent", label));
    }
    if (book.readingCount) {
      meta.append(el("span", null, `${book.readingCount.toLocaleString()} 人在读`));
    }
    info.append(meta);
    if (book.intro) {
      const intro = el("p", "store-intro", book.intro);
      intro.title = "点击展开/收起简介";
      intro.addEventListener("click", () => intro.classList.toggle("expanded"));
      info.append(intro);
    }

    const actions = el("div", "row-actions");
    const readBtn = el("button", "primary", "阅读");
    readBtn.addEventListener("click", () => {
      if (!state.loggedIn) {
        showBanner("请先在「书架」登录微信读书后再阅读正文", true);
        switchTab("shelf");
        return;
      }
      openBook({ id: book.id, title: book.title, author: book.author });
    });

    const inShelf = shelfIds.has(book.id);
    const addBtn = el("button", null, inShelf ? "✓ 已在书架" : "+ 书架");
    addBtn.disabled = inShelf;
    addBtn.addEventListener("click", () => {
      if (!state.loggedIn) {
        showBanner("请先登录微信读书后再加入书架", true);
        switchTab("shelf");
        return;
      }
      addBtn.disabled = true;
      addBtn.textContent = "加入中…";
      post({ type: "add-shelf", bookId: book.id });
    });

    const webBtn = el("button", null, "浏览器");
    webBtn.addEventListener("click", () => post({ type: "open-external", bookId: book.id }));

    actions.append(readBtn, addBtn, webBtn);
    info.append(actions);
    card.append(cover, info);
    list.append(card);
  }
  wrap.append(list);

  if (state.storeMode === "search" && state.storeHasMore) {
    const more = el("button", null, state.storeLoading ? "加载中…" : "加载更多");
    more.disabled = state.storeLoading;
    more.addEventListener("click", () => {
      state.storeLoading = true;
      more.disabled = true;
      more.textContent = "加载中…";
      post({ type: "search-books", keyword: state.storeQuery, maxIdx: state.storeNextMaxIdx }, "search");
    });
    wrap.append(more);
  }

  main.append(wrap);
  syncChrome();
}

/* ==================== Reader View ==================== */

function openBook(book) {
  clearPendingImageQueue();
  state.bookId = book.id;
  state.bookTitle = book.title || "微信读书";
  state.author = book.author || "";
  state.isMp = isMpId(book.id);
  state.mpHasMore = false;
  state.mpNextOffset = 0;
  state.mpSource = "";
  state.mpDegraded = false;
  state.mpNotice = "";
  state.mpLoadingMore = false;
  state.chapters = [];
  state.chapterUid = 0;
  state.cloudChapterUid = 0;
  state.chapterData = null;
  state.tocOpen = false;
  state.tocFilter = "";
  state.notesOpen = false;
  state.findOpen = false;
  state.findQuery = "";
  state.thoughtsList = [];
  state.thoughtsUid = 0;
  state.activeTab = "reader";
  syncChrome();
  showBanner("");
  main.replaceChildren(
    el("p", "muted", state.isMp ? `正在获取「${state.bookTitle}」文章列表…` : `正在打开《${state.bookTitle}》目录…`)
  );
  post({ type: "book", bookId: book.id }, "book");
}

function openBookNotesDirectly(book) {
  clearPendingImageQueue();
  state.bookId = book.id;
  state.bookTitle = book.title || "微信读书";
  state.author = book.author || "";
  state.isMp = isMpId(book.id);
  state.mpHasMore = false;
  state.mpNextOffset = 0;
  state.mpSource = "";
  state.mpDegraded = false;
  state.mpNotice = "";
  state.mpLoadingMore = false;
  state.notesOpen = true;
  state.notesSubTab = "mine";
  state.notesLoading = true;
  state.notesList = [];
  state.activeTab = "reader";
  syncChrome();
  showBanner("");
  main.replaceChildren(el("p", "muted", `正在读取《${state.bookTitle}》的划线与想法…`));
  post({ type: "book", bookId: book.id }, "book");
  post({ type: "notes", bookId: book.id }, "notes");
}

function requestMoreMpArticles() {
  if (!state.isMp || !state.mpHasMore || state.mpLoadingMore || !state.bookId) return;
  state.mpLoadingMore = true;
  syncReaderSlots();
  post(
    {
      type: "mp-more",
      bookId: state.bookId,
      offset: state.mpNextOffset,
      source: state.mpSource,
    },
    "mpMore"
  );
}

function loadChapter(uid, force = false) {
  clearPendingImageQueue();
  window.clearTimeout(prefetchTimer);
  const idx = state.chapters.findIndex((c) => c.uid === uid);
  const ch = state.chapters[idx] || { uid, title: "", idx: idx >= 0 ? idx + 1 : 0 };
  state.chapterUid = uid;
  state.tocOpen = false;
  state.findHits = [];
  state.findIndex = -1;
  showBanner("");
  main.replaceChildren(
    el("p", "muted", `正在加载「${ch.title || (state.isMp ? "文章" : "章节")}」…`)
  );
  post(
    {
      type: "chapter",
      bookId: state.bookId,
      chapterUid: uid,
      chapterIdx: ch.idx || (idx >= 0 ? idx + 1 : 0),
      reviewId: ch.reviewId || "",
      bookTitle: state.bookTitle,
      author: state.author,
      title: ch.title,
      force,
    },
    "chapter"
  );
}

function goChapter(index) {
  const chapter = state.chapters[index];
  if (!chapter) return;
  loadChapter(chapter.uid);
}

function scheduleNextChapterPrefetch() {
  window.clearTimeout(prefetchTimer);
  if (state.isMp) return;
  const idx = state.chapters.findIndex((c) => c.uid === state.chapterUid);
  const nextCh = idx >= 0 ? state.chapters[idx + 1] : null;
  if (!nextCh || !state.bookId) return;
  const bookId = state.bookId;
  const nextUid = nextCh.uid;
  prefetchTimer = window.setTimeout(() => {
    if (state.bookId === bookId && state.activeTab === "reader") {
      post({ type: "prefetch-chapter", bookId, chapterUid: nextUid });
    }
  }, 600);
}

function countChapterWords(message) {
  const blocks = Array.isArray(message.blocks) ? message.blocks : [];
  if (blocks.length > 0) {
    return blocks
      .filter((b) => b.kind !== "image" && b.kind !== "divider")
      .reduce((acc, b) => acc + (b.text || "").replace(/\s+/g, "").length, 0);
  }
  return (message.paragraphs || []).reduce((acc, p) => acc + p.replace(/\s+/g, "").length, 0);
}

function updateScrollProgressLine() {
  const bar = document.querySelector("#scroll-progress-bar");
  const maxScroll = main.scrollHeight - main.clientHeight;
  const pct = maxScroll > 0 ? Math.min(100, Math.max(0, (main.scrollTop / maxScroll) * 100)) : 100;
  if (bar) bar.style.width = `${pct.toFixed(1)}%`;

  const counter = document.querySelector("#reader-counter");
  if (counter) {
    const idx = state.chapters.findIndex((c) => c.uid === state.chapterUid);
    const base = state.chapters.length > 0 && idx >= 0 ? `${idx + 1} / ${state.chapters.length}` : "";
    const pctText = maxScroll > 20 ? `${Math.round(pct)}%` : "";
    counter.textContent = base && pctText ? `${base} · ${pctText}` : base || pctText;
  }

  const topBtn = document.querySelector("#back-to-top");
  if (topBtn) {
    topBtn.hidden = main.scrollTop < 420;
  }
}

function closeFindBar() {
  const hadQuery = state.findQuery.trim().length > 0;
  state.findOpen = false;
  state.findQuery = "";
  state.findHits = [];
  state.findIndex = -1;
  syncReaderSlots();
  if (hadQuery && state.chapterData) {
    const bodyEl = document.querySelector(".chapter-body");
    if (bodyEl) renderChapterBlocks(bodyEl, state.chapterData, "");
  }
}

function buildFindBar() {
  const findBar = el("div", "find-bar");
  const findInput = document.createElement("input");
  findInput.id = "chapter-find-input";
  findInput.type = "search";
  findInput.placeholder = state.isMp ? "在本文中搜索…" : "在本章中搜索…";
  findInput.value = state.findQuery;
  const countSpan = el("span", "find-count", "");
  const prevHit = el("button", null, "↑");
  const nextHit = el("button", null, "↓");
  const closeFind = el("button", null, "×");

  const runFind = (advance = 0) => {
    state.findQuery = findInput.value;
    const bodyEl = document.querySelector(".chapter-body");
    if (!bodyEl || !state.chapterData) return;
    renderChapterBlocks(bodyEl, state.chapterData, state.findQuery);
    state.findHits = Array.from(bodyEl.querySelectorAll("mark.hit"));
    if (state.findHits.length === 0) {
      state.findIndex = -1;
      countSpan.textContent = state.findQuery.trim() ? "0 / 0" : "";
      return;
    }
    if (advance === 0) state.findIndex = 0;
    else state.findIndex = (state.findIndex + advance + state.findHits.length) % state.findHits.length;
    state.findHits.forEach((m, i) => m.classList.toggle("current", i === state.findIndex));
    state.findHits[state.findIndex].scrollIntoView({ behavior: "smooth", block: "center" });
    countSpan.textContent = `${state.findIndex + 1} / ${state.findHits.length}`;
  };

  findInput.addEventListener("input", () => runFind(0));
  findInput.addEventListener("keydown", (event) => {
    if (event.key === "Enter") runFind(event.shiftKey ? -1 : 1);
    if (event.key === "Escape") closeFindBar();
  });
  prevHit.addEventListener("click", () => runFind(-1));
  nextHit.addEventListener("click", () => runFind(1));
  closeFind.addEventListener("click", closeFindBar);
  findBar.append(findInput, countSpan, prevHit, nextHit, closeFind);
  return findBar;
}

/**
 * Updates reader toolbar buttons, find bar, TOC/Notes drawer, and next-chapter
 * controls in-place without tearing down `.chapter-body` or redrawing images.
 */
function syncReaderSlots() {
  const tocBtn = document.querySelector("#reader-toc-btn");
  if (tocBtn) tocBtn.classList.toggle("active-chip", state.tocOpen);
  const findBtn = document.querySelector("#reader-find-btn");
  if (findBtn) findBtn.classList.toggle("active-chip", state.findOpen);
  const notesBtn = document.querySelector("#reader-notes-btn");
  if (notesBtn) notesBtn.classList.toggle("active-chip", state.notesOpen);

  const findSlot = document.querySelector("#find-slot");
  if (findSlot) {
    if (state.findOpen && !findSlot.querySelector(".find-bar")) {
      findSlot.replaceChildren(buildFindBar());
    } else if (!state.findOpen && findSlot.childNodes.length > 0) {
      findSlot.replaceChildren();
    }
  }

  const drawerSlot = document.querySelector("#drawer-slot");
  if (drawerSlot) {
    drawerSlot.replaceChildren();
    if (state.tocOpen) drawerSlot.append(buildTocPanel());
    else if (state.notesOpen && !state.isMp) drawerSlot.append(buildNotesPanel());
  }

  const idx = state.chapters.findIndex((c) => c.uid === state.chapterUid);
  const hasNext = idx >= 0 && idx < state.chapters.length - 1;
  const navNext = document.querySelector("#reader-next-btn");
  if (navNext) navNext.disabled = !hasNext;

  const footerNext = document.querySelector("#reader-footer-next");
  if (footerNext) {
    if (hasNext) {
      footerNext.disabled = false;
      footerNext.textContent = state.isMp ? "下一篇 →" : "下一章 →";
    } else if (state.isMp && state.mpHasMore) {
      footerNext.disabled = state.mpLoadingMore;
      footerNext.textContent = state.mpLoadingMore ? "正在加载更多…" : "加载更多历史文章";
    } else {
      footerNext.disabled = true;
      footerNext.textContent = state.isMp ? "已是已加载末篇" : "下一章 →";
    }
  }

  updateScrollProgressLine();
}

function renderChapter(message, restoreScroll = true) {
  state.chapterData = message;
  state.chapterUid = message.chapterUid;
  state.isMp = typeof message.isMp === "boolean" ? message.isMp : isMpId(message.bookId || state.bookId);
  if (state.isMp) state.notesOpen = false;
  state.activeTab = "reader";
  syncChrome();

  const chapters = state.chapters;
  const index = chapters.findIndex((c) => c.uid === message.chapterUid);
  const chapter = chapters[index] || { title: state.isMp ? "本文" : "本章", uid: message.chapterUid };
  const unit = state.isMp ? "篇" : "章";

  main.replaceChildren();
  const wrap = el("article", "reader");

  // Single compact sticky reader toolbar
  const nav = el("div", "reader-nav");
  const navLeft = el("div", "reader-nav-left");
  const tocBtn = el("button", state.tocOpen ? "active-chip" : "", state.isMp ? "文章" : "目录");
  tocBtn.id = "reader-toc-btn";
  tocBtn.title = state.isMp ? "文章列表 (T)" : "目录 (T)";
  tocBtn.addEventListener("click", () => {
    state.tocOpen = !state.tocOpen;
    if (state.tocOpen) state.notesOpen = false;
    syncReaderSlots();
    if (state.tocOpen) {
      const active = document.querySelector(".toc-item.current");
      if (active) active.scrollIntoView({ block: "nearest" });
    }
  });
  const counter = el(
    "span",
    "chapter-counter",
    chapters.length > 0 && index >= 0 ? `${index + 1} / ${chapters.length}` : ""
  );
  counter.id = "reader-counter";
  navLeft.append(tocBtn, counter);

  const navRight = el("div", "reader-nav-right");
  const findBtn = el("button", state.findOpen ? "active-chip" : "", "搜索");
  findBtn.id = "reader-find-btn";
  findBtn.title = state.isMp ? "文内搜索 (Ctrl+F)" : "章内搜索 (Ctrl+F)";
  findBtn.addEventListener("click", () => {
    if (state.findOpen) {
      closeFindBar();
    } else {
      state.findOpen = true;
      syncReaderSlots();
      document.querySelector("#chapter-find-input")?.focus();
    }
  });
  navRight.append(findBtn);

  if (!state.isMp) {
    const notesBtn = el("button", state.notesOpen ? "active-chip" : "", "笔记");
    notesBtn.id = "reader-notes-btn";
    notesBtn.title = "查看我的划线笔记与本章书友想法";
    notesBtn.addEventListener("click", () => {
      state.notesOpen = !state.notesOpen;
      if (state.notesOpen) {
        state.tocOpen = false;
        if (state.notesSubTab === "mine") {
          state.notesLoading = true;
          post({ type: "notes", bookId: state.bookId }, "notes");
        } else {
          loadChapterThoughts();
        }
      }
      syncReaderSlots();
    });
    navRight.append(notesBtn);
  }

  const editorBtn = el("button", null, "编辑器");
  editorBtn.title = `在 OpenIDEA 编辑器中以 Markdown 打开当前${unit}`;
  editorBtn.addEventListener("click", () => {
    post({
      type: "read-in-editor",
      bookId: state.bookId,
      chapterUid: chapter.uid,
      bookTitle: state.bookTitle,
      author: state.author,
      title: chapter.title,
    });
  });
  const prev = el("button", null, "‹");
  prev.title = `上一${unit} (←)`;
  prev.disabled = index <= 0;
  prev.addEventListener("click", () => goChapter(index - 1));
  const next = el("button", null, "›");
  next.id = "reader-next-btn";
  next.title = `下一${unit} (→)`;
  next.disabled = index < 0 || index >= chapters.length - 1;
  next.addEventListener("click", () => goChapter(index + 1));

  navRight.append(editorBtn, prev, next);
  const progressBar = el("div", "scroll-progress-bar");
  progressBar.id = "scroll-progress-bar";
  nav.append(navLeft, navRight, progressBar);
  wrap.append(nav);

  // Dedicated zero-flicker slots for find bar and TOC / Notes drawer
  const findSlot = el("div", null);
  findSlot.id = "find-slot";
  const drawerSlot = el("div", null);
  drawerSlot.id = "drawer-slot";
  wrap.append(findSlot, drawerSlot);

  // Clean book subtitle + chapter title + word count / reading time / MP publish date
  const subhead = el("div", "reader-subhead");
  const pubDate = chapter.publishTime ? formatPublishDate(chapter.publishTime) : "";
  subhead.append(
    el("span", "reader-book-label", pubDate ? `${state.bookTitle} · ${pubDate}` : state.bookTitle)
  );
  subhead.append(el("h1", "chapter-title", chapter.title));

  const words = countChapterWords(message);
  const statsRow = el("div", "reader-stats-row");
  const mins = Math.max(1, Math.round(words / 450));
  statsRow.append(
    el("span", "muted", words > 0 ? `约 ${words.toLocaleString()} 字 · 约 ${mins} 分钟` : "")
  );

  const wantPdfView = Boolean(
    (message.encrypted && message.pdfAvailable) ||
      (message.canViewPdf && state.pdfModeBookId === state.bookId)
  );

  const pills = el("div", "row-actions");
  if (message.canViewPdf && !message.encrypted) {
    const pdfToggle = el(
      "button",
      wantPdfView ? "active-chip" : null,
      wantPdfView ? "切回重排文字" : "查看原版 PDF"
    );
    pdfToggle.title = "在微信读书重排文字版与原版 PDF（Canvas 渲染）之间切换";
    pdfToggle.addEventListener("click", () => {
      state.pdfModeBookId = wantPdfView ? "" : state.bookId;
      renderChapter(message, false);
    });
    pills.append(pdfToggle);
  }
  if (state.isMp && chapter.docUrl) {
    const origBtn = el("button", null, "原文");
    origBtn.title = "在系统浏览器中打开微信公众号原文";
    origBtn.addEventListener("click", () => {
      post({ type: "open-external", articleUrl: chapter.docUrl });
    });
    pills.append(origBtn);
  }
  if (message.fromCache) {
    const reloadBtn = el("button", null, "已缓存 · 刷新");
    reloadBtn.addEventListener("click", () => loadChapter(chapter.uid, true));
    pills.append(reloadBtn);
  }
  if (!state.isMp && state.cloudChapterUid && state.cloudChapterUid !== message.chapterUid) {
    const cloudCh = chapters.find((c) => c.uid === state.cloudChapterUid);
    const syncBtn = el(
      "button",
      "active-chip",
      `同步云端进度：${cloudCh ? cloudCh.title.slice(0, 14) : "跳转"}`
    );
    syncBtn.addEventListener("click", () => {
      const target = state.cloudChapterUid;
      state.cloudChapterUid = 0;
      loadChapter(target);
    });
    pills.append(syncBtn);
  }
  if (pills.childNodes.length > 0) statsRow.append(pills);
  subhead.append(statsRow);
  wrap.append(subhead);

  // Chapter Content
  const hasBlocks = Array.isArray(message.blocks) && message.blocks.length > 0;
  const hasParagraphs = Array.isArray(message.paragraphs) && message.paragraphs.length > 0;

  if (wantPdfView) {
    cleanupPdfViewer();
    const pdfHost = el("div", "pdf-viewer-host");
    pdfHost.id = "pdf-viewer-host";
    wrap.append(pdfHost);
    mountPdfViewer(pdfHost, state.bookId, false);
  } else if (message.encrypted) {
    cleanupPdfViewer();
    const empty = el("div", "empty-card");
    empty.append(
      el("strong", null, `未能直接解析本${unit}正文`),
      el(
        "p",
        "muted",
        "可能原因：本章为付费/试读章节、特殊加密排版，或会话需要刷新。你可以重试加载，或在浏览器中阅读原版。"
      )
    );
    const row = el("div", "row-actions");
    const retry = el("button", null, "重新加载");
    retry.addEventListener("click", () => loadChapter(chapter.uid, true));
    const openWeb = el("button", "primary", "在浏览器中打开原版");
    openWeb.addEventListener("click", () => post({ type: "open-external", bookId: state.bookId }));
    row.append(retry, openWeb);
    empty.append(row);
    wrap.append(empty);
  } else if (!hasBlocks && !hasParagraphs) {
    cleanupPdfViewer();
    const empty = el("div", "empty-card");
    empty.append(el("p", "muted", `这一${unit}没有可显示的正文内容。`));
    const openWeb = el("button", null, "在浏览器中查看");
    openWeb.addEventListener("click", () => post({ type: "open-external", bookId: state.bookId }));
    empty.append(openWeb);
    wrap.append(empty);
  } else {
    cleanupPdfViewer();
    const body = el("div", "chapter-body");
    renderChapterBlocks(body, message, state.findOpen ? state.findQuery : "");
    wrap.append(body);
  }

  if (message.truncated) {
    wrap.append(el("p", "muted", `这一${unit}特别长，末尾部分已被截断，可点击「浏览器」阅读完整内容。`));
  }

  // Bottom chapter navigation bar
  const footer = el("div", "reader-footer");
  const bPrev = el("button", null, `← 上一${unit}`);
  const bToc = el("button", null, state.isMp ? "文章列表" : "目录");
  const bNext = el("button", "primary", `下一${unit} →`);
  bNext.id = "reader-footer-next";
  bPrev.disabled = index <= 0;
  bPrev.addEventListener("click", () => goChapter(index - 1));
  bToc.addEventListener("click", () => {
    state.tocOpen = true;
    state.notesOpen = false;
    syncReaderSlots();
    main.scrollTop = 0;
  });
  bNext.addEventListener("click", () => {
    const curIdx = state.chapters.findIndex((c) => c.uid === state.chapterUid);
    if (curIdx >= 0 && curIdx < state.chapters.length - 1) {
      goChapter(curIdx + 1);
    } else if (state.isMp && state.mpHasMore) {
      requestMoreMpArticles();
    }
  });
  footer.append(bPrev, bToc, bNext);
  wrap.append(footer);

  // Quiet floating back-to-top button
  const topBtn = el("button", "back-to-top", "↑");
  topBtn.id = "back-to-top";
  topBtn.type = "button";
  topBtn.title = "回到顶部";
  topBtn.hidden = true;
  topBtn.addEventListener("click", () => {
    main.scrollTo({ top: 0, behavior: "smooth" });
  });
  wrap.append(topBtn);

  main.append(wrap);
  syncReaderSlots();

  if (state.tocOpen) {
    const active = document.querySelector(".toc-item.current");
    if (active) active.scrollIntoView({ block: "nearest" });
  }

  if (restoreScroll) {
    const ratio = typeof message.scrollRatio === "number" ? message.scrollRatio : 0;
    window.requestAnimationFrame(() => {
      if (ratio > 0) {
        const maxScroll = Math.max(0, main.scrollHeight - main.clientHeight);
        main.scrollTop = Math.round((maxScroll * ratio) / 1000);
      } else {
        main.scrollTop = 0;
      }
      updateScrollProgressLine();
    });
  } else {
    updateScrollProgressLine();
  }
}

function appendHighlightedText(parent, text, query) {
  if (!text) return;
  const q = (query || "").trim();
  if (!q) {
    parent.append(document.createTextNode(text));
    return;
  }
  const lower = text.toLowerCase();
  const qLower = q.toLowerCase();
  let start = 0;
  let pos = lower.indexOf(qLower, start);
  while (pos !== -1) {
    if (pos > start) parent.append(document.createTextNode(text.slice(start, pos)));
    parent.append(el("mark", "hit", text.slice(pos, pos + q.length)));
    start = pos + q.length;
    pos = lower.indexOf(qLower, start);
  }
  if (start < text.length) parent.append(document.createTextNode(text.slice(start)));
}

function renderChapterBlocks(container, message, query) {
  container.replaceChildren();
  const blocks =
    Array.isArray(message.blocks) && message.blocks.length > 0
      ? message.blocks
      : (message.paragraphs || []).map((text) => ({ kind: "text", text }));

  for (const block of blocks) {
    if (block.kind === "image") {
      if (block.src) {
        const figure = el("figure", "chapter-figure");
        figure.dataset.imgSrc = block.src;
        figure.dataset.imgAlt = block.alt || "";
        populateFigure(figure, block.src, block.alt || "");
        container.append(figure);
      } else {
        container.append(el("p", "img-placeholder", block.text || "[图片]"));
      }
      continue;
    }

    if (block.kind === "divider") {
      container.append(el("hr", "chapter-divider"));
      continue;
    }

    if (block.kind === "code") {
      const pre = el("pre", "chapter-code");
      const code = document.createElement("code");
      appendHighlightedText(code, block.text || "", query);
      pre.append(code);
      container.append(pre);
      continue;
    }

    let node;
    if (block.kind === "heading") node = document.createElement("h2");
    else if (block.kind === "subheading") node = document.createElement("h3");
    else if (block.kind === "quote") node = document.createElement("blockquote");
    else if (block.kind === "list-item") node = el("div", "chapter-li");
    else node = document.createElement("p");

    if (Array.isArray(block.parts) && block.parts.length > 0) {
      const noteSlot = el("div", "footnote-slot");
      noteSlot.hidden = true;
      for (const part of block.parts) {
        if (part.kind === "footnote") {
          const btn = el("button", "footnote-btn", "注");
          btn.type = "button";
          btn.title = part.text;
          btn.addEventListener("click", () => {
            const sameOpen = !noteSlot.hidden && noteSlot.dataset.activeNote === part.text;
            if (sameOpen) {
              noteSlot.hidden = true;
              noteSlot.dataset.activeNote = "";
              return;
            }
            noteSlot.hidden = false;
            noteSlot.dataset.activeNote = part.text;
            noteSlot.replaceChildren();
            const card = el("div", "footnote-card");
            const textSpan = el("span", "footnote-text", `注：${part.text}`);
            const closeBtn = el("button", "footnote-close", "×");
            closeBtn.type = "button";
            closeBtn.addEventListener("click", () => {
              noteSlot.hidden = true;
              noteSlot.dataset.activeNote = "";
            });
            card.append(textSpan, closeBtn);
            noteSlot.append(card);
          });
          node.append(btn);
        } else {
          appendHighlightedText(node, part.text || "", query);
        }
      }
      container.append(node, noteSlot);
    } else {
      appendHighlightedText(node, block.text || "", query);
      container.append(node);
    }
  }
}

function buildTocPanel() {
  const card = el("div", "panel-card");
  const head = el("div", "panel-head");
  const titleLabel = state.isMp
    ? `文章列表（已加载 ${state.chapters.length} 篇）`
    : `目录（${state.chapters.length} 章）`;
  head.append(el("strong", null, titleLabel));

  const headActions = el("div", "row-actions");
  const refreshBtn = el("button", null, "刷新");
  refreshBtn.title = state.isMp ? "重新拉取最新文章列表" : "重新拉取目录";
  refreshBtn.addEventListener("click", () => {
    showBanner(state.isMp ? "正在刷新公众号文章列表…" : "正在刷新目录…");
    post({ type: "book", bookId: state.bookId, force: true }, "book");
  });
  const close = el("button", null, "收起");
  close.addEventListener("click", () => {
    state.tocOpen = false;
    syncReaderSlots();
  });
  headActions.append(refreshBtn, close);
  head.append(headActions);

  const filter = document.createElement("input");
  filter.type = "search";
  filter.placeholder = state.isMp ? "筛选已加载文章标题…" : "筛选章节标题…";
  filter.value = state.tocFilter;

  const list = el("div", "toc-list");
  const drawToc = () => {
    list.replaceChildren();
    const q = state.tocFilter.trim().toLowerCase();
    const items = q
      ? state.chapters.filter((c) => c.title.toLowerCase().includes(q))
      : state.chapters;
    if (items.length === 0) {
      list.append(el("p", "muted", state.isMp ? "没有匹配的文章" : "没有匹配的章节"));
      return;
    }
    for (const ch of items) {
      const btn = el("button", ch.uid === state.chapterUid ? "toc-item current" : "toc-item");
      btn.dataset.level = String(ch.level || 1);
      if (state.isMp && ch.publishTime) {
        const row = el("span", "toc-item-row");
        row.append(
          el("span", "toc-item-title", ch.title),
          el("span", "toc-date", formatPublishDate(ch.publishTime))
        );
        btn.title = ch.title;
        btn.append(row);
      } else {
        btn.textContent = ch.title;
      }
      btn.addEventListener("click", () => loadChapter(ch.uid));
      list.append(btn);
    }
  };
  filter.addEventListener("input", () => {
    state.tocFilter = filter.value;
    drawToc();
  });

  card.append(head, filter, list);

  if (state.isMp && state.mpDegraded && state.mpNotice) {
    const notice = el("div", "mp-notice");
    notice.append(el("span", null, state.mpNotice));
    const webBtn = el("button", null, "浏览器查看全部");
    webBtn.addEventListener("click", () => {
      post({ type: "open-external", bookId: state.bookId });
    });
    notice.append(webBtn);
    card.append(notice);
  }

  if (state.isMp && state.mpHasMore) {
    const moreBtn = el(
      "button",
      "toc-more-btn",
      state.mpLoadingMore ? "正在加载更多历史文章…" : "加载更多历史文章"
    );
    moreBtn.disabled = state.mpLoadingMore;
    moreBtn.addEventListener("click", requestMoreMpArticles);
    card.append(moreBtn);
  }

  drawToc();
  return card;
}

function loadChapterThoughts() {
  if (!state.bookId || !state.chapterUid || state.isMp) return;
  if (state.thoughtsUid === state.chapterUid && state.thoughtsList.length > 0) return;
  state.thoughtsLoading = true;
  state.thoughtsList = [];
  post({ type: "chapter-thoughts", bookId: state.bookId, chapterUid: state.chapterUid }, "thoughts");
}

function buildNotesPanel() {
  const card = el("div", "panel-card");
  const head = el("div", "panel-head");

  const subTabs = el("div", "row-actions");
  const mineBtn = el(
    "button",
    state.notesSubTab === "mine" ? "active-chip" : "",
    `我的笔记（${state.notesList.length}）`
  );
  const chapBtn = el("button", state.notesSubTab === "chapter" ? "active-chip" : "", "本章书友想法");
  mineBtn.addEventListener("click", () => {
    state.notesSubTab = "mine";
    state.notesLoading = true;
    post({ type: "notes", bookId: state.bookId }, "notes");
    syncReaderSlots();
  });
  chapBtn.addEventListener("click", () => {
    state.notesSubTab = "chapter";
    loadChapterThoughts();
    syncReaderSlots();
  });
  subTabs.append(mineBtn, chapBtn);

  const actions = el("div", "row-actions");
  if (state.notesSubTab === "mine") {
    const exportBtn = el("button", "primary", "导出到编辑器");
    exportBtn.addEventListener("click", () => {
      post({
        type: "export-notes",
        bookId: state.bookId,
        bookTitle: state.bookTitle,
        author: state.author,
      });
    });
    actions.append(exportBtn);
  }
  const close = el("button", null, "收起");
  close.addEventListener("click", () => {
    state.notesOpen = false;
    syncReaderSlots();
  });
  actions.append(close);
  head.append(subTabs, actions);
  card.append(head);

  if (state.notesSubTab === "mine") {
    if (state.notesLoading) {
      card.append(el("p", "muted", "正在读取本书的划线和想法…"));
      return card;
    }
    if (state.notesList.length === 0) {
      card.append(el("p", "muted", "这本书暂时没有你的划线或想法记录。"));
      return card;
    }
    const list = el("div", "notes-list");
    for (const note of state.notesList) {
      const item = el("div", "note-item");
      item.append(el("span", "muted", note.chapterTitle || "未分章"));
      if (note.markText) item.append(el("blockquote", "note-quote", note.markText));
      if (note.content) item.append(el("p", "note-thought", `想法：${note.content}`));
      list.append(item);
    }
    card.append(list);
    return card;
  }

  // Chapter community thoughts tab
  if (state.thoughtsLoading) {
    card.append(el("p", "muted", "正在加载本章热门书友想法…"));
    return card;
  }
  if (state.thoughtsList.length === 0) {
    card.append(el("p", "muted", "这一章暂时没有书友想法。"));
    return card;
  }
  const list = el("div", "notes-list");
  for (const t of state.thoughtsList) {
    const item = el("div", "note-item");
    const meta = el("div", "note-meta");
    meta.append(el("span", null, t.author || "书友"));
    if (t.likes > 0) meta.append(el("span", null, `赞 ${t.likes}`));
    item.append(meta);
    if (t.markText) item.append(el("blockquote", "note-quote", t.markText));
    item.append(el("p", "note-thought", t.content));
    list.append(item);
  }
  card.append(list);
  return card;
}

/* ==================== Message Dispatcher ==================== */

function onMessage(raw) {
  let message;
  try {
    message = JSON.parse(raw);
  } catch {
    return;
  }
  if (message.prefs) {
    state.prefs = { ...state.prefs, ...message.prefs };
    applyPrefs();
  }
  if (message.message && message.type !== "error") {
    showBanner(message.message, false);
  }

  switch (message.type) {
    case "hello":
      state.loggedIn = !!message.loggedIn;
      state.name = message.name || "";
      state.hasRefreshToken = !!message.hasRefreshToken;
      state.lastReading = message.lastReading || null;
      syncChrome();
      if (state.loggedIn) {
        main.replaceChildren(el("p", "muted", "正在加载书架…"));
        post({ type: "shelf" }, "shelf");
      } else {
        state.qrSvg = "";
        state.qrHint = "正在准备登录二维码…";
        renderLogin();
        post({ type: "start-login" });
      }
      break;

    case "qr":
      state.qrSvg = message.svg || "";
      state.qrHint = message.hint || "用微信扫一扫，确认登录微信读书";
      state.qrBlocked = false;
      state.loginMode = "qr";
      renderLogin();
      poll();
      break;

    case "pending":
      poll();
      break;

    case "qr-blocked":
      stopPoll();
      state.qrBlocked = true;
      state.qrHint = message.hint || "扫码接口受限，请改用 Cookie 登录";
      showBanner(state.qrHint, true);
      renderLogin();
      break;

    case "need-otp":
      stopPoll();
      showBanner(message.hint, false);
      renderOtp(message.hint);
      break;

    case "expired":
      stopPoll();
      showBanner(message.hint, false);
      post({ type: "start-login" });
      break;

    case "logged-in":
      stopPoll();
      state.loggedIn = true;
      state.name = message.name || "";
      state.hasRefreshToken = !!message.hasRefreshToken;
      state.qrSvg = "";
      state.qrBlocked = false;
      showBanner("");
      state.activeTab = "shelf";
      syncChrome();
      main.replaceChildren(el("p", "muted", "登录成功，正在加载书架…"));
      post({ type: "shelf" }, "shelf");
      break;

    case "logged-out":
      stopPoll();
      state.loggedIn = false;
      state.name = "";
      state.hasRefreshToken = false;
      state.books = [];
      state.archives = [];
      state.lastReading = null;
      state.bookId = "";
      state.bookTitle = "";
      state.author = "";
      state.isMp = false;
      state.mpHasMore = false;
      state.mpNextOffset = 0;
      state.mpSource = "";
      state.mpDegraded = false;
      state.mpNotice = "";
      state.mpLoadingMore = false;
      state.chapters = [];
      state.chapterUid = 0;
      state.chapterData = null;
      state.activeTab = "shelf";
      settingsPanel.hidden = true;
      state.qrSvg = "";
      state.qrHint = "已退出登录，正在重新生成二维码…";
      syncChrome();
      renderLogin();
      post({ type: "start-login" });
      break;

    case "command-refresh-shelf":
      if (state.loggedIn) {
        state.activeTab = "shelf";
        syncChrome();
        showBanner("正在刷新书架…");
        post({ type: "shelf" }, "shelf");
      }
      break;

    case "shelf":
      if (isStale(message, "shelf")) return;
      showBanner("");
      state.books = message.books || [];
      state.archives = message.archives || [];
      state.lastReadBookId = message.lastReadBookId || "";
      if (message.lastReading) state.lastReading = message.lastReading;
      if (state.activeTab === "shelf") renderShelf();
      else if (state.activeTab === "store") renderStore();
      break;

    case "book": {
      if (isStale(message, "book")) return;
      state.isMp = typeof message.isMp === "boolean" ? message.isMp : isMpId(message.bookId || state.bookId);
      state.chapters = message.chapters || [];
      state.cloudChapterUid = message.cloudChapterUid || 0;
      state.mpHasMore = !!message.mpHasMore;
      state.mpNextOffset = Number(message.mpNextOffset) || 0;
      state.mpSource = message.mpSource || "";
      state.mpDegraded = !!message.mpDegraded;
      state.mpNotice = message.mpNotice || "";
      state.mpLoadingMore = false;
      if (message.fromCache && !state.isMp) {
        showBanner("网络波动，已从本地缓存加载目录");
      } else {
        showBanner("");
      }
      const targetUid = message.resumeUid || state.chapters[0]?.uid;
      if (targetUid) loadChapter(targetUid);
      else showBanner(state.isMp ? "该公众号暂无可读文章" : "这本书没有可读的章节", true);
      break;
    }

    case "mp-more": {
      if (isStale(message, "mpMore")) return;
      if (message.bookId && message.bookId !== state.bookId) return;
      state.mpLoadingMore = false;
      state.chapters = message.chapters || state.chapters;
      state.mpHasMore = !!message.mpHasMore;
      state.mpNextOffset = Number(message.mpNextOffset) || state.mpNextOffset;
      state.mpSource = message.mpSource || state.mpSource;
      state.mpDegraded = !!message.mpDegraded;
      state.mpNotice = message.mpNotice || "";
      const added = Number(message.addedCount) || 0;
      if (added > 0) {
        showBanner(`已加载 ${added} 篇历史文章（共 ${state.chapters.length} 篇）`);
      } else if (!state.mpHasMore) {
        showBanner("已到达历史文章末尾");
      }
      if (state.activeTab === "reader" && state.chapterData) {
        syncReaderSlots();
      }
      break;
    }

    case "chapter":
      if (isStale(message, "chapter")) return;
      showBanner("");
      state.lastReading = {
        bookId: message.bookId,
        chapterUid: message.chapterUid,
        bookTitle: state.bookTitle,
        author: state.author,
        title: (state.chapters.find((c) => c.uid === message.chapterUid) || {}).title || "",
      };
      renderChapter(message, true);
      scheduleNextChapterPrefetch();
      break;

    case "image-data":
      imageActiveCount = Math.max(0, imageActiveCount - 1);
      imageInFlight.delete(message.url);
      imageChunks.delete(message.url);
      if (message.url && message.dataUrl) {
        imageDataCache.set(message.url, message.dataUrl);
        imageErrorCache.delete(message.url);
        refreshImagesForUrl(message.url);
      }
      drainImageQueue();
      break;

    case "image-chunk": {
      const url = message.url;
      const total = Number(message.total) || 0;
      const index = Number(message.index);
      if (!url || total <= 0 || Number.isNaN(index) || index < 0 || index >= total) break;
      let entry = imageChunks.get(url);
      if (!entry || entry.total !== total) {
        entry = { mime: message.mime || "image/jpeg", total, received: 0, parts: new Array(total) };
        imageChunks.set(url, entry);
      }
      if (entry.parts[index] == null) entry.received += 1;
      entry.parts[index] = message.chunk || "";
      if (entry.received >= entry.total) {
        imageChunks.delete(url);
        imageActiveCount = Math.max(0, imageActiveCount - 1);
        imageInFlight.delete(url);
        const blobUrl = base64ChunksToBlobUrl(entry.parts, entry.mime);
        imageDataCache.set(url, blobUrl);
        imageErrorCache.delete(url);
        refreshImagesForUrl(url);
        drainImageQueue();
      }
      break;
    }

    case "image-error":
      imageActiveCount = Math.max(0, imageActiveCount - 1);
      imageInFlight.delete(message.url);
      imageChunks.delete(message.url);
      if (message.url) {
        imageErrorCache.set(message.url, message.message || "图片加载失败");
        refreshImagesForUrl(message.url);
      }
      drainImageQueue();
      break;

    case "pdf-chunk": {
      if (isStale(message, "pdf")) return;
      const bookId = message.bookId;
      const total = Number(message.total) || 0;
      const index = Number(message.index);
      if (!bookId || total <= 0 || Number.isNaN(index) || index < 0 || index >= total) break;
      let entry = pdfChunks.get(bookId);
      if (!entry || entry.total !== total) {
        entry = { total, received: 0, bytes: Number(message.bytes) || 0, parts: new Array(total) };
        pdfChunks.set(bookId, entry);
      }
      if (entry.parts[index] == null) entry.received += 1;
      entry.parts[index] = message.chunk || "";

      const hostEl = document.getElementById("pdf-viewer-host");
      if (hostEl && hostEl.dataset.pdfBookId === bookId) {
        const statusEl = hostEl.querySelector(".pdf-status");
        if (statusEl) {
          const sizeStr = entry.bytes > 0 ? `，共 ${formatBytesMiB(entry.bytes)}` : "";
          statusEl.textContent = `正在接收原始 PDF（${entry.received}/${entry.total} 分片${sizeStr}）…`;
        }
      }

      if (entry.received >= entry.total) {
        pdfChunks.delete(bookId);
        let merged;
        try {
          merged = base64ChunksToBytes(entry.parts);
        } catch (err) {
          if (hostEl && hostEl.dataset.pdfBookId === bookId) {
            renderPdfError(hostEl, bookId, `PDF 解码失败：${err?.message || err}`);
          }
          break;
        }
        cachePdfBytes(bookId, merged);
        if (hostEl && hostEl.dataset.pdfBookId === bookId && state.activeTab === "reader") {
          renderPdfBytes(hostEl, bookId, merged);
        }
      }
      break;
    }

    case "pdf-error": {
      if (isStale(message, "pdf")) return;
      const bookId = message.bookId || state.bookId;
      if (bookId) pdfChunks.delete(bookId);
      const hostEl = document.getElementById("pdf-viewer-host");
      if (hostEl && (!bookId || hostEl.dataset.pdfBookId === bookId)) {
        renderPdfError(hostEl, bookId, message.message || "PDF 加载失败");
      }
      break;
    }

    case "notes":
      if (isStale(message, "notes")) return;
      state.notesLoading = false;
      state.notesList = message.notes || [];
      if (state.activeTab === "reader" && state.chapterData) syncReaderSlots();
      break;

    case "chapter-thoughts":
      if (isStale(message, "thoughts")) return;
      state.thoughtsLoading = false;
      state.thoughtsUid = message.chapterUid || 0;
      state.thoughtsList = message.thoughts || [];
      if (state.activeTab === "reader" && state.chapterData) syncReaderSlots();
      break;

    case "category-books":
      if (isStale(message, "category")) return;
      state.storeLoading = false;
      if (message.categoryId) {
        state.categoryCache.set(message.categoryId, message.books || []);
      }
      if (state.storeMode === "category" && state.storeCategory === message.categoryId) {
        state.storeBooks = message.books || [];
        renderStore();
      }
      break;

    case "search-results": {
      if (isStale(message, "search")) return;
      state.storeLoading = false;
      const incoming = message.books || [];
      const seen = new Set(state.storeBooks.map((b) => b.id));
      for (const b of incoming) {
        if (!seen.has(b.id)) {
          seen.add(b.id);
          state.storeBooks.push(b);
        }
      }
      state.storeTotal = message.totalCount || state.storeBooks.length;
      state.storeHasMore = !!message.hasMore;
      state.storeNextMaxIdx = message.nextMaxIdx || state.storeBooks.length;
      renderStore();
      break;
    }

    case "added-shelf":
      showBanner("已加入书架，正在同步…");
      post({ type: "shelf" }, "shelf");
      break;

    case "editor-opened":
      showBanner("已在编辑器标签中打开当前内容");
      break;

    case "notes-exported":
      showBanner("已在编辑器标签中导出读书笔记");
      break;

    case "cache-cleared":
      clearImageMemoryCache();
      state.categoryCache.clear();
      showBanner(`已清理本地缓存（共 ${message.count || 0} 项）`);
      break;

    case "error":
      stopPoll();
      state.storeLoading = false;
      state.notesLoading = false;
      state.thoughtsLoading = false;
      state.mpLoadingMore = false;
      showBanner(message.message || "操作失败", true);
      if (message.message && message.message.includes("登录已失效")) {
        state.loggedIn = false;
        state.activeTab = "shelf";
        syncChrome();
        renderLogin();
      } else if (state.activeTab === "store") {
        renderStore();
      } else if (state.activeTab === "reader" && !state.chapterData) {
        const card = el("div", "empty-card");
        card.append(
          el("strong", null, state.bookTitle || "无法打开"),
          el("p", "muted", message.message || "当前内容暂无法在侧边栏加载，请在浏览器中打开查看。")
        );
        const actions = el("div", "row-actions");
        if (state.bookId) {
          const openBtn = el("button", "primary", "在浏览器中打开");
          openBtn.addEventListener("click", () => {
            post({ type: "open-external", bookId: state.bookId });
          });
          actions.append(openBtn);
        }
        const backBtn = el("button", null, "返回书架");
        backBtn.addEventListener("click", () => switchTab("shelf"));
        actions.append(backBtn);
        card.append(actions);
        main.replaceChildren(card);
      } else if (state.activeTab === "reader" && state.chapterData) {
        syncReaderSlots();
      } else if (state.loginMode === "cookie" && !state.loggedIn) {
        renderLogin();
      }
      break;

    default:
      break;
  }
}

/* ==================== Polling & Scroll Persistence ==================== */

function stopPoll() {
  pollGeneration += 1;
}

function poll() {
  const generation = ++pollGeneration;
  window.setTimeout(() => {
    if (generation !== pollGeneration) return;
    if (state.loginMode === "qr" && !state.loggedIn && document.querySelector("#qr")) {
      post({ type: "poll" });
    }
  }, 450);
}

main.addEventListener(
  "scroll",
  () => {
    if (state.activeTab !== "reader" || !state.bookId || !state.chapterUid) return;
    updateScrollProgressLine();
    window.clearTimeout(scrollTimer);
    scrollTimer = window.setTimeout(() => {
      const maxScroll = main.scrollHeight - main.clientHeight;
      const ratio = maxScroll > 0 ? Math.round((main.scrollTop / maxScroll) * 1000) : 0;
      post({
        type: "save-scroll",
        bookId: state.bookId,
        chapterUid: state.chapterUid,
        ratio: Math.max(0, Math.min(1000, ratio)),
      });
    }, 450);
  },
  { passive: true }
);

/* ==================== Header, Tabs & Settings Wiring ==================== */

for (const btn of tabsBar.querySelectorAll(".tab")) {
  btn.addEventListener("click", () => switchTab(btn.dataset.tab));
}

document.querySelector("#settings-toggle").addEventListener("click", () => {
  settingsPanel.hidden = !settingsPanel.hidden;
});
document.querySelector("#settings-close").addEventListener("click", () => {
  settingsPanel.hidden = true;
});

document.querySelector("#font-down").addEventListener("click", () => {
  state.prefs.fontSize = Math.max(14, state.prefs.fontSize - 1);
  applyPrefs();
  savePrefs();
});
document.querySelector("#font-up").addEventListener("click", () => {
  state.prefs.fontSize = Math.min(32, state.prefs.fontSize + 1);
  applyPrefs();
  savePrefs();
});

for (const btn of document.querySelectorAll("#font-family-group button")) {
  btn.addEventListener("click", () => {
    state.prefs.fontFamily = btn.dataset.ff;
    applyPrefs();
    savePrefs();
  });
}

for (const btn of document.querySelectorAll("#theme-group button")) {
  btn.addEventListener("click", () => {
    state.prefs.theme = btn.dataset.theme;
    applyPrefs();
    savePrefs();
  });
}

for (const btn of document.querySelectorAll("#lh-group button")) {
  btn.addEventListener("click", () => {
    state.prefs.lineHeight = btn.dataset.lh;
    applyPrefs();
    savePrefs();
  });
}

indentToggle.addEventListener("click", () => {
  state.prefs.indent = state.prefs.indent === false;
  applyPrefs();
  savePrefs();
});

syncToggle.addEventListener("click", () => {
  state.prefs.syncProgress = state.prefs.syncProgress === false;
  applyPrefs();
  savePrefs();
});

document.querySelector("#clear-cache").addEventListener("click", () => {
  post({ type: "clear-cache" });
});

document.querySelector("#browser").addEventListener("click", () => {
  post({ type: "open-external", bookId: state.activeTab === "reader" ? state.bookId : "" });
});

document.querySelector("#logout").addEventListener("click", () => post({ type: "logout" }));

/* ==================== Keyboard Shortcuts ==================== */

document.addEventListener("keydown", (event) => {
  if (
    state.activeTab === "reader" &&
    state.chapterData &&
    (event.ctrlKey || event.metaKey) &&
    event.key.toLowerCase() === "f"
  ) {
    event.preventDefault();
    state.findOpen = true;
    syncReaderSlots();
    document.querySelector("#chapter-find-input")?.focus();
    return;
  }

  const target = event.target;
  const typing =
    target instanceof HTMLInputElement ||
    target instanceof HTMLTextAreaElement ||
    target instanceof HTMLSelectElement;

  if (event.key === "Escape") {
    if (document.querySelector("#image-lightbox")) {
      closeImageLightbox();
      return;
    }
    if (!settingsPanel.hidden) {
      settingsPanel.hidden = true;
      return;
    }
    if (state.activeTab === "reader" && (state.tocOpen || state.notesOpen || state.findOpen)) {
      state.tocOpen = false;
      state.notesOpen = false;
      if (state.findOpen) {
        closeFindBar();
      } else {
        syncReaderSlots();
      }
      return;
    }
  }

  if (typing || event.ctrlKey || event.metaKey || event.altKey) return;
  if (state.activeTab !== "reader" || !state.chapterData) return;

  const idx = state.chapters.findIndex((c) => c.uid === state.chapterUid);
  if (event.key === "ArrowLeft") {
    event.preventDefault();
    goChapter(idx - 1);
  } else if (event.key === "ArrowRight") {
    event.preventDefault();
    goChapter(idx + 1);
  } else if (event.key === "t" || event.key === "T") {
    state.tocOpen = !state.tocOpen;
    state.notesOpen = false;
    syncReaderSlots();
    if (state.tocOpen) {
      const active = document.querySelector(".toc-item.current");
      if (active) active.scrollIntoView({ block: "nearest" });
    }
  } else if (event.key === "j") {
    main.scrollBy({ top: 140, behavior: "smooth" });
  } else if (event.key === "k") {
    main.scrollBy({ top: -140, behavior: "smooth" });
  } else if (event.key === " ") {
    event.preventDefault();
    const step = Math.max(180, Math.round(main.clientHeight * 0.85));
    main.scrollBy({ top: event.shiftKey ? -step : step, behavior: "smooth" });
  }
});

applyPrefs();
syncChrome();
openidea.onMessage(onMessage);
post({ type: "hello" });
