#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    window::{Fullscreen, Window, WindowBuilder},
};
use wry::{
    dpi::{LogicalPosition, LogicalSize},
    MemoryUsageLevel, NewWindowResponse, Rect, WebContext, WebView, WebViewBuilder,
    WebViewBuilderExtWindows, WebViewExtWindows,
};

#[cfg(windows)]
use tao::platform::windows::WindowExtWindows;

mod icons;
mod update;

const BAR_HEIGHT: f64 = 40.0;

// 两个 WebView：启动页（主）与后台预载的上次站点
const WEBVIEW_MAIN: u8 = 0;
const WEBVIEW_PRELOAD: u8 = 1;
static PRELOAD_TITLE: Mutex<String> = Mutex::new(String::new());

// 预载页在不可见时静音并暂停音频，避免后台出声
const PRELOAD_MUTE_JS: &str = r##"(function () {
  if (window.top !== window) return;
  function muteAll() {
    if (document.visibilityState !== 'hidden') return;
    try {
      var els = document.querySelectorAll('video,audio');
      for (var i = 0; i < els.length; i++) { if (!els[i].muted) els[i].muted = true; }
    } catch (e) {}
  }
  document.addEventListener('play', function (e) {
    if (document.visibilityState === 'hidden' && e.target && e.target.muted === false) {
      try { e.target.muted = true; } catch (err) {}
    }
  }, true);
  document.addEventListener('visibilitychange', muteAll);
  setInterval(muteAll, 800);
})();"##;

enum UserEvent {
    Navigate(String),
    Home,
    Fullscreen(bool),
    BarMinimize,
    BarClose,
    ToggleImmersive,
    DrawerShow,
    DrawerToggle,
    BarShow,
    BarHide,
    Title(String),
    ToggleMaximize,
    DragWindow,
    CheckUpdate,
    UpdateReady(update::CheckResult),
    IconsUpdated(BTreeMap<String, String>),
    OpenSettings,
    SetStartup(String),
    SetPreload(bool),
}

fn profile_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("VideoBox").join("profile")
}

fn settings_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("VideoBox").join("settings.txt")
}

fn last_site_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("VideoBox").join("last-site.txt")
}

fn last_url_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("VideoBox").join("last-url.txt")
}

const SITE_HOSTS: [&str; 5] = [
    "v.qq.com",
    "iqiyi.com",
    "youku.com",
    "bilibili.com",
    "mgtv.com",
];

fn url_host(url: &str) -> String {
    url.split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or("")
        .split('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn is_known_site(url: &str) -> bool {
    let host = url_host(url);
    SITE_HOSTS
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

/// 只记站点本身（scheme + host + /），不记具体视频页
fn site_origin(url: &str) -> Option<String> {
    if url.len() > 2048 {
        return None;
    }
    let (scheme, _) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return None;
    }
    if !is_known_site(url) {
        return None;
    }
    Some(format!("{scheme}://{}/", url_host(url)))
}

fn load_last_site() -> Option<String> {
    let s = fs::read_to_string(last_site_path()).ok()?;
    let s = s.trim();
    // 兼容旧格式：如果是具体页面，取站点根
    site_origin(s)
}

fn save_last_site(url: &str) {
    let Some(origin) = site_origin(url) else { return };
    let path = last_site_path();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(path, origin);
}

fn load_last_url() -> Option<String> {
    let s = fs::read_to_string(last_url_path()).ok()?;
    let s = s.trim();
    if s.len() > 2048 || !(s.starts_with("https://") || s.starts_with("http://")) {
        return None;
    }
    if is_known_site(s) {
        Some(s.to_string())
    } else {
        None
    }
}

fn save_last_url(url: &str) {
    if url.len() > 2048 || !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    if !is_known_site(url) {
        return;
    }
    let path = last_url_path();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(path, url);
}

/// 只有当导航目标是站点首页（scheme://host/）时才复用预载页，
/// 深层页面（视频/列表）必须正常加载，不能被替换成首页。
fn is_site_home(url: &str, site: &str) -> bool {
    let ha = url_host(url);
    if ha.is_empty() || ha != url_host(site) {
        return false;
    }
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or("");
    let path = match rest.find('/') {
        Some(i) => &rest[i..],
        None => "",
    };
    let path = path.split(['?', '#']).next().unwrap_or(path);
    path.is_empty() || path == "/"
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StartupMode {
    Home,
    LastSite,
    LastVideo,
}

impl StartupMode {
    fn as_key(self) -> &'static str {
        match self {
            StartupMode::Home => "home",
            StartupMode::LastSite => "site",
            StartupMode::LastVideo => "video",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "home" => Some(StartupMode::Home),
            "site" => Some(StartupMode::LastSite),
            "video" => Some(StartupMode::LastVideo),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct Settings {
    immersive: bool,
    startup: StartupMode,
    preload_last: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            immersive: false,
            startup: StartupMode::Home,
            preload_last: true,
        }
    }
}

fn load_settings() -> Settings {
    let mut s = Settings::default();
    let Ok(text) = fs::read_to_string(settings_path()) else {
        return s;
    };
    let trimmed = text.trim();
    // 兼容旧格式：文件里只有一个 0/1，表示全屏偏好
    if trimmed == "0" || trimmed == "1" {
        s.immersive = trimmed == "1";
        return s;
    }
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "immersive" => s.immersive = v == "1" || v == "true",
            "startup" => {
                if let Some(m) = StartupMode::parse(v) {
                    s.startup = m;
                }
            }
            "preload_last" => s.preload_last = v == "1" || v == "true",
            _ => {}
        }
    }
    s
}

fn save_settings(s: &Settings) {
    let path = settings_path();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let text = format!(
        "; VideoBox 设置\nimmersive={}\nstartup={}\npreload_last={}\n",
        s.immersive as u8,
        s.startup.as_key(),
        s.preload_last as u8
    );
    let _ = fs::write(path, text);
}

fn launcher_html(icons: &BTreeMap<String, String>) -> String {
    LAUNCHER_HTML.replace("__VB_ICON_MAP__", &icons::json(icons))
}

fn push_icons(webview: &WebView, icons: &BTreeMap<String, String>) {
    let _ = webview.evaluate_script(&icons::apply_script(icons));
}

fn short_title(url: &str, page_title: &str) -> String {
    if url.starts_with("about:") || url.starts_with("data:") {
        return "VideoBox".to_string();
    }
    if url.contains("v.qq.com") {
        return "腾讯视频".to_string();
    }
    if url.contains("iqiyi.com") {
        return "爱奇艺".to_string();
    }
    if url.contains("youku.com") {
        return "优酷".to_string();
    }
    if url.contains("bilibili.com") {
        return "哔哩哔哩".to_string();
    }
    if url.contains("mgtv.com") {
        return "芒果TV".to_string();
    }
    page_title.chars().take(60).collect()
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect {
        position: LogicalPosition::new(x, y).into(),
        size: LogicalSize::new(w.max(1.0), h.max(1.0)).into(),
    }
}

