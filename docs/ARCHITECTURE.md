# VideoBox 架构与技术

> 受众：技术开发人员、代码贡献者。  
> 想了解产品为什么这样设计，请看 [产品介绍](PRODUCT.md)；想知道每份文档的分工，请看 [文档导览](DOCS.md)。

[← 返回 README](../README.md)

---

## 1. 定位与约束

VideoBox 是一个 **Windows 专用的视频站外壳**，不是浏览器，也不是从零实现的渲染引擎：

- 用 `tao` 管理一个无边框窗口；
- 用 `wry` / WebView2 承载站点页面；
- 用本地 HTML/JS 绘制标题栏、菜单、首页和设置页；
- Rust 只负责窗口、状态机、注入脚本、广告/更新等壳层能力。

设计约束：

- **Windows only**：依赖 WebView2、Win32 窗口操作和 WinHTTP。
- **单窗口**：新窗口请求统一在当前内容页打开。
- **复用系统运行时**：不打包 Chromium，不引入前端框架。
- **站点是外部依赖**：不修改站点代码，只做网络层和 DOM 层的保守清理。
- **本地优先**：不登录账号、不上传遥测，所有状态落在本机。

---

## 2. 技术栈

| crate | 版本 | 用途 |
|---|---|---|
| `wry` | 0.58 | WebView2 封装、注入脚本、IPC、资源过滤 |
| `tao` | 0.38 | 窗口和事件循环 |
| `webview2-com` | 0.39 | WebView2 底层接口：请求拦截、全屏事件 |
| `windows` | 0.62 | Win32：窗口放置、拖动、图标、单实例 |
| `windows-sys` | 0.59 | WinHTTP、BCrypt、ShellExecute、注册表等 |
| `anyhow` | 1 | 应用启动错误 |
| `embed-resource` | 3 | 构建期嵌入图标资源 |

没有引入异步运行时、Web 框架、序列化库或 HTTP 客户端库：HTTP 用 WinHTTP，JSON 用内置的小型解析器，SHA-256 用 BCrypt。

开发/验证环境：Windows 11、WebView2 Runtime 158+、i5-8250U / 8GB / UHD 620、1920×1080 @125%。

---

## 3. 运行时结构

```text
无边框 tao Window
├─ bar WebView（40px，本地 HTML）
├─ menu WebView（左侧，本地 HTML；56 / 248 两种宽度）
├─ content WebView（站点页面 / 本地首页 / 设置页）
└─ preload WebView（可选，隐藏，预载上次站点）
```

四个 WebView 共享同一个 `WebContext`（同一个 WebView2 profile），因此登录态、缓存和站点设置一致。

### 创建顺序

1. `content`：站点或本地首页；
2. `menu`：先于标题栏创建，保证标题栏叠在菜单上面；
3. `bar`：标题栏；
4. `preload`：仅在“启动到首页 + 开启预载”时创建。

所有 WebView 都用 `build_as_child(&window)` 创建。wry 不会自动调整 child WebView 的尺寸，布局完全由 `App::sync_bounds()` 手动设置。

### 源码模块

| 路径 | 职责 |
|---|---|
| `src/main.rs` | 入口：命令行模式、窗口创建、事件循环 |
| `src/app.rs` | 应用状态机：WebView 生命周期、菜单/全屏/导航/IPC 分发 |
| `src/ui/` | `bar.html`、`menu.html`、`launcher.html`、`settings.html` 与模板渲染 |
| `src/web/` | 注入网页的脚本：`init.js`、`adblock.js`、`preload_mute.js` |
| `src/sites.rs` | 站点单一事实源：URL、域名、名称、颜色、图标地址、菜单/首页 HTML |
| `src/platform.rs` | Windows 平台层：拖动、最大化、单实例、图标、WebView2 钩子 |
| `src/net.rs` | 共用 WinHTTP 客户端：代理、TLS、重定向、大小限制 |
| `src/icons.rs` | 站点图标抓取、格式嗅探、缓存、data URI |
| `src/settings.rs` | `settings.txt` 读写 |
| `src/config.rs` | 本地存储路径 |
| `src/ipc.rs` | 前端命令解析与来源权限 |
| `src/update/` | 自动更新：检查、下载、安装助手、JSON、SHA-256 |
| `src/util.rs` | 宽字符等小工具 |

