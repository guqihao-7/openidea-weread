# 微信读书 for OpenIDEA

在 [OpenIDEA](https://github.com/l0ng-ai/openidea) 右侧工具窗口里阅读 [微信读书](https://weread.qq.com)：同步书架封面与云端分组、逛书城榜单与搜索、阅读完整章节正文与插图、展开行内注释、查看个人笔记与本章书友想法、自动双向同步云端进度，并支持一键把章节或全书笔记打开到 IDE Markdown 编辑器中。

**English.** An OpenIDEA plugin (`guqihao.weread`) for reading WeChat Read inside a sleek right-side tool window. It supports QR sign-in and browser Cookie import (with automatic `/web/login/renewal` via `wr_rt`), book covers, cloud shelf groups, bookstore rankings & search, EPUB/TXT chapter decoding, proxied chapter images with zoom lightbox, inline expandable footnotes, personal notes + chapter community thoughts, two-way cloud reading progress sync, and background next-chapter prefetching.

## 功能一览

- **双模式登录与自动续期**：支持微信扫码登录（含验证码）以及「导入 Cookie 登录」；保存 `wr_rt` 并在 `wr_skey` 过期时通过 `/web/login/renewal` 自动无感续期。
- **书架**：
  - 书籍封面缩略图、阅读进度条与「上次阅读 / 继续阅读」卡片。
  - 支持不区分大小写的书名/作者筛选、手动刷新、分组切换（全部 / 微信读书云端分组 / 阅读状态）与排序（最近阅读 / 阅读进度 / 按书名）。
- **书城发现与搜书**：
  - 未登录即可浏览飙升榜、新书榜、小说榜、总榜、神作榜及计算机/历史/文学/心理/经济理财/个人成长等分类榜单，支持全库搜索与简介展开。
  - 登录后可一键「+ 书架」或直接开读。
- **沉浸阅读体验**：
  - 极简双栏结构（顶部单行导航 + 单行粘性阅读工具栏与实时滚动进度条），把空间留给正文。
  - 完整对接微信读书网页版目录与分片正文接口（EPUB/PDF `e_0/e_1/e_3`、TXT `t_0/t_1`），保留标题、引用、插图与行内注释。
  - **章节插图与放大**：通过插件代理加载章节插图（含 SVG 嵌图）与书籍封面，点击插图可打开 Lightbox 放大查看（看人物关系图、架构图更清晰）。
  - **行内注释**：`qqreader-footnote` 注释渲染为行内上标 `注` 按钮，点击就地展开注释卡片，不截断句子。
  - **双向云端进度同步 & 后台预缓存**：切章自动后台预缓存下一章实现秒翻页；打开书籍读取云端进度，阅读时按设置将当前章节进度同步回微信读书云端（手机与 IDE 无缝衔接），并记住每章滚动位置。
  - **笔记与书友想法**：支持查看本书个人划线/想法（可一键导出为只读 Markdown 编辑器标签）以及「本章书友想法」。
  - **排版与快捷键**：字号（14–32px）、宋体/黑体切换、4 套主题（跟随主题 / 暖纸 / 护眼绿 / 暗夜）、三档行距、首行缩进、章内搜索（`Ctrl/Cmd+F`）、目录筛选（`t`）、`←`/`→` 切章、`Space`/`Shift+Space` 与 `j`/`k` 平滑滚动、`Esc` 关闭浮层。
- **编辑器与浏览器联动**：支持将当前章或全书笔记以只读 Markdown 标签打开在 OpenIDEA 编辑区，或使用真实书籍哈希链接（`/web/reader/<hash>`）直达网页版原阅读器。

命令面板中可搜索「微信读书:」执行打开、刷新书架、导入 Cookie、编辑器打开当前章、导出本书笔记、浏览器打开、退出登录等命令。

## 构建

需要 Rust 1.85 或更新（`edition = "2024"`），以及 `wasm32-wasip2` 目标。SDK 固定在 OpenIDEA 标签 [`v0.1.59`](https://github.com/l0ng-ai/openidea/releases/tag/v0.1.59)（插件 API 1.22）。

```bash
rustup target add wasm32-wasip2
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release --target wasm32-wasip2
mkdir -p dist
cp target/wasm32-wasip2/release/openidea_weread.wasm dist/plugin.wasm
```

## 安装与权限

1. 在本仓库目录执行 `openidea-plugin link .`。
2. 在 OpenIDEA 的 **设置 › 插件** 中启用插件，并允许声明的权限：
   - `storage`：保存登录会话、阅读设置、进度与本地章节缓存。
   - `net:weread.qq.com`、`net:*.weread.qq.com`、`net:*.myqcloud.com`：请求微信读书接口及加载封面/章节插图（可选 `net:*.qpic.cn` 与 `net:ask` 用于极少数外部图床）。

## 许可

[MIT](LICENSE)。不包含微信读书的页面、脚本或图书正文。使用微信读书账号须遵守其服务条款。