fn update_bounds(
    window: &Window,
    content: &WebView,
    bar: &WebView,
    immersive: bool,
    bar_shown: bool,
) {
    let size = window.inner_size();
    if size.width == 0 || size.height == 0 {
        return;
    }
    let scale = window.scale_factor();
    let w = size.width as f64 / scale;
    let h = size.height as f64 / scale;

    if immersive {
        let _ = content.set_bounds(rect(0.0, 0.0, w, h));
        if bar_shown {
            let _ = bar.set_bounds(rect(0.0, 0.0, w, BAR_HEIGHT));
            let _ = bar.set_visible(true);
        } else {
            let _ = bar.set_visible(false);
        }
    } else {
        let _ = content.set_bounds(rect(0.0, BAR_HEIGHT, w, h - BAR_HEIGHT));
        let _ = bar.set_bounds(rect(0.0, 0.0, w, BAR_HEIGHT));
        let _ = bar.set_visible(true);
    }
}

fn restore_rect(window: &Window) -> (i32, i32, i32, i32) {
    if let Some(monitor) = window.current_monitor() {
        let size = monitor.size();
        let pos = monitor.position();
        let w = (size.width as f64 * 0.8) as i32;
        let h = (size.height as f64 * 0.8) as i32;
        let x = pos.x + (size.width as i32 - w) / 2;
        let y = pos.y + (size.height as i32 - h) / 2;
        (x, y, w, h)
    } else {
        (200, 100, 1200, 760)
    }
}

#[cfg(windows)]
fn set_window_placement(window: &Window, maximized: bool, rect: Option<(i32, i32, i32, i32)>) {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowPlacement, SetWindowPlacement, SW_SHOWMAXIMIZED, SW_SHOWNORMAL, WINDOWPLACEMENT,
    };

    let hwnd = HWND(window.hwnd() as _);
    let mut placement = WINDOWPLACEMENT::default();
    placement.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    // 保留窗口当前的还原矩形：SetWindowPlacement 靠 rcNormalPosition 决定最大化在哪块屏幕，
    // 若留 (0,0,0,0)，副屏窗口最大化时会跳回主屏。
    unsafe {
        let _ = GetWindowPlacement(hwnd, &mut placement);
    }
    placement.showCmd = if maximized {
        SW_SHOWMAXIMIZED.0 as u32
    } else {
        SW_SHOWNORMAL.0 as u32
    };
    if let Some((x, y, w, h)) = rect {
        placement.rcNormalPosition = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
    }

    unsafe {
        let _ = SetWindowPlacement(hwnd, &placement);
    }
}

fn update_max_button(bar: &WebView, maximized: bool) {
    let _ = bar.evaluate_script(&format!(
        "window.__vbSetMaximized&&window.__vbSetMaximized({})",
        maximized
    ));
}

#[cfg(windows)]
fn drag_window_impl(window: &Window, delay_ms: u64) {
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetWindowRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    };

    let hwnd = window.hwnd() as isize;
    std::thread::spawn(move || unsafe {
        if delay_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        }
        let hwnd = HWND(hwnd as _);
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return;
        }
        let start = (pt.x, pt.y);
        let base = (rect.left, rect.top);

        loop {
            let state = GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16;
            if state & 0x8000 == 0 {
                break;
            }
            if GetCursorPos(&mut pt).is_err() {
                break;
            }
            let x = base.0 + (pt.x - start.0);
            let y = base.1 + (pt.y - start.1);
            let _ = SetWindowPos(
                hwnd,
                None,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    });
}

#[cfg(windows)]
fn minimize_window(window: &Window) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::CloseWindow;

    unsafe {
        let _ = CloseWindow(HWND(window.hwnd() as _));
    }
}

fn apply_mode(
    window: &Window,
    content: &WebView,
    bar: &WebView,
    immersive: bool,
    bar_shown: &mut bool,
) {
    if immersive {
        window.set_fullscreen(Some(Fullscreen::Borderless(None)));
        *bar_shown = false;
        let _ = bar.set_visible(false);
    } else {
        window.set_fullscreen(None);
        window.set_maximized(true);
        *bar_shown = true;
        let _ = bar.set_visible(true);
    }

    update_bounds(window, content, bar, immersive, *bar_shown);
    let _ = bar.evaluate_script(&format!(
        "window.__vbSetFullscreen&&window.__vbSetFullscreen({})",
        immersive
    ));
    let offset = if immersive && *bar_shown { BAR_HEIGHT } else { 0.0 };
    let _ = content.evaluate_script(&format!(
        "window.__vbSetBarOverlay&&window.__vbSetBarOverlay({})",
        offset
    ));
}

fn show_bar(window: &Window, content: &WebView, bar: &WebView, immersive: bool, bar_shown: &mut bool) {
    if !immersive || *bar_shown {
        return;
    }
    *bar_shown = true;
    let _ = bar.set_visible(true);
    update_bounds(window, content, bar, true, true);
    let _ = content.evaluate_script(
        "window.__vbSetBarOverlay&&window.__vbSetBarOverlay(40)",
    );
}

fn hide_bar(content: &WebView, bar: &WebView, immersive: bool, bar_shown: &mut bool) {
    if !immersive || !*bar_shown {
        return;
    }
    *bar_shown = false;
    let _ = bar.set_visible(false);
    let _ = content.evaluate_script(
        "window.__vbSetBarOverlay&&window.__vbSetBarOverlay(0)",
    );
}

#[cfg(windows)]
fn set_window_icon(window: &Window) {
    use tao::platform::windows::WindowExtWindows;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        LoadIconW, SendMessageW, ICON_BIG, ICON_SMALL, WM_SETICON,
    };

    unsafe {
        let hwnd = HWND(window.hwnd() as _);
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let Ok(icon) = LoadIconW(Some(HINSTANCE(module.0)), PCWSTR(1 as *const u16)) else {
            return;
        };
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_BIG as usize)),
            Some(LPARAM(icon.0 as isize)),
        );
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_SMALL as usize)),
            Some(LPARAM(icon.0 as isize)),
        );
    }
}

#[cfg(windows)]
fn ensure_single_instance() {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };

    unsafe {
        // Raw HANDLE is Copy and not dropped; it stays valid for the process lifetime.
        let _ = CreateMutexW(None, false, &HSTRING::from("VideoBox_SingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(hwnd) = FindWindowW(None, &HSTRING::from("VideoBox")) {
                if !hwnd.is_invalid() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = SetForegroundWindow(hwnd);
                }
            }
            std::process::exit(0);
        }
    }
}

#[cfg(windows)]
fn install_blocker(webview: &WebView) {
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
    use webview2_com::{take_pwstr, WebResourceRequestedEventHandler};
    use windows::core::{HSTRING, PWSTR};

    const BLOCKED: &[&str] = &[
        "doubleclick.net",
        "googlesyndication.com",
        "google-analytics.com",
        "googletagmanager.com",
        "scorecardresearch.com",
        "cnzz.com",
        "umeng.com",
        "umeng.co",
        "hm.baidu.com",
        "pos.baidu.com",
        "cpro.baidu.com",
        "tanx.com",
        "alimama.com",
        "gdt.qq.com",
    ];

    let core = webview.webview();
    let env = webview.environment();

    unsafe {
        let _ = core.AddWebResourceRequestedFilter(
            &HSTRING::from("*"),
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
        );
    }

    let mut token = Default::default();
    let handler = WebResourceRequestedEventHandler::create(Box::new(move |_sender, args| {
        unsafe {
            let Some(args) = args else { return Ok(()) };
            let request = args.Request()?;
            let mut uri = PWSTR::null();
            request.Uri(&mut uri)?;
            let uri = take_pwstr(uri);
            let lower = uri.to_ascii_lowercase();
            if BLOCKED.iter().any(|host| lower.contains(host)) {
                #[cfg(debug_assertions)]
                eprintln!("videobox: blocked {uri}");
                let response = env.CreateWebResourceResponse(
                    None,
                    403,
                    &HSTRING::from("Blocked"),
                    &HSTRING::from(""),
                )?;
                args.SetResponse(&response)?;
            }
            Ok(())
        }
    }));

    unsafe {
        let _ = core.add_WebResourceRequested(&handler, &mut token);
    }
}