---

## 4. 布局与窗口状态

### 4.1 布局公式

记窗口逻辑尺寸为 `W × H`，菜单宽度 `mw`（紧凑 56 / 完整 248），`left` 为内容区左侧偏移：

```text
left = mw  当且仅当 菜单为 Docked、可见、且当前不是全屏
left = 0   其他情况

正常模式：
  bar     (0, 0, W, 40)          始终可见
  content (left, 40, W-left, H-40)
  menu    (0, 40, mw, H-40)      菜单状态可见时显示

全屏模式（沉浸全屏或播放器原生全屏）：
  content (0, 0, W, H)
  bar     默认隐藏；鼠标到顶部时 (0, 0, W, 40) 覆盖显示
  menu    隐藏（固定在左侧的状态保留，退出全屏后恢复）
```

全屏时内容区始终从 `(0, 0)` 开始，菜单不占位、不覆盖视频。

### 4.2 状态字段

`App` 中与布局相关的状态：

| 字段 | 含义 |
|---|---|
| `settings.immersive` | 用户选择的沉浸全屏偏好，跨启动保存 |
| `page_fullscreen` | 当前活动内容页是否处于 Fullscreen API 全屏 |
| `bar_shown` | 全屏时标题栏是否临时浮出 |
| `compact` | 菜单是否紧凑（56px） |
| `menu` | 菜单状态机（见下一节） |
| `low_mem` | 窗口最小化时是否已切到低内存模式 |

`App::fullscreen()` 返回：

```rust
settings.immersive || page_fullscreen
```

### 4.3 全屏语义

必须区分两种播放器全屏：

1. **Fullscreen API**（标题栏全屏按钮、播放器“全屏”）
   - WebView2 触发 `ContainsFullScreenElementChanged`；
   - App 记录 `page_fullscreen`，调用 `apply_mode()`；
   - 窗口进入无边框全屏，标题栏和菜单让位。
2. **站点自己的“网页全屏”**（CSS 把播放器铺满 webview）
   - 不触发 Fullscreen API；
   - App **刻意不接管**：只让它填满 content 区域，标题栏和菜单保持原样。

`apply_mode()` 的行为：

- 进入全屏：窗口 `set_fullscreen(Borderless)`；隐藏标题栏；收起 Hover 菜单；`sync_bounds()` 隐藏菜单并让内容铺满。
- 退出全屏：`set_fullscreen(None)` + `set_maximized(true)`；恢复标题栏；`sync_bounds()` 按菜单状态恢复占位。
- 全屏期间忽略菜单的悬停/点击，避免菜单在视频上展开。
- 标题栏在屏幕顶部 2px 内由注入脚本触发 `bar:show`；鼠标离开后 600ms 触发 `bar:hide`。

---

## 5. 菜单状态机

菜单是独立的 WebView，状态由 Rust 维护：

```text
MenuPresent = Hidden | Hover | Docked
```

| 状态 | 行为 |
|---|---|
| `Hidden` | 不可见，不占位 |
| `Hover` | 悬浮展开，不占位；移出热区后自动收起 |
| `Docked` | 固定占位，内容区缩窄；再次点击菜单按钮关闭 |

内部字段：

| 字段 | 作用 |
|---|---|
| `click_mode` | 是否处于点击固定模式；为 true 时悬停不生效 |
| `in_bar` | 鼠标是否在标题栏的菜单热区 |
| `in_menu` | 鼠标是否在菜单面板内 |
| `hide_at` | 延迟收起的时间点 |

### 事件流

