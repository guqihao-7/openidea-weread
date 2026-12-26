# 微信读书 for OpenIDEA

在 [OpenIDEA](https://github.com/l0ng-ai/openidea) 右侧工具窗口里登录 [微信读书](https://weread.qq.com)，同步书架与云端分组、搜索书城、阅读章节正文、查看和导出划线想法。登录会话与本地章节缓存保存在插件自己的本地存储里，重启 IDE 后不必重新登录（会话本身过期且无法续期时除外）。

**English.** This is an OpenIDEA plugin (`guqihao.weread`) that talks to WeChat Read's web APIs over `net.fetch` and stores the session, reading progress, preferences, and bounded LRU chapter cache in plugin storage. Both QR sign-in and browser Cookie import (with automatic `/web/login/renewal` via `wr_rt`) are supported. Chapters and book notes can also be opened as read-only Markdown tabs in the IDE editor.

## 能做什么

- **双模式登录与自动续期**：支持微信扫码登录（含验证码输入），以及在扫码受限时一键切换「导入 Cookie 登录」；保存 `wr_rt` 并在 `wr_skey` 过期时通过 `/web/login/renewal` 自动无感续期。
- **书架管理**：支持「上次阅读 / 继续阅读」卡片、不区分大小写的书名/作者实时筛选、手动刷新、分组切换（全部 / 云端分组 / 阅读状态）、排序（最近阅读 / 阅读进度 / 按书名）与阅读进度条。
- **书城搜书**：未登录也可搜索微信读书书库，查看评分、在读人数与简介，登录后支持一键加入书架或直接开读。
- **章节阅读体验**：
  - 完整对接微信读书网页版目录（`data[0].updated`）与分片正文接口（EPUB/PDF `e_0/e_1/e_3` 与 TXT `t_0/t_1`），并保留结构化标题、引用与插图占位。
  - **本地章节 LRU 缓存**（最多缓存 40 章与目录）与 **章内滚动位置记忆**，自动读取云端阅读进度并支持一键同步跳转。
  - 固定顶栏（`← 书架`、上一章 / 下一章、目录、章内搜索、笔记、编辑器）与章末翻页栏。
  - 目录支持实时筛选与自动定位当前章；章内搜索支持 `Ctrl/Cmd+F` 高亮与上下跳转。
  - 4 套阅读主题（跟随主题 / 暖纸 / 护眼绿 / 暗夜）、字号（14–32px）、行距（紧凑 / 舒适 / 宽松）、首行缩进开关。
  - 快捷键：`←` / `→` 切章，`Space` / `Shift+Space` 或 `j` / `k` 平滑翻滚，`t` 目录，`Ctrl/Cmd+F` 章内搜索，`Alt+D` 老板键伪装，`Esc` 关闭浮层。
- **划线与想法笔记**：在侧边栏直接查看每本书的划线和想法，并支持一键导出为只读 Markdown 编辑器标签。
- **伪装模式**：一键将标题与状态栏伪装为自定义文档名（默认 `工作记录.docx`，可在设置里修改），再次点击「还原」即可完整恢复原书名和章节名。
- **浏览器直达**：使用微信读书网页版真实书籍哈希地址（`/web/reader/<hash>`）在系统浏览器打开当前书籍。

查找操作（命令面板）中可搜索「微信读书:」执行打开、刷新书架、导入 Cookie、切换伪装、编辑器打开当前章、导出本书笔记、退出登录等命令。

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

仓库里已提交编译好的 `dist/plugin.wasm`。修改 Rust 代码后请重新执行上述构建与复制命令。

## 安装和使用

1. 安装与 IDE 版本匹配的命令行工具：

   ```bash
   cargo install --locked --git https://github.com/l0ng-ai/openidea --tag v0.1.59 ide-host --bin openidea-plugin
   ```

2. 在本仓库目录执行 `openidea-plugin link .`。
3. 打开 OpenIDEA，进入 **设置 › 插件**，启用此插件并批准 `storage`、`net:weread.qq.com` 与 `net:i.weread.qq.com` 权限。
4. 在右侧工具窗口打开「微信读书」，扫码或粘贴浏览器 Cookie 即可开始阅读。

## 已知限制

- 付费未购章节、纯图片漫画/PDF 扫描书或特殊加密排版无法在纯文本阅读器中渲染，可点击「浏览器」打开官网原版阅读器。
- 阅读进度会读取云端进度并在本机记录章节与滚动位置，目前不主动写回微信读书阅读时长，避免误改账号记录。
- 封面图分布在多个 CDN 域名上，为最小化插件 `net:` 权限列表，暂不拉取封面图片。
- 伪装模式仅修改工具窗口界面与 IDE 状态栏显示文字。

## 许可

[MIT](LICENSE)。不包含微信读书的页面、脚本或图书正文。使用微信读书账号须遵守其服务条款。