#[cfg(windows)]
fn install_fullscreen_handler(
    webview: &WebView,
    proxy: EventLoopProxy<UserEvent>,
    active: Arc<AtomicU8>,
    id: u8,
) {
    use webview2_com::ContainsFullScreenElementChangedEventHandler;

    let core = webview.webview();
    let mut token = Default::default();
    let handler = ContainsFullScreenElementChangedEventHandler::create(Box::new(move |sender, _args| {
        if active.load(Ordering::SeqCst) != id {
            return Ok(());
        }
        unsafe {
            let Some(sender) = sender else { return Ok(()) };
            let mut fs = windows::core::BOOL::default();
            sender.ContainsFullScreenElement(&mut fs)?;
            let _ = proxy.send_event(UserEvent::Fullscreen(fs.as_bool()));
        }
        Ok(())
    }));

    unsafe {
        let _ = core.add_ContainsFullScreenElementChanged(&handler, &mut token);
    }
}

const BAR_HTML: &str = r##"<!doctype html>
<html><head><meta charset="utf-8"><style>
  * { box-sizing: border-box; }
  html, body { margin:0; height:100%; overflow:hidden; background:#0f131b; color:#e8ecf3;
    font:13px "Segoe UI","Microsoft YaHei UI",sans-serif; user-select:none; }
  .bar { height:100%; display:flex; align-items:center; gap:6px; padding:0 10px;
    border-bottom:1px solid rgba(255,255,255,.06); }
  .btn { width:30px; height:30px; border-radius:8px; display:flex; align-items:center;
    justify-content:center; background:transparent; border:0; color:#c9d3e3;
    font-size:15px; cursor:pointer; flex:none; padding:0; }
  .btn:hover { background:rgba(255,255,255,.08); color:#fff; }
  #menu { font-size:17px; }
  .logo { width:22px; height:22px; border-radius:6px; flex:none; margin-left:2px;
    background:linear-gradient(135deg,#22d3ee,#8b5cf6); position:relative; }
  .logo:after { content:""; position:absolute; left:7.85px; top:5px;
    border-left:8px solid #fff; border-top:6px solid transparent; border-bottom:6px solid transparent; }
  .title { font-weight:600; color:#dfe6f2; margin-left:4px; max-width:58vw;
    white-space:nowrap; overflow:hidden; text-overflow:ellipsis; }
  .spacer { flex:1; }
  #fs.fs-on { color:#22d3ee; }
  /* 窗口按钮：贴齐右上角、直角、46px 宽、Segoe Fluent 图标，尽量贴近系统原生标题栏 */
  .caps { display:flex; align-self:stretch; flex:none; margin-right:-10px; }
  .cap { width:46px; height:100%; margin:0; padding:0; border:0; border-radius:0;
    background:transparent; color:#fff; flex:none; cursor:default;
    font-family:"Segoe Fluent Icons","Segoe MDL2 Assets"; font-size:10px; line-height:1;
    display:flex; align-items:center; justify-content:center;
    -webkit-appearance:none; appearance:none; }
  .cap:hover { background:rgba(255,255,255,.0605); }
  .cap:active { background:rgba(255,255,255,.0419); }
  .cap.close:hover { background:#c42b1c; }
  .cap.close:active { background:#b22a1b; }
  body.inactive .cap { color:#9aa0a8; }
  body.inactive .title { color:#8b93a1; }
</style></head><body>
<div class="bar" id="bar">
  <button class="btn" id="menu" title="切换站点">&#9776;</button>
  <div class="logo"></div>
  <div class="title" id="title">VideoBox</div>
  <div class="spacer"></div>
  <button class="btn" id="fs" title="全屏">&#9974;</button>
  <div class="caps">
    <button class="cap" id="min" title="最小化" aria-label="最小化">&#xE921;</button>
    <button class="cap" id="max" title="最大化" aria-label="最大化">&#xE922;</button>
    <button class="cap close" id="close" title="关闭" aria-label="关闭">&#xE8BB;</button>
  </div>
</div>
<script>
  var vbIpc = function (m) { try { window.ipc.postMessage(m); } catch (e) {} };
  document.getElementById('menu').addEventListener('mouseenter', function () { vbIpc('drawer:show'); });
  document.getElementById('menu').addEventListener('click', function () { vbIpc('drawer:show'); });
  document.getElementById('fs').addEventListener('click', function () { vbIpc('win:fullscreen'); });
  document.getElementById('min').addEventListener('click', function () { vbIpc('win:min'); });
  document.getElementById('max').addEventListener('click', function () { vbIpc('win:maximize'); });
  document.getElementById('close').addEventListener('click', function () { vbIpc('win:close'); });
  var barEl = document.getElementById('bar');
  barEl.addEventListener('mousedown', function (e) {
    if (e.button !== 0) return;
    var t = e.target;
    if (t && t.closest && t.closest('button')) return;
    vbIpc('win:drag');
    e.preventDefault();
  });
  barEl.addEventListener('dblclick', function (e) {
    var t = e.target;
    if (t && t.closest && t.closest('button')) return;
    vbIpc('win:maximize');
  });
  window.__vbSetFullscreen = function (on) {
    document.getElementById('fs').classList.toggle('fs-on', !!on);
  };
  window.__vbSetTitle = function (t) {
    document.getElementById('title').textContent = t || 'VideoBox';
  };
  window.__vbSetMaximized = function (on) {
    var b = document.getElementById('max');
    b.textContent = on ? '\uE923' : '\uE922';
    b.title = on ? '还原' : '最大化';
    b.setAttribute('aria-label', b.title);
  };
  window.__vbSetActive = function (on) {
    document.body.classList.toggle('inactive', !on);
  };
  var hideTimer = null;
  document.body.addEventListener('mouseleave', function () {
    hideTimer = setTimeout(function () { vbIpc('bar:hide'); }, 600);
  });
  document.body.addEventListener('mouseenter', function () {
    if (hideTimer) { clearTimeout(hideTimer); hideTimer = null; }
  });
  document.addEventListener('keydown', function (e) {
    if (!e.altKey) return;
    var sites = ['https://v.qq.com','https://www.iqiyi.com','https://www.youku.com','https://www.bilibili.com','https://www.mgtv.com'];
    if (e.key >= '1' && e.key <= '5') { vbIpc('nav:' + sites[+e.key - 1]); e.preventDefault(); }
    if (e.key === 'h' || e.key === 'H') { vbIpc('home'); e.preventDefault(); }
  });
</script>
</body></html>"##;

const LAUNCHER_HTML: &str = r##"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>VideoBox</title>
<link rel="preconnect" href="https://v.qq.com">
<link rel="preconnect" href="https://www.iqiyi.com">
<link rel="preconnect" href="https://www.youku.com">
<link rel="preconnect" href="https://www.bilibili.com">
<link rel="preconnect" href="https://www.mgtv.com">
<style>
  :root { color-scheme: dark; }
  * { box-sizing: border-box; }
  body { margin:0; min-height:100vh; display:flex; align-items:center; justify-content:center;
         background: radial-gradient(1200px 600px at 50% -10%, #1b2436, #0b0e14 60%);
         font-family: "Segoe UI", "Microsoft YaHei UI", sans-serif; color:#e8ecf3; }
  .wrap { width: min(860px, 92vw); }
  h1 { font-size: 22px; font-weight: 600; letter-spacing:.5px; margin: 0 0 6px; }
  p.sub { margin:0 0 26px; color:#8b96a8; font-size:13px; }
  .grid { display:grid; grid-template-columns: repeat(auto-fit, minmax(240px, 1fr)); gap:16px; }
  .card { display:flex; align-items:center; gap:14px; padding:22px; border-radius:16px;
          background:#151b26; border:1px solid #232c3d; cursor:pointer;
          transition: transform .12s ease, border-color .12s ease, background .12s ease; }
  .card:hover { transform: translateY(-2px); background:#1a2231; border-color:#33405a; }
  .logo { width:44px; height:44px; border-radius:12px; display:flex; align-items:center;
          justify-content:center; font-weight:700; font-size:15px; color:#fff; flex:none; }
  .name { font-size:17px; font-weight:600; }
  .hint { font-size:12px; color:#7d889b; margin-top:3px; }
  .kbd { margin-top:28px; color:#66718a; font-size:12px; text-align:center; }
  .kbd b { color:#9aa7bd; font-weight:600; }
</style>
</head>
<body>
<div class="wrap">
  <h1>VideoBox</h1>
  <p class="sub">选一个站点开始 · 登录状态会一直保留</p>
  <div class="grid">
    <div class="card" data-site="qq" onclick="go('https://v.qq.com')">
      <div class="logo" style="background:#00a870">腾讯</div>
      <div><div class="name">腾讯视频</div><div class="hint">v.qq.com</div></div>
    </div>
    <div class="card" data-site="iqiyi" onclick="go('https://www.iqiyi.com')">
      <div class="logo" style="background:#00be06">爱奇艺</div>
      <div><div class="name">爱奇艺</div><div class="hint">iqiyi.com</div></div>
    </div>
    <div class="card" data-site="youku" onclick="go('https://www.youku.com')">
      <div class="logo" style="background:#1f8fff">优酷</div>
      <div><div class="name">优酷</div><div class="hint">youku.com</div></div>
    </div>
    <div class="card" data-site="bilibili" onclick="go('https://www.bilibili.com')">
      <div class="logo" style="background:#fb7299">B站</div>
      <div><div class="name">哔哩哔哩</div><div class="hint">bilibili.com</div></div>
    </div>
    <div class="card" data-site="mgtv" onclick="go('https://www.mgtv.com')">
      <div class="logo" style="background:#ff6a00">芒果</div>
      <div><div class="name">芒果TV</div><div class="hint">mgtv.com</div></div>
    </div>
  </div>
  <div class="kbd">键盘：<b>Alt+1..5</b> 切站 · <b>Alt+H</b> 回首页 · <b>Alt+←/→</b> 前进后退
    <a href="#" id="settings" style="color:#4b566b;text-decoration:none;margin-left:16px">设置</a></div>
</div>
<script>
window.__vbIcons = __VB_ICON_MAP__;
function go(u) { if (window.ipc) window.ipc.postMessage('nav:' + u); }
var settingsLink = document.getElementById('settings');
if (settingsLink) settingsLink.addEventListener('click', function (e) {
  e.preventDefault();
  if (window.ipc) window.ipc.postMessage('settings:open');
});
</script>
</body>
</html>"##;

const SETTINGS_HTML: &str = r##"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>设置</title>
<style>
  :root { color-scheme: dark; }
  * { box-sizing: border-box; }
  body { margin:0; min-height:100vh;
    background: radial-gradient(1200px 600px at 50% -10%, #1b2436, #0b0e14 60%);
    font-family:"Segoe UI","Microsoft YaHei UI",sans-serif; color:#e8ecf3; }
  .wrap { max-width: 720px; margin: 0 auto; padding: 54px 24px 64px; }
  h1 { font-size:22px; font-weight:600; margin:0 0 6px; }
  .sub { color:#8b96a8; font-size:13px; margin:0 0 22px; }
  .group { background:#151b26; border:1px solid #232c3d; border-radius:16px; padding:8px; }
  .opt { display:flex; align-items:flex-start; gap:12px; padding:14px 16px;
    border-radius:12px; cursor:pointer; }
  .opt:hover { background:#1a2231; }
  .opt input { margin:3px 0 0; width:16px; height:16px; accent-color:#22d3ee; flex:none; }
  .name { font-size:15px; font-weight:600; }
  .desc { font-size:12px; color:#8b96a8; margin-top:3px; line-height:1.5; }
  .subopt { display:flex; align-items:center; gap:10px; margin:0 16px 14px 45px;
    padding:8px 10px; border-radius:9px; font-size:13px; color:#c9d3e3; cursor:pointer; }
  .subopt:hover { background:rgba(255,255,255,.04); }
  .subopt.disabled { opacity:.45; cursor:default; }
  .subopt input { width:15px; height:15px; accent-color:#22d3ee; flex:none; }
  .foot { margin-top:22px; display:flex; justify-content:space-between;
    color:#66718a; font-size:12px; }
  a { color:#22d3ee; text-decoration:none; cursor:pointer; }
  .toast { position:fixed; right:26px; bottom:26px; background:#22d3ee; color:#062026;
    font-weight:600; font-size:13px; padding:8px 14px; border-radius:10px;
    opacity:0; transform:translateY(6px); transition:opacity .18s, transform .18s; }
  .toast.show { opacity:1; transform:translateY(0); }
</style>
</head>
<body>
<div class="wrap">
  <h1>设置</h1>
  <p class="sub">启动行为 · 修改后下次启动生效</p>
  <div class="group">
    <label class="opt">
      <input type="radio" name="startup" value="home">
      <div><div class="name">展示首页</div><div class="desc">启动后停在本地启动页，自己选站点</div></div>
    </label>
    <label class="subopt" id="preloadRow">
      <input type="checkbox" id="preload">
      <span>预载最后访问的网站（再次点同一站点可秒开）</span>
    </label>
    <label class="opt">
      <input type="radio" name="startup" value="site">
      <div><div class="name">打开最后访问的网站</div><div class="desc">直接进入上次站点的首页</div></div>
    </label>
    <label class="opt">
      <input type="radio" name="startup" value="video">
      <div><div class="name">打开最后访问的视频页面</div><div class="desc">直接回到上次的具体页面（登录状态和播放进度由站点恢复）</div></div>
    </label>
  </div>
  <div class="foot"><span>VideoBox <span id="ver"></span></span><a id="home">返回首页</a></div>
  <div class="toast" id="toast">已保存</div>
</div>
<script>
  var cfg = __VB_SETTINGS_JSON__;
  function $(id) { return document.getElementById(id); }
  $('ver').textContent = 'v' + cfg.version;
  var toastTimer = null;
  function toast() {
    var t = $('toast');
    t.classList.add('show');
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(function () { t.classList.remove('show'); }, 900);
  }
  function sync() {
    var sel = document.querySelector('input[name=startup]:checked');
    var isHome = !!(sel && sel.value === 'home');
    $('preloadRow').classList.toggle('disabled', !isHome);
    $('preload').disabled = !isHome;
  }
  function send(msg) { try { window.ipc.postMessage(msg); } catch (e) {} }
  var radios = document.querySelectorAll('input[name=startup]');
  for (var i = 0; i < radios.length; i++) {
    radios[i].checked = radios[i].value === cfg.startup;
    radios[i].addEventListener('change', function () {
      if (!this.checked) return;
      send('settings:startup:' + this.value);
      toast();
      sync();
    });
  }
  $('preload').checked = !!cfg.preload;
  $('preload').addEventListener('change', function () {
    send('settings:preload:' + (this.checked ? 1 : 0));
    toast();
  });
  $('home').addEventListener('click', function () { send('home'); });
  sync();
</script>
</body>
</html>"##;

fn settings_html(settings: &Settings) -> String {
    let json = format!(
        "{{\"startup\":\"{}\",\"preload\":{},\"version\":\"{}\"}}",
        settings.startup.as_key(),
        settings.preload_last,
        update::VERSION
    );
    SETTINGS_HTML.replace("__VB_SETTINGS_JSON__", &json)
}

const INIT_SCRIPT: &str = r##"(function () {
  if (window.top !== window) return;
  if (window.__vbInjected) return;
  window.__vbInjected = true;
  window.__vbIcons = window.__vbIcons || __VB_ICON_MAP__;

  var host = location.hostname || '';
  var css = 'html,body,*{scrollbar-width:none!important}' +
    '*::-webkit-scrollbar{width:0!important;height:0!important}' +
    '#__vbDrawerRoot .__vbItem:hover{background:rgba(255,255,255,.08)!important}';

  // 弹幕开关完全交给站点自己记忆（localStorage / 账号设置），这里不改写、不自动点击。

  function injectCss() {
    if (document.getElementById('__vbStyle')) return;
    var root = document.head || document.documentElement;
    if (!root) return;
    try {
      var st = document.createElement('style');
      st.id = '__vbStyle';
      st.textContent = css;
      root.appendChild(st);
    } catch (e) {}
  }

  var drawerRoot = null, drawerPanel = null, drawerBackdrop = null;
  var drawerOpen = false, barOverlay = 0;

  function buildDrawer() {
    if (drawerRoot || !document.body) return;
    try {
      drawerRoot = document.createElement('div');
      drawerRoot.id = '__vbDrawerRoot';
      drawerRoot.style.cssText = 'position:fixed;inset:0;z-index:2147483646;pointer-events:none;';
      drawerBackdrop = document.createElement('div');
      drawerBackdrop.style.cssText = 'position:absolute;inset:0;background:rgba(0,0,0,.38);opacity:0;transition:opacity .18s;pointer-events:none;';
      drawerPanel = document.createElement('div');
      drawerPanel.style.cssText = 'position:absolute;left:0;top:' + barOverlay + 'px;bottom:0;width:248px;background:rgba(15,19,27,.97);border-right:1px solid rgba(255,255,255,.08);transform:translateX(-102%);transition:transform .2s ease;pointer-events:auto;box-sizing:border-box;padding:14px 12px;font-family:"Segoe UI","Microsoft YaHei UI",sans-serif;color:#e8ecf3;overflow:auto;';

      var sites = [
        ['腾讯视频', 'https://v.qq.com', '#00a870', '腾', 'v.qq.com', 'qq'],
        ['爱奇艺', 'https://www.iqiyi.com', '#00be06', '奇', 'iqiyi.com', 'iqiyi'],
        ['优酷', 'https://www.youku.com', '#1f8fff', '优', 'youku.com', 'youku'],
        ['哔哩哔哩', 'https://www.bilibili.com', '#fb7299', 'B', 'bilibili.com', 'bilibili'],
        ['芒果TV', 'https://www.mgtv.com', '#ff6a00', '芒', 'mgtv.com', 'mgtv'],
        ['首页', 'home', '#2b3345', '⌂', '', ''],
        ['检查更新', 'update:check', '#2b3345', '⟳', '', ''],
        ['设置', 'settings:open', '#2b3345', '⚙', '', '']
      ];
      var html = '<div style="display:flex;align-items:center;justify-content:space-between;margin:4px 6px 14px">' +
        '<span style="font-size:12px;color:#7d889b;letter-spacing:.5px">切换站点</span>' +
        '<span id="__vbDrawerClose" style="width:24px;height:24px;line-height:24px;text-align:center;border-radius:6px;cursor:pointer;color:#8b96a8">✕</span></div>';
      for (var i = 0; i < sites.length; i++) {
        var s = sites[i];
        var active = s[1] === 'home' ? (host === '')
          : (s[1] === 'update:check' ? false : (host.indexOf(s[4]) >= 0));
        html += '<div class="__vbItem" data-url="' + s[1] + '" data-icon="' + s[5] + '" style="display:flex;align-items:center;gap:10px;padding:9px 10px;border-radius:10px;cursor:pointer;margin-bottom:4px;' +
          (active ? 'background:rgba(255,255,255,.09);' : '') + '">' +
          '<span class="__vbIcon" style="width:26px;height:26px;border-radius:7px;background:' + s[2] + ';color:#fff;font-size:12px;font-weight:700;display:flex;align-items:center;justify-content:center;flex:none">' + s[3] + '</span>' +
          '<span style="font-size:13px">' + s[0] + '</span></div>';
      }
      html += '<div style="margin:18px 8px 4px;font-size:11px;color:#66718a">VideoBox v__VB_VERSION__</div>';
      drawerPanel.innerHTML = html;
      var items = drawerPanel.querySelectorAll('.__vbItem');
      for (var j = 0; j < items.length; j++) {
        items[j].addEventListener('click', function () {
          var u = this.getAttribute('data-url');
          if (u === 'home') { try { window.ipc.postMessage('home'); } catch (e) {} }
          else if (u === 'update:check') { try { window.ipc.postMessage('update:check'); } catch (e) {} }
          else if (u === 'settings:open') { try { window.ipc.postMessage('settings:open'); } catch (e) {} }
          else { try { window.ipc.postMessage('nav:' + u); } catch (e) {} }
          setDrawer(false);
        });
      }
      var closeBtn = drawerPanel.querySelector('#__vbDrawerClose');
      if (closeBtn) closeBtn.addEventListener('click', function () { setDrawer(false); });
      drawerBackdrop.addEventListener('click', function () { setDrawer(false); });
      drawerRoot.appendChild(drawerBackdrop);
      drawerRoot.appendChild(drawerPanel);
      document.body.appendChild(drawerRoot);
      applyIcons();
    } catch (e) {}
  }

  function setDrawer(open) {
    if (!drawerRoot) buildDrawer();
    if (!drawerRoot) return;
    drawerOpen = !!open;
    drawerPanel.style.transform = open ? 'translateX(0)' : 'translateX(-102%)';
    drawerBackdrop.style.opacity = open ? '1' : '0';
    drawerBackdrop.style.pointerEvents = open ? 'auto' : 'none';
    drawerRoot.style.pointerEvents = open ? 'auto' : 'none';
  }
  window.__vbDrawerShow = function (v) { setDrawer(!!v); };
  window.__vbDrawerToggle = function () { setDrawer(!drawerOpen); };
  window.__vbSetBarOverlay = function (px) {
    barOverlay = px || 0;
    if (drawerPanel) drawerPanel.style.top = barOverlay + 'px';
  };

  function makeIconImg(key) {
    var src = null;
    try { src = (window.__vbIcons && key) ? window.__vbIcons[key] : null; } catch (e) {}
    if (!src) return null;
    var img = document.createElement('img');
    img.src = src;
    img.alt = '';
    img.style.cssText = 'width:100%;height:100%;object-fit:contain;display:block;';
    return img;
  }

  function fillIcon(slot, key) {
    if (!slot || !key) return;
    var img = makeIconImg(key);
    if (!img) return;
    slot.style.background = 'transparent';
    slot.style.overflow = 'hidden';
    slot.textContent = '';
    slot.appendChild(img);
  }

  function applyIcons() {
    try {
      var items = document.querySelectorAll('.__vbItem[data-icon]');
      for (var i = 0; i < items.length; i++) {
        fillIcon(items[i].querySelector('.__vbIcon'), items[i].getAttribute('data-icon'));
      }
      var cards = document.querySelectorAll('.card[data-site]');
      for (var j = 0; j < cards.length; j++) {
        fillIcon(cards[j].querySelector('.logo'), cards[j].getAttribute('data-site'));
      }
    } catch (e) {}
  }

  window.__vbSetIcons = function (map) {
    window.__vbIcons = map || {};
    applyIcons();
  };

  function boot() { injectCss(); buildDrawer(); applyIcons(); }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot); else boot();
  boot();
  var retries = 0;
  var bootTimer = setInterval(function () { boot(); if (++retries >= 20) clearInterval(bootTimer); }, 1000);

  document.addEventListener('mousemove', function (e) {
    if (e.clientY <= 2) { try { window.ipc.postMessage('bar:show'); } catch (err) {} }
  }, true);

  // 鼠标移到站点入口时预连接（TCP+TLS 提前完成），点击时首字节更快
  var SITE_ORIGINS = {
    qq: 'https://v.qq.com',
    iqiyi: 'https://www.iqiyi.com',
    youku: 'https://www.youku.com',
    bilibili: 'https://www.bilibili.com',
    mgtv: 'https://www.mgtv.com'
  };
  var preconnected = {};
  function preconnectSite(key) {
    var origin = SITE_ORIGINS[key];
    if (!origin || preconnected[key]) return;
    preconnected[key] = true;
    try {
      var l = document.createElement('link');
      l.rel = 'preconnect';
      l.href = origin;
      document.head.appendChild(l);
    } catch (e) {}
  }
  document.addEventListener('mouseover', function (e) {
    var t = e.target;
    var el = t && t.closest ? t.closest('.card[data-site],.__vbItem[data-icon]') : null;
    if (el) preconnectSite(el.getAttribute('data-site') || el.getAttribute('data-icon'));
  }, true);

  document.addEventListener('keydown', function (e) {
    if (e.key === 'Escape' && drawerOpen) { setDrawer(false); e.preventDefault(); e.stopPropagation(); return; }
    if (!e.altKey || e.ctrlKey || e.shiftKey) return;
    var sites = ['https://v.qq.com', 'https://www.iqiyi.com', 'https://www.youku.com', 'https://www.bilibili.com', 'https://www.mgtv.com'];
    if (e.key === 'h' || e.key === 'H') {
      try { window.ipc.postMessage('home'); } catch (err) {}
      e.preventDefault(); e.stopPropagation();
    } else if (e.key >= '1' && e.key <= '5') {
      try { window.ipc.postMessage('nav:' + sites[parseInt(e.key, 10) - 1]); } catch (err) {}
      e.preventDefault(); e.stopPropagation();
    } else if (e.key === 'ArrowLeft') {
      history.back(); e.preventDefault(); e.stopPropagation();
    } else if (e.key === 'ArrowRight') {
      history.forward(); e.preventDefault(); e.stopPropagation();
    } else if (e.key === 'r' || e.key === 'R') {
      location.reload(); e.preventDefault(); e.stopPropagation();
    }
  }, true);
})();"##;

fn main() -> anyhow::Result<()> {
    // 更新相关的命令行模式：在创建界面、单实例互斥量之前处理
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 2 && args[1] == "--apply-update" {
        update::helper_main(&args[2..]);
    }
    if args.len() >= 2 && args[1] == "--check-update" {
        update::cli_check();
    }
    if args.len() >= 2 && args[1] == "--download-update" {
        update::cli_download();
    }

    #[cfg(windows)]
    ensure_single_instance();

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("VideoBox")
        .with_decorations(false)
        .with_inner_size(tao::dpi::PhysicalSize::new(1280, 720))
        .with_maximized(true)
        .build(&event_loop)?;

    #[cfg(windows)]
    set_window_icon(&window);

    let mut browser_args = String::from(
        "--autoplay-policy=no-user-gesture-required \
         --disable-features=CalculateNativeWinOcclusion \
         --disk-cache-size=536870912",
    );
    if let Ok(port) = std::env::var("VIDEOBOX_CDP_PORT") {
        browser_args.push_str(&format!(
            " --remote-debugging-port={port} --remote-allow-origins=*"
        ));
    }

    let content_proxy = event_loop.create_proxy();
    let nav_proxy = event_loop.create_proxy();
    let title_proxy = event_loop.create_proxy();
    let bar_proxy = event_loop.create_proxy();
    let fs_proxy = event_loop.create_proxy();
    let update_proxy = event_loop.create_proxy();

    let size = window.inner_size();
    let scale = window.scale_factor();
    let w = size.width as f64 / scale;
    let h = size.height as f64 / scale;

    let mut context = WebContext::new(Some(profile_dir()));

    // 图标：先用本地缓存渲染，后台线程启动后异步刷新（有变化会回推界面）
    let mut icons = icons::load_all();
    let init_script = INIT_SCRIPT
        .replace("__VB_VERSION__", update::VERSION)
        .replace("__VB_ICON_MAP__", &icons::json(&icons));

    let active = Arc::new(AtomicU8::new(WEBVIEW_MAIN));

    let mut settings = load_settings();
    let last_site = load_last_site();
    let last_url = load_last_url();
    let start_target = match settings.startup {
        StartupMode::Home => None,
        StartupMode::LastSite => last_site.clone(),
        StartupMode::LastVideo => last_url.clone().or_else(|| last_site.clone()),
    };
    let content_builder = WebViewBuilder::new_with_web_context(&mut context);
    let content_builder = match start_target.as_deref() {
        Some(url) => content_builder.with_url(url),
        None => content_builder.with_html(launcher_html(&icons)),
    };

    let mut content = content_builder
        .with_bounds(rect(0.0, BAR_HEIGHT, w, h - BAR_HEIGHT))
        .with_initialization_script(init_script.clone())
        .with_focused(true)
        .with_document_title_changed_handler({
            let active = active.clone();
            let title_proxy = title_proxy.clone();
            move |title| {
                if active.load(Ordering::SeqCst) == WEBVIEW_MAIN {
                    let _ = title_proxy.send_event(UserEvent::Title(title));
                }
            }
        })
        .with_ipc_handler({
            let active = active.clone();
            let content_proxy = content_proxy.clone();
            move |req| {
                if active.load(Ordering::SeqCst) != WEBVIEW_MAIN {
                    return;
                }
                let msg = req.body().trim().to_string();
                if let Some(url) = msg.strip_prefix("nav:") {
                    let _ = content_proxy.send_event(UserEvent::Navigate(url.to_string()));
                } else if msg == "home" {
                    let _ = content_proxy.send_event(UserEvent::Home);
                } else if msg == "bar:show" {
                    let _ = content_proxy.send_event(UserEvent::BarShow);
                } else if msg == "update:check" {
                    let _ = content_proxy.send_event(UserEvent::CheckUpdate);
                } else if msg == "settings:open" {
                    let _ = content_proxy.send_event(UserEvent::OpenSettings);
                } else if let Some(v) = msg.strip_prefix("settings:startup:") {
                    let _ = content_proxy.send_event(UserEvent::SetStartup(v.to_string()));
                } else if let Some(v) = msg.strip_prefix("settings:preload:") {
                    let _ = content_proxy.send_event(UserEvent::SetPreload(v == "1"));
                }
            }
        })
        .with_new_window_req_handler({
            let active = active.clone();
            let nav_proxy = nav_proxy.clone();
            move |url, _features| {
                if active.load(Ordering::SeqCst) == WEBVIEW_MAIN {
                    let _ = nav_proxy.send_event(UserEvent::Navigate(url));
                }
                NewWindowResponse::Deny
            }
        })
        .with_additional_browser_args(browser_args.clone())
        .build_as_child(&window)?;

    let bar = WebViewBuilder::new_with_web_context(&mut context)
        .with_html(BAR_HTML)
        .with_bounds(rect(0.0, 0.0, w, BAR_HEIGHT))
        .with_focused(false)
        .with_ipc_handler(move |req| {
            let msg = req.body().trim().to_string();
            let event = match msg.as_str() {
                "win:min" => Some(UserEvent::BarMinimize),
                "win:close" => Some(UserEvent::BarClose),
                "win:fullscreen" => Some(UserEvent::ToggleImmersive),
                "win:maximize" => Some(UserEvent::ToggleMaximize),
                "win:drag" => Some(UserEvent::DragWindow),
                "drawer:show" => Some(UserEvent::DrawerShow),
                "drawer:toggle" => Some(UserEvent::DrawerToggle),
                "bar:hide" => Some(UserEvent::BarHide),
                "home" => Some(UserEvent::Home),
                "update:check" => Some(UserEvent::CheckUpdate),
                _ => None,
            };
            if let Some(event) = event {
                let _ = bar_proxy.send_event(event);
            } else if let Some(url) = msg.strip_prefix("nav:") {
                let _ = bar_proxy.send_event(UserEvent::Navigate(url.to_string()));
            }
        })
        .with_additional_browser_args(browser_args.clone())
        .build_as_child(&window)?;

    // 首页模式 + 开启预载时，后台预载上次访问的站点（不可见），用户再点同一站点时直接切换过去
    let preload_site = if settings.startup == StartupMode::Home && settings.preload_last {
        last_site.clone()
    } else {
        None
    };
    let mut preload: Option<WebView> = None;
    if let Some(site) = preload_site.as_ref() {
        *PRELOAD_TITLE.lock().unwrap_or_else(|e| e.into_inner()) = String::new();
        let preload_init = format!("{}\n{}", init_script, PRELOAD_MUTE_JS);
        let preload_view = WebViewBuilder::new_with_web_context(&mut context)
            .with_url(site.clone())
            .with_bounds(rect(0.0, BAR_HEIGHT, w, h - BAR_HEIGHT))
            .with_visible(false)
            .with_initialization_script(preload_init)
            .with_focused(false)
            .with_document_title_changed_handler({
                let active = active.clone();
                let title_proxy = title_proxy.clone();
                move |title| {
                    if active.load(Ordering::SeqCst) == WEBVIEW_PRELOAD {
                        let _ = title_proxy.send_event(UserEvent::Title(title));
                    } else {
                        *PRELOAD_TITLE.lock().unwrap_or_else(|e| e.into_inner()) = title;
                    }
                }
            })
            .with_ipc_handler({
                let active = active.clone();
                let content_proxy = content_proxy.clone();
                move |req| {
                    if active.load(Ordering::SeqCst) != WEBVIEW_PRELOAD {
                        return;
                    }
                    let msg = req.body().trim().to_string();
                    if let Some(url) = msg.strip_prefix("nav:") {
                        let _ = content_proxy.send_event(UserEvent::Navigate(url.to_string()));
                    } else if msg == "home" {
                        let _ = content_proxy.send_event(UserEvent::Home);
                    } else if msg == "bar:show" {
                        let _ = content_proxy.send_event(UserEvent::BarShow);
                    } else if msg == "update:check" {
                        let _ = content_proxy.send_event(UserEvent::CheckUpdate);
                    } else if msg == "settings:open" {
                        let _ = content_proxy.send_event(UserEvent::OpenSettings);
                    } else if let Some(v) = msg.strip_prefix("settings:startup:") {
                        let _ = content_proxy.send_event(UserEvent::SetStartup(v.to_string()));
                    } else if let Some(v) = msg.strip_prefix("settings:preload:") {
                        let _ = content_proxy.send_event(UserEvent::SetPreload(v == "1"));
                    }
                }
            })
            .with_new_window_req_handler({
                let active = active.clone();
                let nav_proxy = nav_proxy.clone();
                move |url, _features| {
                    if active.load(Ordering::SeqCst) == WEBVIEW_PRELOAD {
                        let _ = nav_proxy.send_event(UserEvent::Navigate(url));
                    }
                    NewWindowResponse::Deny
                }
            })
            .with_additional_browser_args(browser_args.clone())
            .build_as_child(&window)?;
        #[cfg(windows)]
        install_blocker(&preload_view);
        #[cfg(windows)]
        install_fullscreen_handler(
            &preload_view,
            fs_proxy.clone(),
            active.clone(),
            WEBVIEW_PRELOAD,
        );
        preload = Some(preload_view);
    }

    #[cfg(windows)]
    install_blocker(&content);
    #[cfg(windows)]
    install_fullscreen_handler(&content, fs_proxy, active.clone(), WEBVIEW_MAIN);

    let mut immersive_pref = settings.immersive;
    let mut site_fs = false;
    let mut bar_shown = !immersive_pref;

    apply_mode(
        &window,
        &content,
        &bar,
        immersive_pref,
        &mut bar_shown,
    );
    update_max_button(&bar, window.is_maximized());
    let _ = content.focus();

    update::cleanup_stale();
    update::start_startup_check(update_proxy.clone());
    icons::refresh_async(update_proxy.clone());

    let mut low_mem = false;
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                let url = content.url().unwrap_or_default();
                save_last_site(&url);
                save_last_url(&url);
                *control_flow = ControlFlow::Exit;
            }
            Event::WindowEvent {
                event: WindowEvent::Focused(focused),
                ..
            } => {
                // 失焦时窗口按钮和标题变灰，贴近系统标题栏
                let _ = bar.evaluate_script(&format!(
                    "window.__vbSetActive&&window.__vbSetActive({})",
                    focused
                ));
            }
            Event::WindowEvent {
                event: WindowEvent::Resized(_),
                ..
            } => {
                let minimized = window.is_minimized();
                if minimized != low_mem {
                    low_mem = minimized;
                    let level = if minimized {
                        MemoryUsageLevel::Low
                    } else {
                        MemoryUsageLevel::Normal
                    };
                    let _ = content.set_memory_usage_level(level);
                }
                if !minimized {
                    update_bounds(
                        &window,
                        &content,
                        &bar,
                        immersive_pref || site_fs,
                        bar_shown,
                    );
                }
                update_max_button(&bar, window.is_maximized());
            }
            Event::UserEvent(event) => match event {
                UserEvent::Navigate(url) => {
                    save_last_site(&url);
                    save_last_url(&url);
                    let hit_preload = preload.is_some()
                        && preload_site
                            .as_deref()
                            .map(|s| is_site_home(&url, s))
                            .unwrap_or(false);
                    if hit_preload {
                        if let Some(p) = preload.take() {
                            let _ = p.set_visible(true);
                            let old = std::mem::replace(&mut content, p);
                            active.store(WEBVIEW_PRELOAD, Ordering::SeqCst);
                            let _ = old.set_visible(false);
                            drop(old);
                            update_bounds(
                                &window,
                                &content,
                                &bar,
                                immersive_pref || site_fs,
                                bar_shown,
                            );
                            let _ = content.focus();
                            let stored = PRELOAD_TITLE
                                .lock()
                                .map(|s| s.clone())
                                .unwrap_or_default();
                            let _ = title_proxy.send_event(UserEvent::Title(stored));
                        }
                    } else {
                        // 选择的不是预载站点：释放后台页面，正常加载
                        preload = None;
                        let _ = content.load_url(&url);
                        let _ = content.focus();
                    }
                }
                UserEvent::Home => {
                    let _ = content.load_html(&launcher_html(&icons));
                    let _ = content.focus();
                }
                UserEvent::Fullscreen(on) => {
                    site_fs = on;
                    apply_mode(
                        &window,
                        &content,
                        &bar,
                        immersive_pref || site_fs,
                        &mut bar_shown,
                    );
                }
                UserEvent::ToggleImmersive => {
                    site_fs = false;
                    let _ = content.evaluate_script(
                        "document.fullscreenElement&&document.exitFullscreen()",
                    );
                    immersive_pref = !immersive_pref;
                    settings.immersive = immersive_pref;
                    save_settings(&settings);
                    apply_mode(
                        &window,
                        &content,
                        &bar,
                        immersive_pref,
                        &mut bar_shown,
                    );
                    let _ = content.focus();
                }
                UserEvent::BarMinimize => {
                    #[cfg(windows)]
                    minimize_window(&window);
                    #[cfg(not(windows))]
                    window.set_minimized(true);
                }
                UserEvent::BarClose => {
                    let url = content.url().unwrap_or_default();
                    save_last_site(&url);
                    save_last_url(&url);
                    *control_flow = ControlFlow::Exit;
                }
                UserEvent::ToggleMaximize => {
                    if immersive_pref || site_fs {
                        site_fs = false;
                        let _ = content.evaluate_script(
                            "document.fullscreenElement&&document.exitFullscreen()",
                        );
                        immersive_pref = false;
                        settings.immersive = false;
                        save_settings(&settings);
                        apply_mode(&window, &content, &bar, false, &mut bar_shown);
                    } else if window.is_maximized() {
                        let (x, y, w, h) = restore_rect(&window);
                        #[cfg(windows)]
                        set_window_placement(&window, false, Some((x, y, w, h)));
                        #[cfg(not(windows))]
                        {
                            window.set_maximized(false);
                            window.set_inner_size(tao::dpi::LogicalSize::new(1200.0, 760.0));
                        }
                    } else {
                        #[cfg(windows)]
                        set_window_placement(&window, true, None);
                        #[cfg(not(windows))]
                        window.set_maximized(true);
                    }
                    update_max_button(&bar, window.is_maximized());
                }
                UserEvent::DragWindow => {
                    if !(immersive_pref || site_fs) {
                        if window.is_maximized() {
                            let (x, y, w, h) = restore_rect(&window);
                            #[cfg(windows)]
                            {
                                set_window_placement(&window, false, Some((x, y, w, h)));
                                drag_window_impl(&window, 150);
                            }
                            #[cfg(not(windows))]
                            window.set_maximized(false);
                            update_max_button(&bar, false);
                        } else {
                            #[cfg(windows)]
                            drag_window_impl(&window, 0);
                            #[cfg(not(windows))]
                            let _ = window.drag_window();
                        }
                    }
                }
                UserEvent::DrawerShow => {
                    push_icons(&content, &icons);
                    let _ = content.evaluate_script(
                        "window.__vbDrawerShow&&window.__vbDrawerShow(true)",
                    );
                    let _ = content.focus();
                }
                UserEvent::DrawerToggle => {
                    push_icons(&content, &icons);
                    let _ = content.evaluate_script(
                        "window.__vbDrawerToggle&&window.__vbDrawerToggle()",
                    );
                    let _ = content.focus();
                }
                UserEvent::BarShow => {
                    show_bar(
                        &window,
                        &content,
                        &bar,
                        immersive_pref || site_fs,
                        &mut bar_shown,
                    );
                }
                UserEvent::BarHide => {
                    hide_bar(
                        &content,
                        &bar,
                        immersive_pref || site_fs,
                        &mut bar_shown,
                    );
                }
                UserEvent::Title(title) => {
                    let url = content.url().unwrap_or_default();
                    save_last_site(&url);
                    save_last_url(&url);
                    let short = short_title(&url, &title);
                    let _ = bar.evaluate_script(&format!(
                        "window.__vbSetTitle&&window.__vbSetTitle({:?})",
                        short
                    ));
                    let offset = if (immersive_pref || site_fs) && bar_shown {
                        BAR_HEIGHT
                    } else {
                        0.0
                    };
                    let _ = content.evaluate_script(&format!(
                        "window.__vbSetBarOverlay&&window.__vbSetBarOverlay({})",
                        offset
                    ));
                }
                UserEvent::CheckUpdate => {
                    update::start_check(update_proxy.clone(), true);
                }
                UserEvent::UpdateReady(res) => {
                    // 用户确认升级并成功启动助手后退出主程序，让安装器接管
                    if update::handle_result(res) {
                        *control_flow = ControlFlow::Exit;
                    }
                }
                UserEvent::IconsUpdated(map) => {
                    icons = map;
                    push_icons(&content, &icons);
                }
                UserEvent::OpenSettings => {
                    let _ = content.load_html(&settings_html(&settings));
                    let _ = content.focus();
                }
                UserEvent::SetStartup(v) => {
                    if let Some(mode) = StartupMode::parse(&v) {
                        settings.startup = mode;
                        save_settings(&settings);
                    }
                }
                UserEvent::SetPreload(on) => {
                    settings.preload_last = on;
                    save_settings(&settings);
                }
            },
            _ => {}
        }
    });
}