- 标题栏菜单按钮 `mouseenter` → `menu:hover` → 只在 `Hidden && !click_mode` 时进入 `Hover`。
- 标题栏菜单按钮 `click` → `menu:click` → 在 `Docked` / `Hidden` 之间切换，并更新 `settings.docked`。
- 标题栏热区 `mousemove`（`clientX < menuWidth`）→ `menu:zone` / `menu:zone-leave`。
- 菜单面板 `mouseenter` / `mouseleave` → `menu:enter` / `menu:leave`。
- 离开热区后延迟 220ms 收起；条件为 `Hover && !click_mode && !in_bar && !in_menu`。
- 延迟收起使用 `ControlFlow::WaitUntil`，不额外创建线程。
- 导航、回首页、打开设置时：Hover 立即收起；Docked 保持不变。
- 进入全屏时：Hover 收起；Docked 只隐藏、不占位，退出全屏后恢复固定状态。

### 布局切换

- 菜单底部按钮发送 `menu:toggle-layout`；
- 切换 `compact`，写入 `settings.compact`，调用 `menu.__vbSetCompact()` 和 `bar.__vbSetMenuWidth()`；
- 立即 `sync_bounds()`，无需重启。

---

## 6. 事件与 IPC

### 6.1 UserEvent

所有跨线程/跨 WebView 的事件都汇入 `app::UserEvent`：

```rust
enum UserEvent {
    Action { source: Source, action: Action },
    Title { source: Source, title: String },
    Fullscreen { source: Source, on: bool },
    UpdateReady(update::CheckResult),
    IconsUpdated(BTreeMap<String, String>),
}
```

`Source` 标识命令来源：

```rust
enum Source { Main, Preload, Menu, Bar }
```

内容页（`Main` / `Preload`）的命令只有在 `source == active` 时才执行。这样：

- 预载页不可见时不会误触发导航或设置；
- 预载页切换为内容页后，`active` 从 `Main` 变为 `Preload`，其 IPC/标题/全屏事件自然生效；
- 旧的 content WebView 被 drop 后，残留事件会被忽略。

### 6.2 命令协议

前端通过 `window.ipc.postMessage("...")` 发送；`ipc::parse(source, msg)` 负责解析并按来源过滤。

**content / preload：**

```text
nav:<url>
home
bar:show
update:check
settings:open
settings:startup:<home|site|video>
settings:preload:<0|1>
settings:adblock:<0|1>
```

**menu：**

```text
nav:<url>
home
settings:open
update:check
menu:enter
menu:leave
menu:toggle-layout
```

**bar：**

```text
win:min
win:close
win:fullscreen
win:maximize
win:drag
menu:hover
menu:click
menu:zone
menu:zone-leave
bar:hide
home
update:check
nav:<url>
```

来源过滤是硬性的：内容页不能发 `win:close`，菜单页不能发 `menu:hover`，标题栏不能发 `settings:open`。

### 6.3 Rust → 前端

通过 `webview.evaluate_script()` 调用页面上的全局函数：

| 函数 | 目标 | 作用 |
|---|---|---|
| `__vbSetIcons(map)` | content | 更新首页卡片图标 |
| `__vbSetMenuIcons(map)` | menu | 更新菜单站点图标 |
| `__vbSetCompact(bool)` | menu | 切换紧凑/完整布局 |
| `__vbSetMenuWidth(px)` | bar | 更新菜单热区宽度 |
| `__vbSetActiveSite(key)` | menu | 高亮当前站点；`"home"` 高亮首页，空串全部取消 |
| `__vbSetTitle(name)` | bar | 更新标题 |
| `__vbSetMaximized(bool)` | bar | 更新最大化/还原图标 |
| `__vbSetFullscreen(bool)` | bar | 更新全屏按钮状态 |
| `__vbSetActive(bool)` | bar | 窗口失焦时变灰 |
| `__vbUpdateDone()` | menu | 停止检查更新的转圈 |

`bar` 页使用 `vbIpc` 包装函数，避免与 wry 注入的只读全局 `window.ipc` 重名。

---

## 7. 预载与页面切换

启动条件：

```text
settings.startup == Home && settings.preload_last
```

满足时：

- 读取 `last-site.txt`，用隐藏的 `preload` WebView 加载站点首页；
- 注入 `init.js` + `preload_mute.js`，不可见时静音媒体；
- 用户点击同一站点首页时，直接把 preload 与 content 交换：
  - 旧 content 隐藏并释放；
  - `active` 改为 `Source::Preload`；
  - 使用缓存的 preload 标题更新标题栏；
  - 不重新发起导航，达到“秒开”。
