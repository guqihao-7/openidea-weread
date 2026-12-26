const main = document.querySelector("#main");
const banner = document.querySelector("#banner");
const brand = document.querySelector("#brand");
const who = document.querySelector("#who");
const tabsBar = document.querySelector("#tabs");
const settingsPanel = document.querySelector("#settings-panel");
const fontValue = document.querySelector("#font-value");
const disguiseInput = document.querySelector("#disguise-input");
const indentToggle = document.querySelector("#indent-toggle");

const LINE_HEIGHTS = { compact: "1.6", normal: "1.9", loose: "2.2" };

const state = {
  prefs: {
    fontSize: 18,
    lineHeight: "normal",
    theme: "auto",
    paper: false,
    indent: true,
    disguise: false,
    disguiseTitle: "工作记录.docx",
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
  chapters: [],
  chapterUid: 0,
  cloudChapterUid: 0,
  chapterData: null,
  tocOpen: false,
  tocFilter: "",
  notesOpen: false,
  notesLoading: false,
  notesList: [],
  findOpen: false,
  findQuery: "",
  findHits: [],
  findIndex: -1,
};

let pollGeneration = 0;
let nextReqId = 1;
let pendingReqs = { shelf: 0, book: 0, chapter: 0, notes: 0, search: 0 };
let scrollTimer = 0;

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

function currentChapterObj() {
  return state.chapters.find((c) => c.uid === state.chapterUid) || { uid: state.chapterUid, title: "本章" };
}

function applyPrefs() {
  const p = state.prefs;
  document.documentElement.style.setProperty("--read-size", `${p.fontSize}px`);
  document.documentElement.style.setProperty("--read-lh", LINE_HEIGHTS[p.lineHeight] || "1.9");
  document.body.dataset.theme = p.theme || "auto";
  document.body.classList.toggle("indent", p.indent !== false);
  document.body.classList.toggle("disguise", !!p.disguise);

  brand.textContent = p.disguise ? p.disguiseTitle : "微信读书";
  document.querySelector("#disguise").textContent = p.disguise ? "还原" : "伪装";
  fontValue.textContent = `${p.fontSize}px`;
  indentToggle.textContent = `首行缩进：${p.indent !== false ? "开" : "关"}`;
  if (document.activeElement !== disguiseInput) {
    disguiseInput.value = p.disguiseTitle || "工作记录.docx";
  }

  for (const btn of document.querySelectorAll("#theme-group button")) {
    btn.classList.toggle("active-chip", btn.dataset.theme === (p.theme || "auto"));
  }
  for (const btn of document.querySelectorAll("#lh-group button")) {
    btn.classList.toggle("active-chip", btn.dataset.lh === (p.lineHeight || "normal"));
  }

  // Properly update or restore reader titles when toggling disguise on/off.
  const navTitle = document.querySelector(".reader-book-title");
  if (navTitle) {
    navTitle.textContent = p.disguise ? p.disguiseTitle : state.bookTitle || "微信读书";
  }
  const chTitle = document.querySelector(".chapter-title");
  if (chTitle) {
    chTitle.textContent = p.disguise ? p.disguiseTitle : currentChapterObj().title;
  }
}

function savePrefs() {
  post({
    type: "save-prefs",
    fontSize: state.prefs.fontSize,
    lineHeight: state.prefs.lineHeight,
    theme: state.prefs.theme,
    indent: state.prefs.indent,
    disguise: state.prefs.disguise,
    disguiseTitle: state.prefs.disguiseTitle,
    shelfGroup: state.prefs.shelfGroup,
    shelfSort: state.prefs.shelfSort,
  });
}

function syncTabs() {
  const readerTab = document.querySelector("#tab-reader");
  readerTab.hidden = !state.bookId;
  for (const btn of tabsBar.querySelectorAll(".tab")) {
    btn.classList.toggle("active", btn.dataset.tab === state.activeTab);
  }
  document.querySelector("#logout").hidden = !state.loggedIn;
}

function switchTab(tab) {
  state.activeTab = tab;
  syncTabs();
  if (tab === "store") {
    renderStore();
  } else if (tab === "reader" && state.bookId) {
    if (state.chapterData) renderChapter(state.chapterData, false);
    else openBook({ id: state.bookId, title: state.bookTitle, author: state.author });
  } else {
    state.activeTab = "shelf";
    syncTabs();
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
  syncTabs();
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
  if (mode === "all") {
    return [{ key: "all", name: "", books }];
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
  // mode === "archive"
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
    buckets.push({
      key: "arc-other",
      name: `未分组（${ungrouped.length}）`,
      books: ungrouped,
    });
  }
  return buckets;
}

function renderBookCard(book) {
  const card = el("div", "book-card clickable");
  const head = el("div", "book-head");
  const title = el("div", "book-title", book.title);
  const notesBtn = el("button", null, "笔记");
  notesBtn.title = "查看本书划线与想法";
  notesBtn.addEventListener("click", (event) => {
    event.stopPropagation();
    openBookNotesDirectly(book);
  });
  head.append(title, notesBtn);

  const meta = el("div", "book-meta");
  if (book.author) meta.append(el("span", null, book.author));
  if (book.finished || (book.progress != null && book.progress >= 100)) {
    meta.append(el("span", "badge accent", "已读完"));
  } else if (book.progress != null && book.progress > 0) {
    meta.append(el("span", "badge", `进度 ${book.progress}%`));
  } else {
    meta.append(el("span", null, "未开始"));
  }

  card.append(head, meta);
  if (book.progress != null && book.progress > 0) {
    const track = el("div", "progress-track");
    const fill = el("div", "progress-fill");
    fill.style.width = `${Math.min(100, book.progress)}%`;
    track.append(fill);
    card.append(track);
  }
  card.addEventListener("click", () => openBook(book));
  return card;
}

function renderShelf() {
  if (state.activeTab !== "shelf") return;
  main.replaceChildren();
  const wrap = el("section", "shelf-wrap");

  // Resume card from last reading session or cloud lastReadBookId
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
    info.append(
      el("span", "muted", "上次阅读"),
      el("strong", null, resumeSource.title)
    );
    if (resumeSource.chapterTitle) {
      info.append(el("span", "muted", resumeSource.chapterTitle));
    }
    const go = el("button", "primary", "继续阅读");
    go.addEventListener("click", () =>
      openBook({ id: resumeSource.id, title: resumeSource.title, author: resumeSource.author })
    );
    resume.append(info, go);
    wrap.append(resume);
  }

  // Search + refresh toolbar
  const toolbar = el("div", "toolbar-row");
  const search = document.createElement("input");
  search.type = "search";
  search.placeholder = `筛选书架（共 ${state.books.length} 本，支持书名/作者）`;
  search.value = state.shelfSearch;
  const refresh = el("button", null, "刷新");
  refresh.addEventListener("click", () => {
    showBanner("正在同步书架…");
    post({ type: "shelf" }, "shelf");
  });
  toolbar.append(search, refresh);
  wrap.append(toolbar);

  // Group + sort bar
  const filterRow = el("div", "filter-row");
  const groupChips = el("div", "chip-row");
  for (const [key, label] of [
    ["all", "全部"],
    ["archive", "云端分组"],
    ["status", "阅读状态"],
  ]) {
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
      q
        ? state.books.filter((b) => `${b.title} ${b.author}`.toLowerCase().includes(q))
        : state.books
    );
    if (filtered.length === 0) {
      const empty = el("div", "empty-card");
      empty.append(
        el("p", "muted", state.books.length ? "没有匹配的书籍，试试其他关键词。" : "书架目前是空的，可以去「书城」搜书加入书架。")
      );
      if (!state.books.length) {
        const goStore = el("button", "primary", "去书城找书");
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
        for (const book of bucket.books) {
          groupList.append(renderBookCard(book));
        }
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
  syncTabs();
}

/* ==================== Bookstore View ==================== */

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
    if (!kw) return;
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
  });
  toolbar.append(input, searchBtn);
  wrap.append(toolbar);

  if (state.storeLoading && state.storeBooks.length === 0) {
    wrap.append(el("p", "muted", "正在搜索书城…"));
    main.append(wrap);
    return;
  }

  if (!state.storeQuery) {
    wrap.append(
      el("p", "muted", "输入书名或作者搜索微信读书全库（未登录也可浏览；登录后可直接加入书架并阅读）。")
    );
    main.append(wrap);
    return;
  }

  if (state.storeBooks.length === 0) {
    wrap.append(el("p", "muted", `没有找到与“${state.storeQuery}”相关的图书。`));
    main.append(wrap);
    return;
  }

  wrap.append(el("span", "muted", `找到约 ${state.storeTotal} 条结果，已显示 ${state.storeBooks.length} 本`));
  const shelfIds = new Set(state.books.map((b) => b.id));
  const list = el("div", "book-list");

  for (const book of state.storeBooks) {
    const card = el("div", "book-card");
    card.append(el("div", "book-title", book.title));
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
    card.append(meta);
    if (book.intro) {
      const intro = el("p", "store-intro", book.intro);
      intro.title = "点击展开/收起简介";
      intro.addEventListener("click", () => intro.classList.toggle("expanded"));
      card.append(intro);
    }
    const actions = el("div", "row-actions");
    const readBtn = el("button", "primary", "开始阅读");
    readBtn.addEventListener("click", () => {
      if (!state.loggedIn) {
        showBanner("请先在「书架」登录微信读书后再阅读正文", true);
        switchTab("shelf");
        return;
      }
      openBook({ id: book.id, title: book.title, author: book.author });
    });

    const inShelf = shelfIds.has(book.id);
    const addBtn = el("button", null, inShelf ? "✓ 已在书架" : "+ 加入书架");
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
    card.append(actions);
    list.append(card);
  }
  wrap.append(list);

  if (state.storeHasMore) {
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
  syncTabs();
}

/* ==================== Reader View ==================== */

function openBook(book) {
  state.bookId = book.id;
  state.bookTitle = book.title || "微信读书";
  state.author = book.author || "";
  state.chapters = [];
  state.chapterUid = 0;
  state.cloudChapterUid = 0;
  state.chapterData = null;
  state.tocOpen = false;
  state.notesOpen = false;
  state.findOpen = false;
  state.activeTab = "reader";
  syncTabs();
  showBanner("");
  main.replaceChildren(el("p", "muted", `正在打开《${state.bookTitle}》目录…`));
  post({ type: "book", bookId: book.id }, "book");
}

function openBookNotesDirectly(book) {
  state.bookId = book.id;
  state.bookTitle = book.title || "微信读书";
  state.author = book.author || "";
  state.notesOpen = true;
  state.notesLoading = true;
  state.notesList = [];
  state.activeTab = "reader";
  syncTabs();
  showBanner("");
  main.replaceChildren(el("p", "muted", `正在读取《${state.bookTitle}》的划线与想法…`));
  post({ type: "book", bookId: book.id }, "book");
  post({ type: "notes", bookId: book.id }, "notes");
}

function loadChapter(uid, force = false) {
  const ch = state.chapters.find((c) => c.uid === uid) || { uid, title: "" };
  state.chapterUid = uid;
  state.tocOpen = false;
  state.findHits = [];
  state.findIndex = -1;
  showBanner("");
  main.replaceChildren(el("p", "muted", `正在加载「${ch.title || "章节"}」…`));
  post(
    {
      type: "chapter",
      bookId: state.bookId,
      chapterUid: uid,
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

function renderChapter(message, restoreScroll = true) {
  state.chapterData = message;
  state.chapterUid = message.chapterUid;
  state.activeTab = "reader";
  syncTabs();

  const chapters = state.chapters;
  const index = chapters.findIndex((c) => c.uid === message.chapterUid);
  const chapter = chapters[index] || { title: "本章", uid: message.chapterUid };

  main.replaceChildren();
  const wrap = el("article", "reader");

  // Sticky top reader toolbar (with Back to Shelf button!)
  const nav = el("div", "reader-nav");
  const navTop = el("div", "reader-nav-top");
  const backBtn = el("button", null, "← 书架");
  backBtn.addEventListener("click", () => switchTab("shelf"));
  const bookTitleEl = el(
    "span",
    "reader-book-title",
    state.prefs.disguise ? state.prefs.disguiseTitle : state.bookTitle
  );
  navTop.append(backBtn, bookTitleEl);

  const navTools = el("div", "reader-nav-tools");
  const leftTools = el("div", "row-actions");
  const prev = el("button", null, "上一章");
  const next = el("button", null, "下一章");
  prev.disabled = index <= 0;
  next.disabled = index < 0 || index >= chapters.length - 1;
  prev.addEventListener("click", () => goChapter(index - 1));
  next.addEventListener("click", () => goChapter(index + 1));
  leftTools.append(prev, next);

  const rightTools = el("div", "row-actions");
  const tocBtn = el("button", state.tocOpen ? "active-chip" : "", "目录");
  tocBtn.addEventListener("click", () => {
    state.tocOpen = !state.tocOpen;
    if (state.tocOpen) state.notesOpen = false;
    renderChapter(state.chapterData, false);
  });
  const findBtn = el("button", state.findOpen ? "active-chip" : "", "搜索");
  findBtn.title = "章内搜索 (Ctrl+F)";
  findBtn.addEventListener("click", () => {
    state.findOpen = !state.findOpen;
    renderChapter(state.chapterData, false);
    if (state.findOpen) document.querySelector("#chapter-find-input")?.focus();
  });
  const notesBtn = el("button", state.notesOpen ? "active-chip" : "", "笔记");
  notesBtn.addEventListener("click", () => {
    state.notesOpen = !state.notesOpen;
    if (state.notesOpen) {
      state.tocOpen = false;
      state.notesLoading = true;
      post({ type: "notes", bookId: state.bookId }, "notes");
    }
    renderChapter(state.chapterData, false);
  });
  const editorBtn = el("button", null, "编辑器");
  editorBtn.title = "在 OpenIDEA 编辑器中以 Markdown 打开当前章";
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

  rightTools.append(tocBtn, findBtn, notesBtn, editorBtn);
  navTools.append(leftTools, rightTools);
  nav.append(navTop, navTools);
  wrap.append(nav);

  // Meta bar: chapter progress + cache indicator + cloud progress sync offer
  const metaBar = el("div", "reader-meta-bar");
  const metaLeft = el(
    "span",
    null,
    chapters.length > 0 && index >= 0 ? `第 ${index + 1} / ${chapters.length} 章` : "阅读中"
  );
  const metaRight = el("div", "row-actions");
  if (message.fromCache) {
    const reloadBtn = el("button", null, "已缓存 · 刷新");
    reloadBtn.addEventListener("click", () => loadChapter(chapter.uid, true));
    metaRight.append(reloadBtn);
  }
  if (state.cloudChapterUid && state.cloudChapterUid !== message.chapterUid) {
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
    metaRight.append(syncBtn);
  }
  metaBar.append(metaLeft, metaRight);
  wrap.append(metaBar);

  // In-chapter find bar
  if (state.findOpen) {
    const findBar = el("div", "find-bar");
    const findInput = document.createElement("input");
    findInput.id = "chapter-find-input";
    findInput.type = "search";
    findInput.placeholder = "在本章中搜索…";
    findInput.value = state.findQuery;
    const countSpan = el("span", "find-count", "");
    const prevHit = el("button", null, "↑");
    const nextHit = el("button", null, "↓");
    const closeFind = el("button", null, "×");

    const runFind = (advance = 0) => {
      state.findQuery = findInput.value;
      const bodyEl = document.querySelector(".chapter-body");
      if (!bodyEl) return;
      renderChapterBlocks(bodyEl, message, state.findQuery);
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
      if (event.key === "Escape") {
        state.findOpen = false;
        state.findQuery = "";
        renderChapter(state.chapterData, false);
      }
    });
    prevHit.addEventListener("click", () => runFind(-1));
    nextHit.addEventListener("click", () => runFind(1));
    closeFind.addEventListener("click", () => {
      state.findOpen = false;
      state.findQuery = "";
      renderChapter(state.chapterData, false);
    });
    findBar.append(findInput, countSpan, prevHit, nextHit, closeFind);
    wrap.append(findBar);
  }

  // TOC Panel
  if (state.tocOpen) {
    wrap.append(buildTocPanel());
  }

  // Notes Panel
  if (state.notesOpen) {
    wrap.append(buildNotesPanel());
  }

  // Chapter Heading
  wrap.append(
    el("h1", "chapter-title", state.prefs.disguise ? state.prefs.disguiseTitle : chapter.title)
  );

  // Chapter Content
  const hasBlocks = Array.isArray(message.blocks) && message.blocks.length > 0;
  const hasParagraphs = Array.isArray(message.paragraphs) && message.paragraphs.length > 0;

  if (message.encrypted) {
    const empty = el("div", "empty-card");
    empty.append(
      el("strong", null, "未能直接解析本章正文"),
      el(
        "p",
        "muted",
        "可能原因：本章为付费/试读章节、特殊加密排版，或会话已需要刷新。你可以重试加载，或在浏览器中阅读原版。"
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
    const empty = el("div", "empty-card");
    empty.append(el("p", "muted", "这一章没有可显示的正文内容。"));
    const openWeb = el("button", null, "在浏览器中查看");
    openWeb.addEventListener("click", () => post({ type: "open-external", bookId: state.bookId }));
    empty.append(openWeb);
    wrap.append(empty);
  } else {
    const body = el("div", "chapter-body");
    renderChapterBlocks(body, message, state.findOpen ? state.findQuery : "");
    wrap.append(body);
  }

  if (message.truncated) {
    wrap.append(el("p", "muted", "这一章特别长，末尾部分已被截断，可点击「浏览器」阅读完整内容。"));
  }

  // Bottom navigation bar
  const footer = el("div", "reader-footer");
  const bPrev = el("button", null, "← 上一章");
  const bToc = el("button", null, "目录");
  const bNext = el("button", "primary", "下一章 →");
  bPrev.disabled = index <= 0;
  bNext.disabled = index < 0 || index >= chapters.length - 1;
  bPrev.addEventListener("click", () => goChapter(index - 1));
  bToc.addEventListener("click", () => {
    state.tocOpen = true;
    state.notesOpen = false;
    renderChapter(state.chapterData, false);
    main.scrollTop = 0;
  });
  bNext.addEventListener("click", () => goChapter(index + 1));
  footer.append(bPrev, bToc, bNext);
  wrap.append(footer);

  main.append(wrap);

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
    });
  }
}

const imageDataCache = new Map(); // url -> dataUrl
const imageErrorCache = new Map(); // url -> message
const imageQueue = [];
const imagePending = new Set();
let imageActiveCount = 0;
const MAX_CONCURRENT_IMAGES = 2;

function enqueueImageFetch(url, force = false) {
  if (!url) return;
  if (!force && (imageDataCache.has(url) || imagePending.has(url))) return;
  if (force) {
    imageDataCache.delete(url);
    imageErrorCache.delete(url);
  }
  imagePending.add(url);
  imageQueue.push(url);
  drainImageQueue();
}

function drainImageQueue() {
  while (imageActiveCount < MAX_CONCURRENT_IMAGES && imageQueue.length > 0) {
    const url = imageQueue.shift();
    if (!url) continue;
    imageActiveCount += 1;
    post({ type: "fetch-image", url });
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
  if (caption) {
    overlay.append(el("p", "lightbox-caption", caption));
  }
  document.body.append(overlay);
}

function closeImageLightbox() {
  const existing = document.querySelector("#image-lightbox");
  if (existing) existing.remove();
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
    figure.append(el("span", "disguise-img-fallback muted", "[附图]"));
    return;
  }

  const errMsg = imageErrorCache.get(url);
  if (errMsg) {
    const box = el("div", "img-placeholder img-error-box");
    box.append(el("span", null, alt ? `${alt}（${errMsg}）` : errMsg));
    const retry = el("button", null, "重试加载");
    retry.addEventListener("click", () => {
      imageErrorCache.delete(url);
      populateFigure(figure, url, alt);
      enqueueImageFetch(url, true);
    });
    box.append(retry);
    figure.append(box);
    return;
  }

  const loading = el("div", "img-placeholder", alt ? `正在加载插图：${alt}…` : "正在加载插图…");
  figure.append(loading);
  enqueueImageFetch(url);
}

function refreshFiguresForUrl(url) {
  for (const figure of document.querySelectorAll("figure.chapter-figure")) {
    if (figure.dataset.imgSrc === url) {
      populateFigure(figure, url, figure.dataset.imgAlt || "");
    }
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
    if (pos > start) {
      parent.append(document.createTextNode(text.slice(start, pos)));
    }
    const mark = el("mark", "hit", text.slice(pos, pos + q.length));
    parent.append(mark);
    start = pos + q.length;
    pos = lower.indexOf(qLower, start);
  }
  if (start < text.length) {
    parent.append(document.createTextNode(text.slice(start)));
  }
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

    let node;
    if (block.kind === "heading") node = document.createElement("h2");
    else if (block.kind === "subheading") node = document.createElement("h3");
    else if (block.kind === "quote") node = document.createElement("blockquote");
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
  head.append(el("strong", null, `目录（${state.chapters.length} 章）`));
  const close = el("button", null, "收起");
  close.addEventListener("click", () => {
    state.tocOpen = false;
    renderChapter(state.chapterData, false);
  });
  head.append(close);

  const filter = document.createElement("input");
  filter.type = "search";
  filter.placeholder = "筛选章节标题…";
  filter.value = state.tocFilter;

  const list = el("div", "toc-list");
  const drawToc = () => {
    list.replaceChildren();
    const q = state.tocFilter.trim().toLowerCase();
    const items = q
      ? state.chapters.filter((c) => c.title.toLowerCase().includes(q))
      : state.chapters;
    if (items.length === 0) {
      list.append(el("p", "muted", "没有匹配的章节"));
      return;
    }
    for (const ch of items) {
      const btn = el("button", ch.uid === state.chapterUid ? "toc-item current" : "toc-item", ch.title);
      btn.dataset.level = String(ch.level || 1);
      btn.addEventListener("click", () => loadChapter(ch.uid));
      list.append(btn);
    }
  };
  filter.addEventListener("input", () => {
    state.tocFilter = filter.value;
    drawToc();
  });

  card.append(head, filter, list);
  drawToc();
  return card;
}

function buildNotesPanel() {
  const card = el("div", "panel-card");
  const head = el("div", "panel-head");
  head.append(el("strong", null, `我的划线与想法（${state.notesList.length}）`));
  const actions = el("div", "row-actions");
  const exportBtn = el("button", "primary", "导出到编辑器");
  exportBtn.addEventListener("click", () => {
    post({
      type: "export-notes",
      bookId: state.bookId,
      bookTitle: state.bookTitle,
      author: state.author,
    });
  });
  const close = el("button", null, "收起");
  close.addEventListener("click", () => {
    state.notesOpen = false;
    renderChapter(state.chapterData, false);
  });
  actions.append(exportBtn, close);
  head.append(actions);
  card.append(head);

  if (state.notesLoading) {
    card.append(el("p", "muted", "正在读取本书的划线和想法…"));
    return card;
  }
  if (state.notesList.length === 0) {
    card.append(el("p", "muted", "这本书暂时没有划线或想法记录。"));
    return card;
  }

  const list = el("div", "notes-list");
  for (const note of state.notesList) {
    const item = el("div", "note-item");
    const cap = el("span", "muted", note.chapterTitle || "未分章");
    item.append(cap);
    if (note.markText) {
      item.append(el("blockquote", "note-quote", note.markText));
    }
    if (note.content) {
      item.append(el("p", "note-thought", `想法：${note.content}`));
    }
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
      who.textContent = state.loggedIn ? state.name : "";
      syncTabs();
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
      who.textContent = state.name;
      showBanner("");
      state.activeTab = "shelf";
      syncTabs();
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
      state.chapters = [];
      state.chapterUid = 0;
      state.chapterData = null;
      state.activeTab = "shelf";
      who.textContent = "";
      state.qrSvg = "";
      state.qrHint = "已退出登录，正在重新生成二维码…";
      syncTabs();
      renderLogin();
      post({ type: "start-login" });
      break;

    case "command-refresh-shelf":
      if (state.loggedIn) {
        state.activeTab = "shelf";
        syncTabs();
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

    case "book":
      if (isStale(message, "book")) return;
      state.chapters = message.chapters || [];
      state.cloudChapterUid = message.cloudChapterUid || 0;
      if (message.fromCache) showBanner("网络波动，已从本地缓存加载目录");
      const targetUid = message.resumeUid || state.chapters[0]?.uid;
      if (targetUid) {
        loadChapter(targetUid);
      } else {
        showBanner("这本书没有可读的章节", true);
      }
      break;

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
      break;

    case "image-data":
      imageActiveCount = Math.max(0, imageActiveCount - 1);
      imagePending.delete(message.url);
      if (message.url && message.dataUrl) {
        imageDataCache.set(message.url, message.dataUrl);
        imageErrorCache.delete(message.url);
        refreshFiguresForUrl(message.url);
      }
      drainImageQueue();
      break;

    case "image-error":
      imageActiveCount = Math.max(0, imageActiveCount - 1);
      imagePending.delete(message.url);
      if (message.url) {
        imageErrorCache.set(message.url, message.message || "图片加载失败");
        refreshFiguresForUrl(message.url);
      }
      drainImageQueue();
      break;

    case "notes":
      if (isStale(message, "notes")) return;
      state.notesLoading = false;
      state.notesList = message.notes || [];
      if (state.activeTab === "reader" && state.chapterData) {
        renderChapter(state.chapterData, false);
      }
      break;

    case "search-results":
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

    case "added-shelf":
      showBanner("已加入书架，正在同步…");
      post({ type: "shelf" }, "shelf");
      break;

    case "editor-opened":
      showBanner("已在编辑器标签中打开当前章节");
      break;

    case "notes-exported":
      showBanner("已在编辑器标签中导出读书笔记");
      break;

    case "cache-cleared":
      showBanner(`已清理本地缓存（共 ${message.count || 0} 项）`);
      break;

    case "error":
      stopPoll();
      state.storeLoading = false;
      state.notesLoading = false;
      showBanner(message.message || "操作失败", true);
      if (message.message && message.message.includes("登录已失效")) {
        state.loggedIn = false;
        who.textContent = "";
        state.activeTab = "shelf";
        syncTabs();
        renderLogin();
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

brand.addEventListener("click", () => {
  if (state.prefs.disguise) return;
  switchTab("shelf");
});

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

const commitDisguiseTitle = () => {
  const val = disguiseInput.value.trim() || "工作记录.docx";
  state.prefs.disguiseTitle = val;
  applyPrefs();
  savePrefs();
  showBanner("伪装标题已保存");
};
document.querySelector("#disguise-save").addEventListener("click", commitDisguiseTitle);
disguiseInput.addEventListener("keydown", (event) => {
  if (event.key === "Enter") commitDisguiseTitle();
});

document.querySelector("#clear-cache").addEventListener("click", () => {
  post({ type: "clear-cache" });
});

function toggleDisguise() {
  state.prefs.disguise = !state.prefs.disguise;
  if (state.prefs.disguise) settingsPanel.hidden = true;
  applyPrefs();
  savePrefs();
}

document.querySelector("#disguise").addEventListener("click", toggleDisguise);
document.querySelector("#browser").addEventListener("click", () => {
  post({ type: "open-external", bookId: state.activeTab === "reader" ? state.bookId : "" });
});
document.querySelector("#logout").addEventListener("click", () => post({ type: "logout" }));

/* ==================== Keyboard Shortcuts ==================== */

document.addEventListener("keydown", (event) => {
  // Alt+D: Boss key toggle disguise anywhere
  if (event.altKey && !event.ctrlKey && !event.metaKey && event.key.toLowerCase() === "d") {
    event.preventDefault();
    toggleDisguise();
    return;
  }

  // Ctrl+F / Cmd+F inside reader opens in-chapter search
  if (
    state.activeTab === "reader" &&
    state.chapterData &&
    !state.prefs.disguise &&
    (event.ctrlKey || event.metaKey) &&
    event.key.toLowerCase() === "f"
  ) {
    event.preventDefault();
    state.findOpen = true;
    renderChapter(state.chapterData, false);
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
      state.findOpen = false;
      state.findQuery = "";
      if (state.chapterData) renderChapter(state.chapterData, false);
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
    if (!state.prefs.disguise) {
      state.tocOpen = !state.tocOpen;
      state.notesOpen = false;
      renderChapter(state.chapterData, false);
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
syncTabs();
openidea.onMessage(onMessage);
post({ type: "hello" });
