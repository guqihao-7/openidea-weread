const main = document.querySelector("#main");
const banner = document.querySelector("#banner");
const brand = document.querySelector("#brand");
const who = document.querySelector("#who");

const state = {
  prefs: { fontSize: 20, paper: false, disguise: false, disguiseTitle: "工作记录.docx" },
  name: "",
  bookId: "",
  bookTitle: "",
  author: "",
  chapters: [],
  chapterUid: 0,
};

let pollGeneration = 0;

function post(message) {
  openidea.postMessage(JSON.stringify(message));
}

function showBanner(text) {
  banner.hidden = !text;
  banner.textContent = text || "";
}

function applyPrefs() {
  const prefs = state.prefs;
  document.documentElement.style.setProperty("--read-size", `${prefs.fontSize}px`);
  document.body.classList.toggle("paper", !!prefs.paper);
  document.body.classList.toggle("disguise", !!prefs.disguise);
  brand.textContent = prefs.disguise ? prefs.disguiseTitle : "微信读书";
  document.querySelector("#paper").textContent = prefs.paper ? "跟随主题" : "纸感";
  document.querySelector("#disguise").textContent = prefs.disguise ? "还原" : "伪装";
}

function savePrefs() {
  post({
    type: "save-prefs",
    fontSize: state.prefs.fontSize,
    paper: state.prefs.paper,
    disguise: state.prefs.disguise,
    disguiseTitle: state.prefs.disguiseTitle,
  });
}

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text != null) node.textContent = text;
  return node;
}

function renderLogin(hint) {
  main.replaceChildren();
  const wrap = el("section", "center");
  const img = document.createElement("img");
  img.className = "qr";
  img.alt = "微信读书登录二维码";
  img.id = "qr";
  wrap.append(img, el("p", "hint", hint || "正在获取二维码…"));
  wrap.append(el("p", "fine muted", "扫码后稍等几秒。登录只保存在这台电脑的插件存储里，不会写进浏览器。"));
  const refresh = el("button", null, "刷新二维码");
  refresh.addEventListener("click", () => post({ type: "start-login" }));
  wrap.append(refresh);
  main.append(wrap);
  document.querySelector("#logout").hidden = true;
}

function renderOtp(hint) {
  const wrap = el("div", "center");
  wrap.append(el("p", "hint", hint || "请输入验证码"));
  const input = document.createElement("input");
  input.type = "text";
  input.inputMode = "numeric";
  input.autocomplete = "one-time-code";
  input.placeholder = "验证码";
  input.autofocus = true;
  const button = el("button", null, "确认");
  const submit = () => post({ type: "poll", otp: input.value.trim() });
  button.addEventListener("click", submit);
  input.addEventListener("keydown", (event) => {
    if (event.key === "Enter") submit();
  });
  wrap.append(input, button);
  const slot = document.querySelector("#otp") || main.appendChild(el("div"));
  slot.id = "otp";
  slot.replaceChildren(wrap);
}

function renderShelf(books) {
  main.replaceChildren();
  const wrap = el("section", "shelf");
  const search = document.createElement("input");
  search.type = "search";
  search.placeholder = "筛选书架";
  const list = el("div", "shelf");
  const draw = () => {
    const query = search.value.trim();
    list.replaceChildren();
    const shown = books.filter((book) => `${book.title} ${book.author}`.includes(query));
    if (shown.length === 0) {
      list.append(el("p", "muted", books.length ? "没有匹配的书" : "书架是空的"));
      return;
    }
    for (const book of shown) {
      const button = el("button", "book");
      button.append(el("b", null, book.title));
      const detail = [book.author, book.progress != null ? `进度 ${book.progress}%` : ""].filter(Boolean).join(" · ");
      button.append(el("span", null, detail || "未读"));
      button.addEventListener("click", () => openBook(book));
      list.append(button);
    }
  };
  search.addEventListener("input", draw);
  wrap.append(search, list);
  main.append(wrap);
  draw();
  document.querySelector("#logout").hidden = false;
}

function openBook(book) {
  state.bookId = book.id;
  state.bookTitle = book.title;
  state.author = book.author || "";
  showBanner("");
  main.replaceChildren(el("p", "muted", "正在打开目录…"));
  post({ type: "book", bookId: book.id });
}