- 点击其他站点时，释放 preload，正常 `load_url`。

`last-site.txt` 只记录站点根（`scheme://host/`）；`last-url.txt` 记录具体页面，供“打开最后访问的视频页面”使用。

---

## 8. 注入脚本

### 8.1 `init.js`

运行在所有内容页（主框架）文档开始处，负责：

- 隐藏滚动条的 CSS；
- 首页卡片图标兜底与异步更新（`__vbSetIcons`）；
- 鼠标到屏幕顶部时发送 `bar:show`；
- 站点预连接：根据 `sites.rs` 注入的站点表，在鼠标悬停入口时 `preconnect`；
- 键盘快捷键：`Alt+1..5`、`Alt+H`、`Alt+←/→`、`Alt+R`。

`ui::init_script()` 把 `adblock.js` 拼在 `init.js` 之前注入：即使通用脚本在某个站点抛错，也不影响广告清理。

### 8.2 `adblock.js`

默认开启，可在设置里关闭（修改后需重启，因为初始化脚本在启动时构建）。

策略：

1. **首帧前 CSS 预隐藏**：已知广告容器（爱奇艺开屏等）直接 `display:none`；
2. **信息流角标**：文字恰好为“广告”的角标，向上找卡片容器并隐藏；
3. **轮播推广位**：腾讯 `.focus-list__item` 中的推广图、优酷 `.bullet_wrap_*` 槽位，整格移除避免留白；
4. **爱奇艺游戏广告**：链接指向 `ads.game.iqiyi.com` 的顶部轮播/信息流卡片整卡隐藏（标题随投放变化，按域名比按文案稳定）；
5. **暂停广告**：监听内容页 `video` 的 `pause` 事件，6 秒内高频检查站点自己插入的暂停广告层并关闭/隐藏，同时把被缩小的视频恢复原尺寸；
   - 爱奇艺：点站点自己的“关闭广告，放大暂停画面”，并用 `html.vb-pause-ad` 临时覆盖视频层尺寸；
   - 腾讯视频：压掉 `.txp_full_screen_pause-*` 广告层，强制视频容器铺满；
   - 优酷：`.yk-pause-layer` / `#youku-pause-container` 等容器压成 0，并把 video 拉回 100%；
   - 芒果TV：压掉 `.as-pause_creative-wrapper`，恢复 `.as-pause-full_snapshot`；
   - 全程不注入任何遮罩层，暂停后画面就是视频当前帧；
6. **开屏/弹层**：出现“广告倒计时”文字时，向上找广告容器隐藏；
7. **跳过按钮**：匹配“跳过广告 / 关闭广告 / 跳过片头”等文字（含 `::before`）并点击。

运行方式：

- 文档开始时执行一次，并在 `DOMContentLoaded` 再执行；
- 前 20 秒每 500ms 一次，之后每 3 秒兜底；
- `MutationObserver` 监听 DOM 变化，300ms 防抖；忽略播放器/弹幕区域的高频变化；
- 页面不可见时跳过扫描，避免后台预载页白耗 CPU；切回前台立即补扫。

已知边界：

- 服务端拼进视频流的贴片广告无法拦截；
- 站点改版可能让容器选择器失效，需要按新 DOM 调整；
- 关闭开关只影响 DOM 清理，网络层追踪域名拦截始终开启。

### 8.3 `preload_mute.js`

仅注入预载页：

- 页面不可见时，把所有 `video/audio` 静音；
- 监听 `play` 和 `visibilitychange`，防止后台自动播放出声；
- 定时兜底，处理站点稍后取消静音的情况。

---

## 9. 网络层

`src/net.rs` 是更新和图标抓取共用的极简 WinHTTP 客户端。

- 只支持 GET；
- 默认要求 HTTPS，本机回环地址例外；
- 可选使用系统代理：
  - 更新使用 `ProxyMode::System`：读取 `HTTPS_PROXY` 等环境变量，或注册表 `Internet Settings` 中的 WinINET 代理（Clash 等通常写在这里）；
  - 图标使用 `ProxyMode::Default`，只认 `netsh winhttp` 的机器级代理；
