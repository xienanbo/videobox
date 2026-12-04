# VideoBox

<p align="center"><img src="assets/preview-256.png" width="96" alt="VideoBox icon"></p>

一个只为看视频而生的极简 Windows 视频壳。固定五个站点——**腾讯视频 / 爱奇艺 / 优酷 / 哔哩哔哩 / 芒果TV**，专用 profile 保持登录，单窗口、无地址栏、无扩展和多余功能，尽量压低内存和 CPU。

技术栈是 **Rust + wry / WebView2**（Edge Chromium 内核），不是从零实现的浏览器引擎。程序本身约 1.1MB（含自动更新模块），复用系统自带的 WebView2 运行时。

- 开发/验证环境：Windows 11、WebView2 Runtime 158+、i5-8250U / 8GB / UHD 620、1920×1080 @125%
- 当前状态：个人自用版本，已安装到本机并验证四站登录态、1080P 播放、全屏/最大化/拖拽

---

## 功能

### 站点与首页
- 本地启动页：腾讯视频、爱奇艺、优酷、哔哩哔哩、芒果TV 五个大卡片
- 入口图标直接抓取各站点自己的 favicon / touch icon，缓存到本地，启动时后台异步刷新；取不到时回退为文字色块
- 专用持久 profile，扫码登录一次后长期保持（cookie/localStorage 都在本地 profile）
- Alt+1..5 直接切站，Alt+H 回首页
- 默认启动方式：先显示本地启动页，并后台静默预载上次访问的站点（只记站点首页），再次点该站点时直接切换过去，几乎秒开；可在设置页切换启动方式

### 自绘标题栏（40px）
- 左侧：**菜单按钮 → 渐变播放 logo → 当前站点短名**
- 右侧：**全屏（自绘）→ 最小化 → 最大化/还原 → 关闭**
- 最小化/最大化/关闭贴近系统原生：46px 宽、直角贴边、Segoe Fluent Icons 图标（Win10 回退 Segoe MDL2 Assets），
  悬停/按下高亮、关闭按钮悬停变红、窗口失焦时图标变灰
- 最大化会保留当前屏幕和还原矩形，副屏上最大化不会跳回主屏
- 窗口和任务栏图标与桌面快捷方式同款（exe 内嵌图标 + `WM_SETICON`）
- 标题栏空白处/logo/站点名可拖动窗口；双击空白处切换最大化/还原
- 最大化状态下拖动标题栏会先还原再继续跟随鼠标

### 左侧站点抽屉
- 鼠标悬停或点击左上角菜单，左侧浮出 248px 深的抽屉，列出五个站点 + 首页，当前站点高亮
- 抽屉底部有「检查更新」和当前版本号；「检查更新」会立刻请求 GitHub Releases
- 抽屉是 `position: fixed` 覆盖层，**不改变站点页面尺寸**，也不影响视频播放布局
- 点空白处、× 或 Esc 关闭

### 全屏与最大化分离
- **全屏按钮**：隐藏标题栏和任务栏，内容铺满整个屏幕；鼠标移到屏幕顶部（≤2px）标题栏浮出覆盖，移开后自动隐藏
- **最大化/还原按钮**：保留任务栏，还原时窗口变为显示器 80% 大小并居中
- 全屏偏好写入 `%LOCALAPPDATA%\VideoBox\settings.txt`（`immersive=1/0`），下次启动生效
- 站点播放器自己的 HTML 全屏也会被接管，退出后按当前偏好恢复

### 资源优化
- 广告/追踪域名拦截：WebView2 `WebResourceRequested` 返回 403，名单保守，只拦常见广告/统计域
- 弹幕开关完全交给站点自己记忆：开/关状态由站点写入自己的 `localStorage` / 账号设置，
  本应用不自动点击、不改写站点存储，因此和浏览器里一样「上次开就开，上次关就关」