function renderChapter(message) {
  const chapters = state.chapters;
  const index = chapters.findIndex((chapter) => chapter.uid === message.chapterUid);
  state.chapterUid = message.chapterUid;
  const chapter = chapters[index] || { title: "本章", uid: message.chapterUid };
  main.replaceChildren();
  const wrap = el("article", "reader");
  const nav = el("div", "reader-nav");
  const prev = el("button", null, "上一章");
  const next = el("button", null, "下一章");
  const toc = el("button", null, "目录");
  const editor = el("button", null, "编辑器");
  prev.disabled = index <= 0;
  next.disabled = index < 0 || index >= chapters.length - 1;
  prev.addEventListener("click", () => goChapter(index - 1));
  next.addEventListener("click", () => goChapter(index + 1));
  toc.addEventListener("click", () => renderToc());
  editor.addEventListener("click", () => {
    post({
      type: "read-in-editor",
      bookId: state.bookId,
      chapterUid: chapter.uid,
      bookTitle: state.bookTitle,
      author: state.author,
      title: chapter.title,
    });
  });
  nav.append(prev, el("strong", null, state.prefs.disguise ? state.prefs.disguiseTitle : state.bookTitle), next, toc, editor);
  wrap.append(nav);
  wrap.append(el("h1", "chapter-title", state.prefs.disguise ? state.prefs.disguiseTitle : chapter.title));
  if (message.encrypted) {
    wrap.append(el("p", null, "这一章是微信读书的加密排版，纯文本阅读器打不开。请用右上角的「浏览器」阅读原版。"));
  } else if (!message.paragraphs || message.paragraphs.length === 0) {
    wrap.append(el("p", null, "这一章没有可显示的正文。"));
  } else {
    const article = document.createElement("article");
    for (const paragraph of message.paragraphs) {
      article.append(el("p", null, paragraph));
    }
    wrap.append(article);
  }
  if (message.truncated) wrap.append(el("p", "muted", "这一章太长，后面的内容被截断了。"));
  main.append(wrap);
  main.scrollTop = 0;
}

function renderToc() {
  const existing = document.querySelector(".toc");
  if (existing) {
    existing.remove();
    return;
  }
  const toc = el("div", "toc");
  for (const chapter of state.chapters) {
    const button = el("button", null, chapter.title);
    button.dataset.level = String(chapter.level || 1);
    button.addEventListener("click", () => {
      post({ type: "chapter", bookId: state.bookId, chapterUid: chapter.uid });
    });
    toc.append(button);
  }
  const title = document.querySelector(".chapter-title");
  if (title) title.after(toc);
}

function goChapter(index) {
  const chapter = state.chapters[index];
  if (!chapter) return;
  post({ type: "chapter", bookId: state.bookId, chapterUid: chapter.uid });
}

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
  if (message.message && message.type !== "error") showBanner(message.message);
  switch (message.type) {
    case "hello":
      state.name = message.name || "";
      who.textContent = message.loggedIn ? state.name : "";
      if (message.loggedIn) post({ type: "shelf" });
      else {
        renderLogin("正在准备二维码…");
        post({ type: "start-login" });
      }
      break;
    case "qr": {
      renderLogin(message.hint);
      const img = document.querySelector("#qr");
      if (img) img.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(message.svg)}`;
      poll();
      break;
    }
    case "pending":
      poll();
      break;
    case "need-otp":
      stopPoll();
      showBanner(message.hint);
      renderOtp(message.hint);
      break;
    case "expired":
      stopPoll();
      showBanner(message.hint);
      post({ type: "start-login" });
      break;
    case "logged-in":
      stopPoll();
      state.name = message.name || "";
      who.textContent = state.name;
      document.querySelector("#logout").hidden = false;
      showBanner("");
      post({ type: "shelf" });
      break;
    case "logged-out":
      state.name = "";
      who.textContent = "";
      renderLogin("已退出");
      post({ type: "start-login" });
      break;
    case "shelf":
      showBanner("");
      renderShelf(message.books || []);
      break;
    case "book":
      state.chapters = message.chapters || [];
      post({ type: "chapter", bookId: message.bookId, chapterUid: message.resumeUid || state.chapters[0]?.uid });
      break;
    case "chapter":
      showBanner("");
      renderChapter(message);
      break;
    case "error":
      stopPoll();
      showBanner(message.message || "出错了");
      break;
    default:
      break;
  }
}

function stopPoll() {
  pollGeneration += 1;
}

function poll() {
  const generation = ++pollGeneration;
  window.setTimeout(() => {
    if (generation !== pollGeneration) return;
    if (document.querySelector("#qr")) post({ type: "poll" });
  }, 400);
}

document.querySelector("#font-down").addEventListener("click", () => {
  state.prefs.fontSize = Math.max(15, state.prefs.fontSize - 1);
  applyPrefs();
  savePrefs();
});
document.querySelector("#font-up").addEventListener("click", () => {
  state.prefs.fontSize = Math.min(32, state.prefs.fontSize + 1);
  applyPrefs();
  savePrefs();
});
document.querySelector("#paper").addEventListener("click", () => {
  state.prefs.paper = !state.prefs.paper;
  applyPrefs();
  savePrefs();
});
document.querySelector("#disguise").addEventListener("click", () => {
  state.prefs.disguise = !state.prefs.disguise;
  applyPrefs();
  savePrefs();
  const title = document.querySelector(".chapter-title");
  if (title && state.prefs.disguise) title.textContent = state.prefs.disguiseTitle;
});
document.querySelector("#browser").addEventListener("click", () => {
  post({ type: "open-external", bookId: state.bookId || "" });
});
document.querySelector("#logout").addEventListener("click", () => post({ type: "logout" }));

document.addEventListener("keydown", (event) => {
  if (event.target instanceof HTMLInputElement) return;
  if (event.key === "ArrowLeft") goChapter(state.chapters.findIndex((chapter) => chapter.uid === state.chapterUid) - 1);
  if (event.key === "ArrowRight") goChapter(state.chapters.findIndex((chapter) => chapter.uid === state.chapterUid) + 1);
});

applyPrefs();
openidea.onMessage(onMessage);
post({ type: "hello" });
