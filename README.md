# 微信读书 for OpenIDEA

在 [OpenIDEA](https://github.com/l0ng-ai/openidea) 右侧工具窗口里阅读 [微信读书](https://weread.qq.com)：同步书架封面与云端分组、浏览公众号分页历史文章、逛书城榜单与搜索、阅读完整章节正文/代码块/高清插图/行内注释、查看个人笔记与本章书友想法、自动双向同步云端进度，并支持一键把章节或全书笔记打开到 IDE Markdown 编辑器中。

**English.** An OpenIDEA plugin (`guqihao.weread`) for reading WeChat Read inside a sleek right-side tool window. It supports QR sign-in and browser Cookie import (with automatic `/web/login/renewal` via `wr_rt`), book covers, book/Official Account shelf filtering & cloud groups, paginated Official Account (`MP_WXS_*`) history articles, bookstore rankings & search, EPUB/TXT chapter decoding with code/divider/list blocks, lazy-loaded proxied images up to 16 MiB (chunked into Blob URLs with zoom lightbox), inline expandable footnotes, zero-flicker TOC/Notes/Find drawers, personal notes + chapter community thoughts, two-way cloud reading progress sync, and background next-chapter prefetching.

## 功能一览

- **双模式登录与自动续期**：支持微信扫码登录（含验证码）以及「导入 Cookie 登录」；保存 `wr_rt` 并在 `wr_skey` 过期时通过 `/web/login/renewal` 自动无感续期。资源级 403 或风控码（`-2041`/`-2014`）会先核验 `/web/user`，绝不误清有效会话。
- **书架**：
  - 书籍封面缩略图（可视区域懒加载、静默无弹窗）、阅读进度条与「上次阅读 / 继续阅读」卡片。
  - 支持不区分大小写的书名/作者筛选、手动刷新、分类切换（全部 / 书籍 / 公众号 / 微信读书云端分组 / 阅读状态）与排序（最近阅读 / 阅读进度 / 按书名）。
- **微信公众号（`MP_WXS_*`）分页阅读**：
  - 采用三级接口瀑布流（`/web/mp/articles` → `i.weread.qq.com/mp/chapters` → `/api/mp/cover` 降级兜底），按需点击「加载更多历史文章」安全翻页，避免后台盲目刷接口触发风控。
  - 文章列表展示发布日期、支持一键刷新与本地缓存，阅读页支持查看公众号文章正文与插图、按 `reviewId` 独立缓存、一键跳转微信公众号原文，以及以 Markdown 打开到 IDE 编辑器。
- **书城发现与搜书**：
  - 未登录即可浏览飙升榜、新书榜、小说榜、总榜、神作榜及计算机/历史/文学/心理/经济理财/个人成长等分类榜单，支持全库搜索与简介展开。
  - 登录后可一键「+ 书架」或直接开读。
- **沉浸阅读体验**：
  - 极简布局（顶部单行导航 + 单行粘性阅读工具栏、实时进度百分比与阅读进度线 + 悬浮返回顶部），宽屏自动限制舒适栏宽（740px）。
  - **零闪烁抽屉**：展开/收起目录、文章列表、笔记或章内搜索时仅原地更新抽屉槽位，不销毁正文 DOM、不重绘图片、不丢失滚动位置。
  - 完整对接微信读书网页版目录与分片正文接口（EPUB/PDF `e_0/e_1/e_3`、TXT `t_0/t_1`），保留标题、引用、代码块（`<pre>` 等宽横向滚动卡片）、分割线、列表、插图与行内注释。
  - **高清插图与放大**：封面与章节插图均接入可视区域懒加载与切页取消队列，默认静默下载不刷屏后台任务栏；支持最高 16 MiB 分片回传（Blob URL）与腾讯云 COS 自动降采样，点击插图可打开 Lightbox 缩放查看。
  - **行内注释**：`qqreader-footnote` 注释渲染为行内上标 `注` 按钮，点击就地展开注释卡片，不截断句子。
  - **双向云端进度同步 & 后台预缓存**：切章自动后台预缓存下一章实现秒翻页；打开书籍读取云端进度，阅读时按设置将当前章节进度同步回微信读书云端（手机与 IDE 无缝衔接），并记住每章滚动位置。
  - **笔记与书友想法**：支持查看本书个人划线/想法（可一键导出为只读 Markdown 编辑器标签）以及「本章书友想法」。
  - **排版与快捷键**：字号（14–32px）、宋体/黑体切换、4 套主题（跟随主题 / 暖纸 / 护眼绿 / 暗夜）、三档行距、首行缩进、章内搜索（`Ctrl/Cmd+F`）、目录筛选（`T`）、`←`/`→` 切章、`Space`/`Shift+Space` 与 `J`/`K` 平滑滚动、`Esc` 关闭浮层（设置面板内置快捷键速查）。
  - **个人导入书（`CB_*`）与原版 PDF 侧边栏阅读**：自动兼容个人导入的 EPUB/TXT/PDF；当无文字分片或点击「查看原版 PDF」时，通过 `res.weread.qq.com/cos/download` 安全拉取（第三方 COS 链接不附带 Cookie、最高 16 MiB 分片回传）并在侧边栏以 `pdfjs-dist` Canvas 逐页渲染，支持页码跳转、80%–240% 缩放与暗色反色。
- **编辑器与浏览器联动**：支持将当前章/公众号文章或全书笔记以只读 Markdown 标签打开在 OpenIDEA 编辑区，或使用真实哈希链接（`/web/reader/<hash>`、`/web/mp/reader/<hash>`）直达网页版原阅读器。

命令面板中可搜索「微信读书:」执行打开、刷新书架、导入 Cookie、编辑器打开当前章、导出本书笔记、浏览器打开、退出登录等命令。

## 构建

需要 Rust 1.85 或更新（`edition = "2024"`，`wasm32-wasip2` 目标）以及 Node.js 22+（用于从 `package-lock.json` 同步 `pdfjs-dist` 前端渲染组件与中文 CMap）。SDK 固定在 OpenIDEA 标签 [`v0.1.59`](https://github.com/l0ng-ai/openidea/releases/tag/v0.1.59)（插件 API 1.22）。

```bash
npm ci
npm run build:web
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
   - `storage`：保存登录会话、阅读设置、进度与本地章节/公众号列表缓存。
   - `net:weread.qq.com`、`net:i.weread.qq.com`、`net:res.weread.qq.com`、`net:*.weread.qq.com`：请求微信读书接口、公众号历史文章与章节插图。
   - `net:*.myqcloud.com`、`net:*.tencent-cloud.com`、`net:*.tencent-cloud.net`、`net:*.qpic.cn`、`net:*.qcloudimg.com`、`net:*.gtimg.cn`、`net:*.qlogo.cn`：加载微信读书及重定向到的腾讯云/腾讯图床封面与章节插图（可选 `net:ask` 用于极少数外部图床）。

## 许可

[MIT](LICENSE)。不包含微信读书的页面、脚本或图书正文。使用微信读书账号须遵守其服务条款。