- 站点入口预连接：启动页静态 `preconnect` + 鼠标悬停时按站点动态预连接，提前完成 TCP/TLS
- 后台预载页不可见时自动静音媒体，避免在后台出声
- WebView2 磁盘缓存上限调到 512MB（`--disk-cache-size=536870912`），减少热点资源被淘汰
- 全局隐藏原生滚动条（`::-webkit-scrollbar` 宽高 0 + `scrollbar-width: none`），滚轮/键盘滚动照常
- 最小化时切到 WebView2 `MemoryUsageLevel::Low`
- 开启 `--autoplay-policy=no-user-gesture-required`，播放器自动续播

### 设置页
- 抽屉里的「设置」，或启动页右下角的「设置」进入
- 启动行为三选一（默认「展示首页」）：
  - **展示首页**：停留在本地启动页；可勾选「预载最后访问的网站」（默认开启），再次点同一站点直接切换，几乎秒开
  - **打开最后访问的网站**：启动直达上次站点的首页
  - **打开最后访问的视频页面**：启动直达上次的具体页面（登录状态和播放进度由站点恢复）
- 设置修改后下次启动生效

### 其他
- 单实例：重复点快捷方式只聚焦已有窗口，不会因 profile 冲突报错退出
- 新窗口请求（`window.open`）改为当前窗口打开
- Alt+←/→ 前进后退，Alt+R 刷新

---

## 键盘快捷键

| 快捷键 | 作用 |
|---|---|
| `Alt+1` / `2` / `3` / `4` / `5` | 腾讯 / 爱奇艺 / 优酷 / B 站 / 芒果TV |
| `Alt+H` | 回首页 |
| `Alt+←` / `Alt+→` | 后退 / 前进 |
| `Alt+R` | 刷新当前页 |
| `Esc` | 关闭左侧抽屉（抽屉打开时） |
| 双击标题栏空白处 | 最大化 / 还原 |

---

## 实测数据

测试条件：腾讯视频 1080P、弹幕关闭、广告拦截开启、release 构建，测量私有内存与 8 逻辑核心的 CPU 占用。

| 场景 | 总私有内存 | CPU |
|---|---:|---:|
| 原 Edge 会话（1080P，28 个扩展，约 45 分钟） | 2.76 GB | ~1.9% |
| VideoBox（单 WebView 版本，1080P） | **0.82 GB** | **~1.6%** |

> 当前版本增加了 40px 标题栏的第二个 WebView，未重新测整机总量，预计比 0.82GB 高约 50–100MB。浏览器内核的页面 renderer 本身仍是大头（约 0.4–0.8GB），壳和 UI 只占很小一部分。

---

## 技术架构

```text
┌─────────────────────────────────────────────────────────┐
│ 无边框 tao Window（最大化 / 全屏由 Win32 控制）          │
│ ┌─────────────────────────────────────────────────────┐ │
│ │ bar WebView（本地 HTML，40px 高）                   │ │
│ │ ☰  logo  站点名            [全屏][最小化][最大化][×]│ │
│ └─────────────────────────────────────────────────────┘ │
│ ┌─────────────────────────────────────────────────────┐ │
│ │ content WebView（站点 / 本地首页）                  │ │
│ │  - 注入脚本：抽屉、滚动条、快捷键、顶部悬停         │ │
│ │  - Rust 侧：广告拦截、全屏事件、标题同步             │ │
│ └─────────────────────────────────────────────────────┘ │
└─────────────────────────────────────────────────────────┘
```

### 两个子 WebView

wry 的窗口只自动调整"非 child" WebView 的尺寸；这里两个 WebView 都用 `build_as_child` 创建，由 Rust 在 `WindowEvent::Resized` 里手动 `set_bounds`：

- 正常模式：bar `(0, 0, W, 40)`，content `(0, 40, W, H-40)`
- 全屏模式：content `(0, 0, W, H)`，bar 默认隐藏；鼠标到顶部时显示 bar 覆盖层，content 尺寸不变

### IPC 协议

bar → Rust：

```text
win:min / win:close / win:fullscreen / win:maximize / win:drag
drawer:show / drawer:toggle / bar:hide
nav:<url> / home
```

content → Rust：

```text
nav:<url> / home / bar:show / update:check
```

Rust → WebView（`evaluate_script`）：