- 支持重定向策略：跟随，或禁止 HTTPS→HTTP 降级；
- 支持最终主机校验（更新只允许 GitHub 域名）；
- 响应体流式交给调用方，并强制大小上限；
- TLS 1.2 / 1.3；
- 统一错误信息。

更新和图标各自只保留业务策略（URL 白名单、缓存格式、SHA-256），不再重复 WinHTTP 细节。

---

## 10. 自动更新

启动约 3 秒后后台检查；网络失败静默忽略。

流程：

1. `GET https://api.github.com/repos/xienanbo/videobox/releases/latest`；
2. 读取 `tag_name`，找到资产 `VideoBox-Setup.exe`；
3. 读取 `size` 和 GitHub 提供的 `digest`（`sha256:...`）；
4. 版本比较：只有更高版本才提示；
5. 用户确认后下载到 `%TEMP%\VideoBox\update`，边下边算 SHA-256；
6. 大小、哈希校验通过后，复制当前 exe 为临时“更新助手”；
7. 主程序退出；助手等待主进程退出，提权运行安装器：

   ```text
   /SILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS
   ```

8. 安装完成后由助手以普通权限重新启动新版（Inno 从提权进程拿不到原始用户令牌，不能自己重启）。

其他行为：

- 跳过的版本写入 `update-skip.txt`；手动检查仍可升级；
- 启动检查失败静默，手动检查失败弹窗；
- 安装包资产固定命名为 `VideoBox-Setup.exe`，自动更新依赖：

  ```text
  /releases/latest/download/VideoBox-Setup.exe
  ```

诊断命令：

```text
videobox.exe --check-update     退出码 0=最新 3=有更新 4=失败
videobox.exe --download-update  退出码 0=成功 5=失败
```

结果写入 `%TEMP%\VideoBox\update\update.log`。测试可用 `VIDEOBOX_UPDATE_API` 覆盖检查地址（HTTP 只允许回环地址）。

---

## 11. 图标

`src/icons.rs`：

- 站点图标地址来自 `sites::SITES`；
- 启动时读取 `%LOCALAPPDATA%\VideoBox\icons\<key>.bin`；
- 后台线程按优先级抓取 favicon / touch icon；
- 嗅探 PNG / ICO / JPEG / GIF / WebP / SVG；
- 转成 data URI 注入首页和菜单；
- 内容变化时才回推 `IconsUpdated`，由 App 调用 `__vbSetIcons` / `__vbSetMenuIcons`。

取不到时前端继续使用文字色块兜底，不影响使用。

---

## 12. Windows 平台层

`src/platform.rs` 集中所有 Win32 细节：

| 能力 | 实现 |
|---|---|
| 最大化/还原 | `SetWindowPlacement`；保留 `rcNormalPosition`，副屏最大化不跳主屏 |
| 最小化 | `CloseWindow(hwnd)` |
| 拖动窗口 | 工作线程轮询 `GetCursorPos` + `GetAsyncKeyState` + `SetWindowPos` |
| 最大化拖动还原 | 先等位移超过系统拖动阈值，再按抓取点比例还原并继续跟随 |
| 窗口图标 | 加载 exe 内嵌图标并 `WM_SETICON` |
| 深色窗口背景 | 设置窗口类背景刷，避免首帧白底 |
| 单实例 | 命名 mutex；生产实例名为 `VideoBox_SingleInstance`；带 `VIDEOBOX_CDP_PORT` 时用独立名字，方便开发版和安装版并存 |
| 广告拦截 | `AddWebResourceRequestedFilter("*")` + `WebResourceRequested` 返回 403 |
| 全屏事件 | `ContainsFullScreenElementChanged`，携带来源 `Source` 回传 |

### 已知坑

- 无边框窗口 + WebView2 IPC 回调里，`set_maximized` / `set_minimized` 常常被吞，必须走 Win32。
- 系统 MoveLoop 起不来，拖动只能轮询鼠标状态。
- wry 注入的 `window.ipc` 是只读全局对象，页面脚本不能声明同名变量。
- child WebView 不会自动跟随窗口尺寸，必须在 `Resized` 中手动 `set_bounds`。
- 菜单 WebView 在隐藏状态下 `set_bounds` 可能延迟生效，重新显示时会按最新 bounds 更新。

