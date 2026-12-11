# 微信读书 for OpenIDEA

在 [OpenIDEA](https://github.com/l0ng-ai/openidea) 右侧工具窗口里扫码登录 [微信读书](https://weread.qq.com)，打开书架，阅读章节。登录会话写在插件自己的本地存储里，重启 IDE 后不必重新扫码（会话本身过期时除外）。

**English.** This is an OpenIDEA plugin (`guqihao.weread`) that signs in to WeChat Read with the site's QR-login API and shows the shelf and chapter text in a tool window. OpenIDEA cannot embed `weread.qq.com` as a real browser: plugin pages are sandboxed and have no cookies, so a JCEF-style iframe would not keep a login. The plugin talks to the site with `net.fetch` and stores `vid` / `skey` in plugin storage. The current chapter can also be opened as a read-only Markdown editor tab. A real phone scan was not exercised on the build machine.

## 能做什么

- 右侧工具窗口「微信读书」。
- 用微信扫描插件生成的二维码登录。需要验证码时可以在窗口里输入。
- 登录成功后列出书架，点开一本书按章节阅读。
- 字号、纸感背景、上一章 / 下一章（方向键也可以）。
- 「伪装」把标题换成「工作记录.docx」，方便把窗口留在屏幕上。
- 「浏览器」用系统浏览器打开微信读书或当前这本书的网页阅读器。
- 「编辑器」把当前章放进只读 Markdown 标签，可以用 IDE 的预览来看。
- 「退出」清掉本机保存的会话。

查找操作里也可以搜「微信读书:」。

## 为什么没有直接嵌网页

IntelliJ 上的微信读书插件是在工具窗口里放一个 JCEF（Chromium）浏览器，打开 `https://weread.qq.com/`。JCEF 有自己的 Cookie 库，所以扫码登录能留下来。

OpenIDEA 的插件不是这样工作的：

- 插件是沙箱里的 WebAssembly 组件（WIT 包 `openidea:plugin`），不能自己开 WebView。
- 工具窗口可以是插件自带的网页（`[[contributes.views]]` 的 `web`）。这页从 `openidea-plugin:` 这个 IDE 自己的地址加载，源是不透明的，内容安全策略是 `sandbox allow-scripts`，没有 Cookie、没有本地存储，也不能随便访问网络。见 [`src-tauri/src/plugin_web.rs`](https://github.com/l0ng-ai/openidea/blob/main/src-tauri/src/plugin_web.rs) 里的 `HTML_CSP`。
- API 1.16 允许在声明了 `frames`、并且用户批准了对应 `net:` 权限之后，用 `<iframe>` 嵌指定的 `https://` 源。官方说明写明：被嵌的页面仍在这个沙箱里，不透明源、没有 Cookie 和存储，也拿不到 `window.openidea`；站点若带 `X-Frame-Options` 或 `frame-ancestors`，页面会是空白。文档：[Views and decorations](https://openidea.sh/en/plugins/guides/views)（Embedded pages）。

2026-12-11 直接请求 `https://weread.qq.com/` 时，响应头里没有 `X-Frame-Options`，也没有 `frame-ancestors`。即便如此，沙箱不保存 Cookie，微信读书的登录（`wr_vid` / `wr_skey`，以及请求头 `x-vid` / `x-skey`）无法在 iframe 里完成并在重启后保留。所以这个插件不嵌官网，而是自己请求官网正在用的接口，把会话放进插件存储。

插件存储不是系统钥匙串。OpenIDEA 的 `secrets` 能力只允许插件写入密钥，读不回来，因此没法用它来附带登录态。会话以 JSON 形式放在 `storage` 里，只属于这个插件，卸载插件时由 IDE 删掉。

## 构建

需要 Rust 1.85 或更新（`edition = "2024"`），以及 `wasm32-wasip2` 目标。SDK 固定在 OpenIDEA 标签 [`v0.1.59`](https://github.com/l0ng-ai/openidea/releases/tag/v0.1.59)（插件 API 1.22）。

```bash
rustup target add wasm32-wasip2
cargo test
cargo build --release --target wasm32-wasip2
mkdir -p dist
cp target/wasm32-wasip2/release/openidea_weread.wasm dist/plugin.wasm
```

仓库里已经提交了编好的 `dist/plugin.wasm`，只想试用可以先不重新编译。改了 Rust 代码之后要重新执行上面的复制，否则 IDE 加载的仍是旧组件。

## 安装和使用

插件清单要求 `engines.openidea = "^1.19"`。OpenIDEA 0.1.59 的插件 API 是 1.22，可以加载。更老的 API 会被 IDE 拒绝。

1. 安装与 IDE 版本匹配的命令行工具（官方快速开始里的装法）：

   ```bash
   cargo install --locked --git https://github.com/l0ng-ai/openidea --tag v0.1.59 ide-host --bin openidea-plugin
   ```

2. 在本仓库目录执行 `openidea-plugin link .`。
3. 打开 OpenIDEA，进入 **设置 › 插件**，允许这个已链接的插件。
4. 安装时会要求批准：
   - `storage`：记住登录和阅读进度。
   - `net:weread.qq.com`：登录、用户信息、章节正文。
   - `net:i.weread.qq.com`：书架和目录。
5. 右侧条上打开「微信读书」，用微信扫描二维码，在手机上确认登录。
6. 点一本书开始读。方向键切换章节。「编辑器」在编辑区打开当前章。「浏览器」回到官网的完整阅读器。

`openidea-plugin link` 是官方文档里的加载方式（见 [Quickstart](https://openidea.sh/en/plugins/quickstart)）。这个环境里没有安装 OpenIDEA 本体，所以没有在真实 IDE 里点过安装对话框。

## 已知限制

- 这不是官网阅读器。划线、听书、复杂排版、图片书和加密章节显示不了。遇到加密正文时，用「浏览器」打开原页。
- 阅读进度只记在本机（上次看到的章节），不会写回微信读书，避免插件猜错进度接口把账号里的进度改掉。
- 登录长轮询在官网侧最长大约一分钟，而插件单次调用大约只有 5 秒。插件把等待切成约 3.5 秒一片。扫码之后如果窗口还停在二维码上，等下一轮即可；二维码失效就点「刷新二维码」。
- `wr_skey` 会过期。接口返回 401 时插件会忘掉会话并要求重新扫码。刷新 Cookie 的逻辑只采信响应里的 `Set-Cookie`。
- 书架封面没有拉下来。封面分散在多个 CDN 上，每多一个域名就要多一条 `net:` 授权。
- 伪装只改这个窗口的标题和样式，不会拦截截图或系统切换。
- 正文在插件里先转成纯文本再交给页面，避免把章节 HTML 当作可执行内容插进工具窗口。特别长的章节会截断。

## 这次实际跑过的检查

在构建机上：

- `cargo test`：15 项通过（登录 JSON、书架、目录、章节 HTML、二维码 SVG、用模拟宿主走一遍登录 / 书架 / 章节，并确认页面消息里不出现 `skey`）。
- `cargo clippy --all-targets -- -D warnings` 通过。
- `cargo build --release --target wasm32-wasip2` 得到约 340KB 的 `dist/plugin.wasm`。
- `node --check web/app.js` 通过。
- 对 `https://weread.qq.com/api/auth/getLoginUid` 的一次真实请求返回了 UUID。`getLoginInfo` 在未扫码时会挂起，直到超时，符合网页的长轮询。

没有做、也做不到的：用手机完成一次真实扫码，以及在装好的 OpenIDEA 里打开工具窗口。登录是否被微信风控、章节接口对某些书是否改成只返回密文，都要在真机上再看。

## 调研

### OpenIDEA 插件机制

依据的是上游仓库和文档，不是 IntelliJ 的插件 API。

| 内容 | 位置 |
| --- | --- |
| 插件是 WASM 组件，能力要用户批准 | [Architecture and sandbox](https://openidea.sh/en/plugins/architecture)，代码在 `crates/ide-plugin` 与 `sdk/rust/openidea-plugin` |
| 清单 `plugin.toml`：视图、命令、`web`、`engines.openidea` | [Quickstart](https://openidea.sh/en/plugins/quickstart)，以及仓库 `plugins/README.md` |
| 工具窗口、HTML 沙箱、`frames`、编辑器内容标签 | [Views and decorations](https://openidea.sh/en/plugins/guides/views)，源文件 `docs/en/plugins/guides/views.mdx` |
| 网页沙箱的 CSP | [`src-tauri/src/plugin_web.rs`](https://github.com/l0ng-ai/openidea/blob/main/src-tauri/src/plugin_web.rs) |
| HTTP：`host::fetch`，`net:<主机>` | [`sdk/rust/openidea-plugin/wit/io.wit`](https://github.com/l0ng-ai/openidea/blob/v0.1.59/sdk/rust/openidea-plugin/wit/io.wit) 的 `interface net` |
| 持久化：`host::storage`，64 MiB | [Permissions and capabilities](https://openidea.sh/en/plugins/capabilities) |
| 用系统浏览器打开链接：`host::open_url` | `wit` 里的 `ui.open-url` |
| 本插件编译所针对的 SDK | 标签 `v0.1.59`，WIT 包版本 `openidea:plugin@1.22.0` |

命令行 `openidea-plugin new` 生成的依赖就是 `{ git = "https://github.com/l0ng-ai/openidea", tag = "v…" }`。本仓库同样这样依赖 SDK，没有把上游源码复制进来。

### 看过的 IntelliJ 插件

公开源码里，把微信读书嵌进 IDE 的主要是 [cirry/Weread-Jetbrains-Plugin](https://github.com/cirry/Weread-Jetbrains-Plugin)（MIT）。工具窗口工厂 [`MyToolWindowFactory.kt`](https://github.com/cirry/Weread-Jetbrains-Plugin/blob/main/src/main/kotlin/com/github/cirry/wereadjetbrainsplugin/toolWindow/MyToolWindowFactory.kt) 在 `JBCefApp.isSupported()` 时创建一个 `JBCefBrowser`，`loadURL("https://weread.qq.com/")`，否则显示「不支持」。`plugin.xml` 把窗口 id 定为 `WeRead`。源码里没有单独的 User-Agent、Cookie 导入、隐藏页面元素或老板键；这些都交给 JCEF 里的真实网页。方向键翻页是网页自己的行为。README 要求先把窗口拖到合适大小。

在 GitHub 上用 `weread.qq.com` 搜索 Kotlin / Java，能对上「IDE 工具窗口 + JCEF」的就是这一份。JetBrains Marketplace 上搜 “Weread / 微信读书” 会看到同类插件，但这里没能打开可用的商店页面，因此没有把没读过源码的插件写成已经分析过。JCEF 的一般用法见 [Embedded Browser (JCEF)](https://plugins.jetbrains.com/docs/intellij/embedded-browser-jcef.html)。

网页登录接口已经不是 2022 年文章里的 `/web/login/getuid`（现在返回 404）。当前首页脚本请求的是：

- `GET /api/auth/getLoginUid` → `{ "uid" }`
- 二维码内容是 `https://weread.qq.com/web/confirm?uid=…`（插件在本地画成 SVG，不从外站加载脚本）
- `GET /api/auth/getLoginInfo?uid=…` 长轮询，成功时带 `accessToken` 和 `webLoginVid`
- 书架 `GET https://i.weread.qq.com/shelf/sync`
- 目录 `POST https://i.weread.qq.com/book/chapterInfos`
- 正文先试 `https://weread.qq.com/web/book/chapter/e_{uid}`，不行再试 `https://i.weread.qq.com/book/chapter/e`

这些路径来自官网当前的前端包，不是从 IntelliJ 插件抄来的。IntelliJ 插件没有自己实现这套协议。

## 许可

[MIT](LICENSE)。不包含微信读书的页面、脚本或图书正文。使用微信读书账号须遵守其服务条款。