```text
__vbSetTitle(name) / __vbSetMaximized(bool) / __vbSetFullscreen(bool)
__vbDrawerShow(bool) / __vbDrawerToggle() / __vbSetBarOverlay(px)
```

### Windows 平台的几个坑

无边框窗口 + WebView2 IPC 回调里，很多常规调用会被忽略，实际采用的是：

- **最大化/还原**：`SetWindowPlacement`（`set_maximized` 在回调里不生效）
- **最小化**：`CloseWindow(hwnd)`（`ShowWindow` / `set_minimized` 被吞）
- **拖动窗口**：工作线程轮询 `GetCursorPos` + `GetAsyncKeyState(VK_LBUTTON)` + `SetWindowPos`（系统 MoveLoop 起不来）
- **窗口图标**：`WM_SETICON`，图标来自 exe 内嵌资源（`build.rs` + `videobox.rc`）
- **单实例**：命名 mutex + `FindWindowW("VideoBox")` 聚焦已有窗口

另外，wry 注入的 `window.ipc` 是只读全局对象，页面脚本里不能声明同名 `var ipc`，否则监听器会在调用处静默抛错（本项目 bar 页使用 `vbIpc`）。

---

## 构建

### 前置

- Windows 10/11
- WebView2 Runtime（Win11 自带；Win10 可安装 Evergreen Runtime）
- Rust stable
- **Visual Studio Build Tools 2022**：C++ 工作负载 + Windows SDK（wry/webview2-com 在 Windows 上按 MSVC 构建）

本项目固定用 MSVC 工具链（脚本里显式 `+stable-x86_64-pc-windows-msvc`，不依赖全局默认）：

```powershell
.\tools\build.ps1
# 或
cargo +stable-x86_64-pc-windows-msvc build --release
```

产物：`target\release\videobox.exe`（strip 后约 1.1MB）。

### 依赖

| crate | 版本 | 用途 |
|---|---|---|
| wry | 0.58 | WebView2 封装 |
| tao | 0.38 | 窗口/事件循环 |
| webview2-com | 0.39 | 广告拦截、全屏事件 |
| windows | 0.62 | Win32 API（窗口/图标/拖拽） |
| windows-sys | 0.59 | 自动更新用 WinHTTP / BCrypt / ShellExecute 等 |
| anyhow | 1 | 错误处理 |
| embed-resource | 3 | 构建期嵌入图标资源 |

### 图标

`assets/VideoBox.ico` 是由 `make-icon.ps1` 生成的多尺寸 ICO（16–256，PNG 压缩），`build.rs` 通过 `videobox.rc` 把它嵌入 exe。重新生成：

```powershell
powershell -ExecutionPolicy Bypass -File make-icon.ps1
```

输出：`assets/VideoBox.ico`、`assets/preview-256.png`。

---

## 安装 / 卸载

### 安装包（推荐）