---

## 13. 数据与设置

### 设置键

`%LOCALAPPDATA%\VideoBox\settings.txt`：

```text
immersive=0|1          沉浸全屏偏好
startup=home|site|video 启动行为
preload_last=0|1       首页模式是否预载上次站点
compact=0|1            菜单紧凑布局
docked=0|1             菜单是否点击固定
adblock=0|1            是否尝试关闭页面广告
```

- 设置页只暴露 `startup`、`preload_last`、`adblock`；
- `compact` / `docked` 由菜单交互直接写入并立即生效；
- `adblock` 修改后下次启动生效；
- 兼容旧格式：文件只有一行 `0` / `1` 时视为 `immersive`。

### 其他状态

| 文件 | 内容 |
|---|---|
| `last-site.txt` | 上次站点根 |
| `last-url.txt` | 上次具体页面 |
| `update-skip.txt` | 跳过的版本 |
| `icons/<key>.bin` | 图标缓存 |
| `%TEMP%\VideoBox\update` | 更新临时文件 |

设置读写集中在 `settings.rs`，路径集中在 `config.rs`。

---

## 14. 构建、打包与发布

### 前置

- Windows 10/11
- WebView2 Runtime
- Rust stable
- Visual Studio Build Tools 2022（C++ 工作负载 + Windows SDK）

项目固定使用 MSVC 工具链，不依赖全局默认：

```powershell
.\tools\build.ps1
# 或
cargo +stable-x86_64-pc-windows-msvc build --release
```

产物：`target\release\videobox.exe`（strip 后约 1.2MB）。

### 图标

`assets/VideoBox.ico` 由 `make-icon.ps1` 生成，`build.rs` 通过 `videobox.rc` 嵌入 exe。

### 安装包

需要 Inno Setup 6：

```powershell
ISCC.exe installer\videobox.iss
```

输出 `dist\VideoBox-Setup-<version>.exe`。安装到 `C:\Program Files\VideoBox`，需要管理员权限。

开发时也可以直接用脚本安装（不生成安装包）：

```powershell
powershell -ExecutionPolicy Bypass -File install.ps1
```

### 发版

```powershell
# 只编译 + 打包，不上传
.\tools\release.ps1 -Version 1.2.0

# 提交、推送、创建 Release 并上传（需 gh auth login）
.\tools\release.ps1 -Version 1.2.0 -Publish
```

上传资产使用固定名 `VideoBox-Setup.exe`，与自动更新地址保持一致。

---

## 15. 调试

### CDP

```powershell
# 方式一：启动参数（推荐，快捷方式也能直接带）
.\target\debug\videobox.exe --cdp 9333

# 方式二：环境变量
$env:VIDEOBOX_CDP_PORT = "9333"
.\target\debug\videobox.exe
```

- `--cdp <port>` / `--cdp=<port>` 等价于 `VIDEOBOX_CDP_PORT`，命令行优先；
- `http://127.0.0.1:9333/json/list` 可看到页面目标（标题栏、菜单、内容，可能还有预载页）；
- 带 CDP 端口的实例使用独立单实例 mutex；使用**独立 `LOCALAPPDATA`** 时可以和已安装版同时运行；
- 但 WebView2 的 user data 目录同一时间只能被一个进程使用，而默认 profile 路径固定为 `%LOCALAPPDATA%\VideoBox\profile`。因此：
  - **需要登录态/缓存调试时**：先退出已安装的 VideoBox，再用上面的命令启动开发版（不修改 `LOCALAPPDATA`），开发版会直接复用你桌面版的登录状态；如果没退出，`--cdp` 会弹窗提示先关闭正式实例；
  - **需要和已安装版同时运行**：才使用独立的 `LOCALAPPDATA`（例如 `$env:LOCALAPPDATA = 'D:\vb-dev-profile'`），代价是独立 profile、没有登录态；
  - 不要为了“避免影响”而默认改 `LOCALAPPDATA`，否则调试页面永远是新 profile，登录态和线上问题都复现不出来。