从 [GitHub Releases](https://github.com/xienanbo/videobox/releases) 下载最新的 `VideoBox-Setup.exe`（或运行 `dist\VideoBox-Setup-<版本>.exe`）：

- 安装到 `C:\Program Files\VideoBox`
- 创建开始菜单快捷方式，可选桌面快捷方式
- 自带卸载程序（设置 → 应用 → VideoBox）
- 需要 WebView2 Runtime（Windows 11 自带；缺失时安装器会提示）
- 未签名，SmartScreen 提示时选择“更多信息 → 仍要运行”

每个 Release 资产都带 GitHub 提供的 SHA-256 digest；安装包在下载升级时也会被客户端自行校验。

### 脚本安装（开发用）

安装脚本需要管理员权限（写入 Program Files）：

```powershell
powershell -ExecutionPolicy Bypass -File install.ps1
```

它会把 `videobox.exe` 和 `VideoBox.ico` 复制到 `C:\Program Files\VideoBox`。

桌面快捷方式（安装脚本不自动创建，可手动或用下面的 PowerShell）：

```powershell
$desktop = [Environment]::GetFolderPath('Desktop')
$ws = New-Object -ComObject WScript.Shell
$sc = $ws.CreateShortcut((Join-Path $desktop 'VideoBox.lnk'))
$sc.TargetPath = 'C:\Program Files\VideoBox\videobox.exe'
$sc.WorkingDirectory = 'C:\Program Files\VideoBox'
$sc.IconLocation = 'C:\Program Files\VideoBox\VideoBox.ico,0'
$sc.Save()
```

卸载：优先用安装包自带卸载程序；脚本安装可删除 `C:\Program Files\VideoBox` 和快捷方式；彻底清除登录数据再删除 `%LOCALAPPDATA%\VideoBox`。

### 重新生成安装包

需要 Inno Setup 6：

```powershell
ISCC.exe installer\videobox.iss
```

输出 `dist\VideoBox-Setup-<version>.exe`。

### 发版

```powershell
# 只编译 + 打包，不上传
.\tools\release.ps1 -Version 1.2.0

# 提交工作区、推送、创建 tag、上传 GitHub Release（需先 gh auth login）
.\tools\release.ps1 -Version 1.2.0 -Publish
```

脚本会把安装包以固定资产名 `VideoBox-Setup.exe` 上传，自动更新依赖这个固定名和
`/releases/latest/download/VideoBox-Setup.exe` 永久地址。

---

## 自动更新

- 每次启动约 3 秒后，后台请求 `https://api.github.com/repos/xienanbo/videobox/releases/latest`，
  从 `tag_name` 取版本，从资产 `VideoBox-Setup.exe` 的 `digest` 取 SHA-256；网络失败静默忽略。
- 发现新版本时提示「立即升级 / 稍后提醒」；选择稍后再问「是否跳过这个版本」。
  跳过的版本记在 `%LOCALAPPDATA%\VideoBox\update-skip.txt`，抽屉里的「检查更新」仍可手动升级。
- 升级流程：下载安装包到 `%TEMP%\VideoBox\update` → 校验大小和 SHA-256 → 复制自身为临时助手 →
  主程序退出 → 助手提权运行 Inno 安装包（Program Files 需要过一次 UAC）→ 安装完成后以
  **普通权限**重启（Inno 从提权进程启动时拿不到原始用户令牌，所以重启由助手负责）。
- 安装器静默参数：`/SILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS`。
- 诊断命令（无界面，结果写 `%TEMP%\VideoBox\update\update.log`）：
  - `videobox.exe --check-update`：退出码 0=最新 / 3=有更新 / 4=失败
  - `videobox.exe --download-update`：退出码 0=成功 / 5=失败
- 测试用环境变量 `VIDEOBOX_UPDATE_API` 可覆盖检查地址（http 只允许 127.0.0.1 / localhost）。

---

## 多机协作

- 远程仓库：`git@github.com:xienanbo/videobox.git`
- 克隆：`git clone git@github.com:xienanbo/videobox.git`
- 每台机器生成自己的 SSH key：`ssh-keygen -t ed25519 -C "videobox@<machine>"`，把 `.pub` 内容加到 GitHub → Settings → SSH and GPG keys
- 构建用 `.\tools\build.ps1`（脚本内已固定 MSVC 工具链）
- 发版用 `.\tools\release.ps1 -Version x.y.z [-Publish]`
- 提交前确认 `target/`、截图和日志没有进入暂存区（`.gitignore` 已排除）

## 数据与配置

| 路径 | 内容 |
|---|---|
| `%LOCALAPPDATA%\VideoBox\profile` | WebView2 用户数据：登录 cookie、localStorage、缓存 |
| `%LOCALAPPDATA%\VideoBox\settings.txt` | `immersive` 全屏偏好、`startup` 启动方式（home/site/video）、`preload_last` 是否预载 |
| `%LOCALAPPDATA%\VideoBox\last-site.txt` | 上次访问的站点首页（后台预载 / 直达站点用） |
| `%LOCALAPPDATA%\VideoBox\last-url.txt` | 上次访问的具体页面（启动直达视频页用） |
| `%LOCALAPPDATA%\VideoBox\update-skip.txt` | 用户选择跳过的版本号 |
| `%LOCALAPPDATA%\VideoBox\icons` | 五个站点的入口图标缓存（`<key>.bin`） |
| `%TEMP%\VideoBox\update` | 下载的安装包、更新助手副本和 `update.log` |

- **备份登录**：关闭程序后复制整个 `profile` 目录即可（cookie 用 Windows DPAPI 加密，只在本机/本用户可解密）
- **清除登录**：关闭程序后删除 `profile`
- **调试**：设置环境变量 `VIDEOBOX_CDP_PORT=9333` 后启动，可在 `http://127.0.0.1:9333/json` 看到两个页面目标（标题栏 + 内容）。不要用不同参数再启动第二个实例，WebView2 会拒绝共享同一 profile

---

## 目录结构

```text
videobox/
├─ src/main.rs        # 窗口、两个 WebView、注入脚本、Win32
├─ src/icons.rs       # 站点图标抓取与缓存（WinHTTP + 本地缓存 + data URI）
├─ src/update.rs      # 自动更新（GitHub Releases + WinHTTP + SHA-256）
├─ assets/
│  ├─ VideoBox.ico    # 多尺寸图标（构建时嵌入 exe）
│  └─ preview-256.png # README/预览用
├─ build.rs           # 构建期嵌入图标资源
├─ videobox.rc        # 图标资源定义
├─ make-icon.ps1      # 生成图标
├─ install.ps1        # 管理员安装到 Program Files
├─ tools/
│  ├─ build.ps1       # 一键编译
│  └─ release.ps1     # 发版：改版本号 → 编译 → 打包 → 上传 GitHub Release
├─ installer/
│  └─ videobox.iss    # Inno Setup 安装脚本
├─ dist/
│  └─ VideoBox-Setup-<版本>.exe
├─ probe-play.ps1     # 开发用：播放时内存/CPU 采样
├─ Cargo.toml
└─ README.md
```

> 目录里的 `shot*.png`、`launch-err.log`、`stderr.log`、`bar-page.png` 是本地调试产物，不属于项目源码。

---

## 已知限制

- **没有窗口边缘拖拽缩放**：目前只能拖动标题栏移动窗口；最大化/还原和全屏可用
- 正常模式启动时默认最大化，还原尺寸固定为显示器的 80%（不记忆上次窗口大小/位置）
- 站点改版可能让抽屉注入点失效，需要按新 DOM 调整
- 贴片广告多数是服务端拼进视频流的，浏览器层拦不掉；本项目只拦页面广告/追踪请求
- WebView2 的 DRM/Widevine 兼容性只验证了免费 1080P；会员 4K/DRM 片源未系统测试
- 无代码签名；首次运行可能触发 SmartScreen 提示
- 自动更新依赖 GitHub Releases 和资产 `digest` 字段；离线或访问受限时静默跳过
- 仅支持 Windows；单实例 mutex 是会话级（同一用户会话内）

---

## 故障排查

| 现象 | 排查 |
|---|---|
| 启动后立刻退出 | 检查 WebView2 Runtime；是否已有实例以不同 `VIDEOBOX_CDP_PORT` 参数占用了 profile；看 `stderr.log`/事件查看器 |
| 登录态丢失 | `%LOCALAPPDATA%\VideoBox\profile` 是否被清理/移动；cookie 是否过期 |
| 弹幕状态没记住 | 应用不干预弹幕，状态由站点自己的 localStorage / 账号设置决定；可在浏览器里对比同一账号 |
| 无法切换站点 | 菜单/抽屉依赖注入脚本；站点 CSP 或 DOM 大改时需调整 |
| 重复启动无反应 | 设计如此：会聚焦已有窗口；若窗口被最小化会先还原 |

---

## 隐私说明

- VideoBox 本身不收集、不上传任何数据；广告拦截名单在本地匹配
- 站点自身的 cookie、请求和统计行为与在普通浏览器中一致
- 登录凭据保存在本机 `%LOCALAPPDATA%\VideoBox\profile`，请注意该目录的访问权限

---

## 许可

[MIT License](LICENSE)。

分发/商用前请自行确认 WebView2、编解码专利和站点条款。