### 更新诊断

```text
videobox.exe --check-update
videobox.exe --download-update
```

### 常见调试点

- 布局不对：先看 `App::sync_bounds()` 的 `left`、`top` 和全屏分支；
- 菜单不收起：检查 `in_bar` / `in_menu` / `click_mode` 和 `hide_at`；
- 全屏异常：确认是 Fullscreen API 还是站点“网页全屏”；后者按设计不接管窗口；
- 命令无效：检查 `ipc::parse` 的来源白名单和 `active` 是否匹配；
- 更新失败：看 `%TEMP%\VideoBox\update\update.log` 和代理配置。

---

## 16. 测试与约定

### 检查命令

```powershell
cargo fmt --check
cargo clippy --all-targets
cargo test
cargo build --release
```

单元测试覆盖：

- 站点域名匹配、站点根、站点首页判断；
- 设置文件解析与兼容旧格式；
- IPC 来源权限；
- UI 模板占位替换；
- 更新版本比较、URL 策略、GitHub 重定向主机；
- JSON 解析、图标格式嗅探、Base64、URL/代理解析。

GUI 行为依赖 CDP 冒烟测试，没有自动化 UI 测试。

### 扩展方式

**新增站点**

1. 在 `src/sites.rs` 的 `SITES` 增加一条记录（key、name、home、hosts、颜色、图标地址）；
2. 菜单、首页卡片、快捷键、预连接、站点识别、图标抓取会自动生效；
3. 如有站点特定的广告规则，在 `src/web/adblock.js` 按 hostname 增加；
4. 补一个域名匹配测试。

**新增设置项**

1. `settings.rs` 增加字段、解析、保存；
2. `ui/settings.html` 增加控件和 IPC 消息；
3. `ipc.rs` 增加 `Action` 和来源权限；
4. `app.rs` 处理并保存；
5. 如果影响注入脚本，`ui::init_script` 增加占位替换；
6. 更新 README 和本文件的设置表。

**新增 IPC 命令**

1. 在 `ipc.rs` 定义 `Action` 并加入 `parse` 和 `accepted`；
2. 确认只对允许的 `Source` 生效；
3. 在 `app.rs` 处理；
4. 补 IPC 权限测试。

**修改 UI**

- 修改 `src/ui/*.html` 或 `src/web/*.js`；
- 新增占位符时同步 `src/ui/mod.rs` 的 `fill` 参数；
- 保持模板无残留占位符（已有测试检查）。

---

## 17. 技术限制

- 仅支持 Windows；
- 没有窗口边缘拖拽缩放；
- 站点页面由 WebView2 渲染，DRM/编解码能力取决于系统 WebView2；
- 服务端拼接的贴片广告无法拦截；
- 站点 DOM 改版可能影响广告清理；
- 更新依赖 GitHub 可达性和资产 `digest` 字段；
- 单实例 mutex 是会话级的。

---

## 18. 贡献流程

1. Fork / 拉分支；
2. 保持模块边界：站点数据进 `sites.rs`，平台细节进 `platform.rs`，网络细节进 `net.rs`，UI 资源进 `ui/`、`web/`；
3. 不把业务逻辑塞回 `main.rs`；
4. 不引入不必要的依赖；
5. 提交前运行格式化、Clippy 和测试；
6. PR 描述里说明改动范围、验证方式和是否影响站点兼容性。

### 多机协作

- 远程仓库：`git@github.com:xienanbo/videobox.git`
- 每台机器生成自己的 SSH key：

  ```text
  ssh-keygen -t ed25519 -C "videobox@<machine>"
  ```

  把 `.pub` 内容加到 GitHub → Settings → SSH and GPG keys。
- 构建统一走 `.\tools\build.ps1`（脚本内固定 MSVC 工具链）。
- 发版统一走 `.\tools\release.ps1 -Version x.y.z [-Publish]`。
- 提交前确认 `target/`、调试截图和日志没有进入暂存区（`.gitignore` 已排除）。

更多文档分工见 [文档导览](DOCS.md)。
