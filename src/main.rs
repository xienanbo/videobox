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
/// 精简布局下菜单的宽度
const RAIL_WIDTH: f64 = 56.0;
/// 完整布局下菜单的宽度
const MENU_FULL_WIDTH: f64 = 248.0;
/// 站点 logo / 首页 / 设置 / 收起 图标底色块的边长
const TILE_SIZE: u32 = 26;
/// 首页、设置、收起、展开矢量图标在色块内的边长（接近 logo 的视觉体量）
const TILE_ICON: u32 = 14;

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

#[derive(Clone, Copy, PartialEq)]
enum MenuPresent {
    Hidden,
    Hover,
    Docked,
}

enum UserEvent {
    Navigate(String),
    Home,
    Fullscreen(bool),
    BarMinimize,
    BarClose,
    ToggleImmersive,
    MenuHover,
    MenuClick,
    MenuZone,
    MenuZoneLeave,
    MenuEnter,
    MenuLeave,
    MenuHideIdle,
    MenuToggleLayout,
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
    SetAdblock(bool),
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
    /// 菜单布局：true=精简图标栏，false=完整菜单（跨启动记忆）
    compact: bool,
    /// 上次退出时菜单是否为点击固定的占位模式（跨启动记忆）
    docked: bool,
    /// 尝试自动关闭开屏/弹层/信息流广告（默认开启）
    adblock: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            immersive: false,
            startup: StartupMode::Home,
            preload_last: true,
            compact: false,
            docked: false,
            adblock: true,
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
            "compact" => s.compact = v == "1" || v == "true",
            "docked" => s.docked = v == "1" || v == "true",
            "adblock" => s.adblock = v == "1" || v == "true",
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
        "; VideoBox 设置\nimmersive={}\nstartup={}\npreload_last={}\ncompact={}\ndocked={}\nadblock={}\n",
        s.immersive as u8,
        s.startup.as_key(),
        s.preload_last as u8,
        s.compact as u8,
        s.docked as u8,
        s.adblock as u8
    );
    let _ = fs::write(path, text);
}

fn launcher_html(icons: &BTreeMap<String, String>) -> String {
    LAUNCHER_HTML.replace("__VB_ICON_MAP__", &icons::json(icons))
}

fn push_icons(webview: &WebView, icons: &BTreeMap<String, String>) {
    let _ = webview.evaluate_script(&icons::apply_script(icons));
}

fn push_menu_icons(menu: &WebView, icons: &BTreeMap<String, String>) {
    let _ = menu.evaluate_script(&format!(
        "window.__vbSetRailIcons&&window.__vbSetRailIcons({})",
        icons::json(icons)
    ));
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

fn menu_set_active_site(menu: &WebView, url: &str) {
    let _ = menu.evaluate_script(&format!(
        "window.__vbSetActiveSite&&window.__vbSetActiveSite({:?})",
        url_host(url)
    ));
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect {
        position: LogicalPosition::new(x, y).into(),
        size: LogicalSize::new(w.max(1.0), h.max(1.0)).into(),
    }
}

fn menu_width(compact: bool) -> f64 {
    if compact {
        RAIL_WIDTH
    } else {
        MENU_FULL_WIDTH
    }
}

#[allow(clippy::too_many_arguments)]
fn update_bounds(
    window: &Window,
    content: &WebView,
    bar: &WebView,
    menu: &WebView,
    immersive: bool,
    bar_shown: bool,
    compact: bool,
    menu_shown: bool,
    docked: bool,
) {
    let size = window.inner_size();
    if size.width == 0 || size.height == 0 {
        return;
    }
    let scale = window.scale_factor();
    let w = size.width as f64 / scale;
    let h = size.height as f64 / scale;
    let mw = menu_width(compact);
    let left = if docked && menu_shown { mw } else { 0.0 };

    if immersive {
        let _ = content.set_bounds(rect(left, 0.0, w - left, h));
        if bar_shown {
            let _ = bar.set_bounds(rect(0.0, 0.0, w, BAR_HEIGHT));
            let _ = bar.set_visible(true);
        } else {
            let _ = bar.set_visible(false);
        }
    } else {
        let _ = content.set_bounds(rect(left, BAR_HEIGHT, w - left, h - BAR_HEIGHT));
        let _ = bar.set_bounds(rect(0.0, 0.0, w, BAR_HEIGHT));
        let _ = bar.set_visible(true);
    }

    let top = if !immersive || bar_shown { BAR_HEIGHT } else { 0.0 };
    let _ = menu.set_bounds(rect(0.0, top, mw, h - top));
    let _ = menu.set_visible(menu_shown);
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

/// 最大化窗口的标题栏按下：只有真正拖动超过系统阈值才还原成窗口，
/// 单击（没有位移）不还原，双击由 bar 的 dblclick 单独处理。
#[cfg(windows)]
fn drag_restore_impl(window: &Window, restore: (i32, i32, i32, i32)) {
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetSystemMetrics, GetWindowPlacement, GetWindowRect, SetWindowPlacement,
        SetWindowPos, SM_CXDRAG, SM_CYDRAG, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
        SW_SHOWNORMAL, WINDOWPLACEMENT,
    };

    let hwnd = window.hwnd() as isize;
    std::thread::spawn(move || unsafe {
        let hwnd = HWND(hwnd as _);
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return;
        }
        let start = (pt.x, pt.y);
        let tx = GetSystemMetrics(SM_CXDRAG).max(3);
        let ty = GetSystemMetrics(SM_CYDRAG).max(3);

        // 先等位移超过拖动阈值；期间松手就是普通单击，不做还原
        loop {
            let state = GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16;
            if state & 0x8000 == 0 {
                return;
            }
            if GetCursorPos(&mut pt).is_err() {
                return;
            }
            if (pt.x - start.0).abs() > tx || (pt.y - start.1).abs() > ty {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        // 超过阈值：从最大化还原，并让按住的那一点继续留在指针下。
        // 按指针在最大化标题栏上的横向比例，映射到还原后窗口的同一比例位置。
        let mut max_rect = RECT::default();
        if GetWindowRect(hwnd, &mut max_rect).is_err() {
            return;
        }
        let mw = (max_rect.right - max_rect.left).max(1) as f64;
        // 以按下时的抓取点（而不是越过阈值的时刻）计算比例，保证“抓住的那一点”始终跟着指针
        let frac = ((start.0 - max_rect.left) as f64 / mw).clamp(0.0, 1.0);
        let (_, _, w, h) = restore;
        let nx = start.0 - (frac * w as f64).round() as i32;
        let ny = max_rect.top;

        let mut placement = WINDOWPLACEMENT::default();
        placement.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        let _ = GetWindowPlacement(hwnd, &mut placement);
        placement.showCmd = SW_SHOWNORMAL.0 as u32;
        placement.rcNormalPosition = RECT {
            left: nx,
            top: ny,
            right: nx + w,
            bottom: ny + h,
        };
        let _ = SetWindowPlacement(hwnd, &placement);
        // SetWindowPlacement 会按窗口边框/工作区微调位置，纠正回目标矩形，抓取点才真正贴着指针
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok()
            && (rect.left != nx || rect.top != ny
                || rect.right - rect.left != w || rect.bottom - rect.top != h)
        {
            let _ = SetWindowPos(hwnd, None, nx, ny, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            if GetWindowRect(hwnd, &mut rect).is_err() {
                return;
            }
        }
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

#[allow(clippy::too_many_arguments)]
fn apply_mode(
    window: &Window,
    content: &WebView,
    bar: &WebView,
    menu: &WebView,
    immersive: bool,
    bar_shown: &mut bool,
    compact: bool,
    menu_shown: bool,
    docked: bool,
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

    update_bounds(
        window, content, bar, menu, immersive, *bar_shown, compact, menu_shown, docked,
    );
    let _ = bar.evaluate_script(&format!(
        "window.__vbSetFullscreen&&window.__vbSetFullscreen({})",
        immersive
    ));
}

#[allow(clippy::too_many_arguments)]
fn show_bar(
    window: &Window,
    content: &WebView,
    bar: &WebView,
    menu: &WebView,
    immersive: bool,
    bar_shown: &mut bool,
    compact: bool,
    menu_shown: bool,
    docked: bool,
) {
    if !immersive || *bar_shown {
        return;
    }
    *bar_shown = true;
    let _ = bar.set_visible(true);
    update_bounds(window, content, bar, menu, true, true, compact, menu_shown, docked);
}

#[allow(clippy::too_many_arguments)]
fn hide_bar(
    window: &Window,
    content: &WebView,
    bar: &WebView,
    menu: &WebView,
    immersive: bool,
    bar_shown: &mut bool,
    compact: bool,
    menu_shown: bool,
    docked: bool,
) {
    if !immersive || !*bar_shown {
        return;
    }
    *bar_shown = false;
    let _ = bar.set_visible(false);
    update_bounds(window, content, bar, menu, true, false, compact, menu_shown, docked);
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

/// 把窗口类的背景刷成深色，首帧/尺寸变化时不再露出系统白底。
#[cfg(windows)]
fn set_dark_window_background(window: &Window) {
    use windows_sys::Win32::Graphics::Gdi::CreateSolidBrush;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetClassLongPtrW, GCLP_HBRBACKGROUND,
    };

    unsafe {
        let brush = CreateSolidBrush(0x001b130f);
        if !brush.is_null() {
            let _ = SetClassLongPtrW(
                window.hwnd() as _,
                GCLP_HBRBACKGROUND,
                brush as isize,
            );
        }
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
  // 悬停 = 悬浮菜单；点击 = 固定占位菜单（点击模式下悬停不生效，由 Rust 侧判定）
  document.getElementById('menu').addEventListener('mouseenter', function () { vbIpc('menu:hover'); });
  document.getElementById('menu').addEventListener('click', function () { vbIpc('menu:click'); });
  // 菜单宽度的热区：与菜单同宽，从标题栏下沿延伸到菜单面板
  var MENU_W = __VB_MENU_W__, inZone = false;
  window.__vbSetMenuWidth = function (w) { if (w) MENU_W = w; };
  document.addEventListener('mousemove', function (e) {
    if (e.clientX < MENU_W) {
      if (!inZone) { inZone = true; vbIpc('menu:zone'); }
    } else if (inZone) {
      inZone = false;
      vbIpc('menu:zone-leave');
    }
  });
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
    if (inZone) { inZone = false; vbIpc('menu:zone-leave'); }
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

// 左侧菜单：悬浮（悬停触发）或固定占位（点击触发），布局在完整/精简之间切换并记忆
const MENU_HTML: &str = r##"<!doctype html>
<html><head><meta charset="utf-8"><style>
  * { box-sizing:border-box; }
  html, body { margin:0; height:100%; overflow:hidden; background:#0f131b; color:#e8ecf3;
    font:13px "Segoe UI","Microsoft YaHei UI",sans-serif; user-select:none; }
  body { display:flex; flex-direction:column; padding:10px 0; border-right:1px solid rgba(255,255,255,.08);
    overflow-y:auto; overflow-x:hidden; }
  .sp { flex:1 1 auto; min-height:8px; }
  .item { height:40px; border-radius:10px; display:flex; align-items:center; flex:none; overflow:hidden;
    cursor:pointer; margin:0 8px 6px 8px; padding-left:7px; gap:10px; }
  .item:hover { background:rgba(255,255,255,.08); }
  .item.active { background:rgba(255,255,255,.09); }
  .logo { width:__VB_TILE__px; height:__VB_TILE__px; border-radius:7px; color:#fff; font-size:12px; font-weight:700;
    display:flex; align-items:center; justify-content:center; overflow:hidden; flex:none; }
  .logo img { width:100%; height:100%; object-fit:contain; display:block; }
  .logo svg { width:__VB_ICON__px; height:__VB_ICON__px; display:block; }
  .label { font-size:13px; white-space:nowrap; overflow:hidden; text-overflow:ellipsis; min-width:0; }
  /* 精简布局：只留 logo；行宽 40 居中，图标列和完整布局保持同一位置 */
  body.compact .item { width:40px; margin:0 auto 6px auto; padding-left:0; justify-content:center; }
  body.compact .label { display:none; }
  .bottom { flex:none; }
  .version-row { height:32px; margin:0 8px 6px 8px; display:flex; align-items:center; gap:10px;
    font-size:11px; color:#66718a; position:relative; }
  /* 悬停「收起」时按菜单项同款整行高亮（232×40），行本身仍保持 32 高 */
  .version-row::before { content:''; position:absolute; left:0; right:0; top:-4px; height:40px;
    border-radius:10px; background:rgba(255,255,255,.08); opacity:0; pointer-events:none; }
  .version-row.hot::before { opacity:1; }
  .version-row > * { position:relative; z-index:1; }
  body.compact .version-row { display:none; }
  .ver { white-space:nowrap; flex:none; }
  #update { font-size:11px; line-height:16px; color:#7d889b; cursor:pointer; padding:2px 4px;
    border-radius:4px; display:inline-flex; align-items:center; white-space:nowrap; flex:none; }
  #update:hover { color:#cfd7e4; }
  .spin { width:11px; height:11px; margin-left:6px; border:1.5px solid rgba(255,255,255,.22);
    border-top-color:#22d3ee; border-radius:50%; display:none; animation:spin .7s linear infinite; }
  @keyframes spin { to { transform:rotate(360deg); } }
  .toggle { width:40px; height:40px; border-radius:10px; display:flex; align-items:center; justify-content:center;
    flex:none; cursor:pointer; color:#c9d3e3; }
  .toggle:hover { background:rgba(255,255,255,.08); }
  .version-row .toggle:hover { background:transparent; }
  .toggle svg { width:__VB_ICON__px; height:__VB_ICON__px; display:block; }
  .compact-only { display:none; margin:0 auto 6px auto; }
  body.compact .compact-only { display:flex; }
  /* 精简布局的展开按钮与完整布局的收起按钮垂直对齐 */
  #expand { position:relative; top:4px; }
</style></head><body class="__VB_COMPACT__">
  <div class="item" data-url="home" title="首页"><span class="logo" style="background:#2b3345"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 10.2 12 3l9 7.2"/><path d="M5.2 9.2V21h13.6V9.2"/><path d="M9.6 21v-5.6h4.8V21"/></svg></span><span class="label">首页</span></div>
  <div class="item" data-url="https://v.qq.com" title="腾讯视频"><span class="logo" data-icon="qq" style="background:#00a870">腾</span><span class="label">腾讯视频</span></div>
  <div class="item" data-url="https://www.iqiyi.com" title="爱奇艺"><span class="logo" data-icon="iqiyi" style="background:#00be06">奇</span><span class="label">爱奇艺</span></div>
  <div class="item" data-url="https://www.youku.com" title="优酷"><span class="logo" data-icon="youku" style="background:#1f8fff">优</span><span class="label">优酷</span></div>
  <div class="item" data-url="https://www.bilibili.com" title="哔哩哔哩"><span class="logo" data-icon="bilibili" style="background:#fb7299">B</span><span class="label">哔哩哔哩</span></div>
  <div class="item" data-url="https://www.mgtv.com" title="芒果TV"><span class="logo" data-icon="mgtv" style="background:#ff6a00">芒</span><span class="label">芒果TV</span></div>
  <div class="sp"></div>
  <div class="item" data-url="settings:open" title="设置"><span class="logo" style="background:#2b3345"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg></span><span class="label">设置</span></div>
  <div class="bottom">
    <div class="version-row">
      <span class="toggle" id="collapse" title="收起为图标栏"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m11 17-5-5 5-5"/><path d="m18 17-5-5 5-5"/></svg></span>
      <span class="ver">VideoBox v__VB_VERSION__</span>
      <span id="update" title="检查更新">检查更新<span class="spin" id="spin"></span></span>
    </div>
    <div class="toggle compact-only" id="expand" title="展开菜单"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m13 17 5-5-5-5"/><path d="m6 17 5-5-5-5"/></svg></div>
  </div>
<script>
  var menuIcons = __VB_MENU_ICON_MAP__ || {};
  function applyMenuIcons(map) {
    menuIcons = map || menuIcons || {};
    var els = document.querySelectorAll('.logo[data-icon]');
    for (var i = 0; i < els.length; i++) {
      var key = els[i].getAttribute('data-icon');
      var src = menuIcons[key];
      if (!src || els[i].querySelector('img')) continue;
      els[i].style.background = 'transparent';
      els[i].textContent = '';
      var img = document.createElement('img');
      img.src = src; img.alt = '';
      els[i].appendChild(img);
    }
  }
  window.__vbSetMenuIcons = applyMenuIcons;
  window.__vbSetCompact = function (on) { document.body.classList.toggle('compact', !!on); };
  window.__vbSetActiveSite = function (host) {
    var items = document.querySelectorAll('.item[data-url]');
    for (var i = 0; i < items.length; i++) {
      var u = items[i].getAttribute('data-url');
      var on = false;
      if (u === 'home') on = !host;
      else if (u !== 'settings:open') on = !!host && u.indexOf(host) >= 0;
      items[i].classList.toggle('active', on);
    }
  };
  applyMenuIcons(menuIcons);
  function vbIpc(m) { try { window.ipc.postMessage(m); } catch (e) {} }
  document.addEventListener('mouseenter', function () { vbIpc('menu:enter'); });
  document.addEventListener('mouseleave', function () { vbIpc('menu:leave'); });
  document.addEventListener('click', function (e) {
    var t = e.target;
    if (!t || !t.closest) return;
    if (t.closest('#collapse, #expand')) { vbIpc('menu:toggle-layout'); return; }
    var upd = t.closest('#update');
    if (upd) {
      if (upd.style.pointerEvents === 'none') return;
      var spin = document.getElementById('spin');
      if (spin) spin.style.display = 'inline-block';
      upd.style.pointerEvents = 'none';
      vbIpc('update:check');
      return;
    }
    var el = t.closest('.item[data-url]');
    if (!el) return;
    var u = el.getAttribute('data-url');
    if (u === 'home' || u === 'settings:open') vbIpc(u);
    else vbIpc('nav:' + u);
  });
  (function () {
    var col = document.getElementById('collapse');
    var row = col && col.closest ? col.closest('.version-row') : null;
    if (col && row) {
      col.addEventListener('mouseenter', function () { row.classList.add('hot'); });
      col.addEventListener('mouseleave', function () { row.classList.remove('hot'); });
    }
  })();
  window.__vbUpdateDone = function () {
    var spin = document.getElementById('spin');
    if (spin) spin.style.display = 'none';
    var upd = document.getElementById('update');
    if (upd) upd.style.pointerEvents = '';
  };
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
  <div class="group" style="margin-top:14px">
    <label class="opt">
      <input type="checkbox" id="adblock">
      <div><div class="name">尝试关闭广告</div><div class="desc">自动关闭开屏广告、弹层广告，并隐藏推荐流里的广告位（重新启动后生效）</div></div>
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
  $('adblock').checked = !!cfg.adblock;
  $('adblock').addEventListener('change', function () {
    send('settings:adblock:' + (this.checked ? 1 : 0));
    toast();
  });
  $('home').addEventListener('click', function () { send('home'); });
  sync();
</script>
</body>
</html>"##;

fn settings_html(settings: &Settings) -> String {
    let json = format!(
        "{{\"startup\":\"{}\",\"preload\":{},\"adblock\":{},\"version\":\"{}\"}}",
        settings.startup.as_key(),
        settings.preload_last,
        settings.adblock,
        update::VERSION
    );
    SETTINGS_HTML.replace("__VB_SETTINGS_JSON__", &json)
}

const INIT_SCRIPT: &str = r##"(function () {
  if (window.top !== window) return;
  if (window.__vbInjected) return;
  window.__vbInjected = true;
  window.__vbIcons = window.__vbIcons || __VB_ICON_MAP__;

  var css = 'html,body,*{scrollbar-width:none!important}' +
    '*::-webkit-scrollbar{width:0!important;height:0!important}';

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

  function boot() { injectCss(); applyIcons(); }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot); else boot();
  boot();
  var retries = 0;
  var bootTimer = setInterval(function () { boot(); if (++retries >= 20) clearInterval(bootTimer); }, 1000);

  // ---- 广告清理：开屏/弹层/信息流/前贴片（默认开启，可在设置里关闭） ----
  // 思路尽量通用：
  //   1) 已知站点的开屏广告容器在首帧前就用 CSS 隐藏，避免闪一下；
  //   2) 任何出现“广告倒计时”的覆盖层，向上找到广告容器隐藏（兜底新样式）；
  //   3) 任何带“广告”角标的信息流卡片，隐藏它所在的卡片；
  //   4) “跳过广告/关闭广告/跳过片头”等按钮自动点击（含 ::before 文字）。
  var ADBLOCK_ON = __VB_ADBLOCK__;
  function vbAdStart() {
    if (!ADBLOCK_ON || window.__vbAdRunning) return;
    if (!/^https?:$/.test(location.protocol)) return;
    window.__vbAdRunning = true;

    function adCls(el) {
      if (!el) return '';
      var c = el.className;
      if (typeof c === 'string') return c + ' ' + (el.id || '');
      if (c && typeof c.baseVal === 'string') return c.baseVal + ' ' + (el.id || '');
      return (el.id || '');
    }

    function adVisible(el) {
      try {
        var r = el.getBoundingClientRect();
        var cs = getComputedStyle(el);
        return r.width > 0 && r.height > 0 && cs.visibility !== 'hidden' && cs.display !== 'none' && +cs.opacity > 0;
      } catch (e) { return false; }
    }

    function adHide(el) {
      if (!el || el.__vbAdHidden) return;
      el.__vbAdHidden = true;
      try { el.style.setProperty('display', 'none', 'important'); } catch (e) {}
    }

    function adInjectCss() {
      if (document.getElementById('__vbAdStyle')) return;
      var root = document.head || document.documentElement;
      if (!root) return;
      try {
        var st = document.createElement('style');
        st.id = '__vbAdStyle';
        var css = '.m-top-ad,.feed-ad,.ad-wrapper,.ad_card,.ad-custom-wrap,.ad-box,.ad_wrap,[class*="adDrawer_"]{display:none!important}';
        // 爱奇艺开屏广告：首帧前直接隐藏，避免闪一下
        if (/iqiyi\.com$/i.test(location.hostname)) {
          css += '[class*="adScreen"]{display:none!important}';
        }
        st.textContent = css;
        root.appendChild(st);
      } catch (e) {}
    }

    // 信息流广告：角标文字恰好是“广告”，隐藏它所在的卡片
    function adHideFeeds() {
      var badges = document.querySelectorAll('span,div,i,em,b,a');
      for (var i = 0; i < badges.length; i++) {
        var b = badges[i];
        if (b.childElementCount > 2) continue;
        if ((b.textContent || '').trim() !== '广告') continue;
        var p = b, card = null;
        for (var d = 0; d < 6 && p.parentElement; d++) {
          p = p.parentElement;
          if (/card|item|feed|video|cover|poster|drawer/i.test(adCls(p))) {
            var r = p.getBoundingClientRect();
            if (r.width >= 60 && r.height >= 40 && r.width <= 1200 && r.height <= 700) { card = p; break; }
          }
        }
        if (card) adHide(card);
      }
      // 已知的广告位容器（内联 !important 的样式用 display 覆盖）
      var direct = document.querySelectorAll(
        '[class*="adDrawer_"],.ad_card,.ad-custom-wrap,.ad-box,.ad-wrapper,.feed-ad,.m-top-ad'
      );
      for (var j = 0; j < direct.length; j++) adHide(direct[j]);
    }

    // 首屏轮播里的推广位：整格摘除，避免留下空白格
    function adRemoveCarouselAds() {
      // 腾讯视频：缩略图轮播中的推广图（class=poster-ad，素材域名 pgdt.gtimg.cn）
      var items = document.querySelectorAll('.focus-list__item');
      for (var i = 0; i < items.length; i++) {
        var it = items[i];
        if (it.querySelector('img.poster-ad') || /pgdt\.gtimg\.cn/.test(it.innerHTML)) {
          if (it.parentNode) it.parentNode.removeChild(it);
        }
      }
      // 优酷：横向滑动条里的广告卡（角标可能是 tag_ad_，也可能只是文字“广告”），
      // 连外层槽位一起移除，避免轮播里留下空白格
      var slots = document.querySelectorAll('[class*="bullet_wrap_"]');
      for (var j = 0; j < slots.length; j++) {
        var slot = slots[j];
        var hit = slot.querySelector('[class*="tag_ad_"]');
        if (!hit) {
          var marks = slot.querySelectorAll('span,div,em,i,b');
          for (var k = 0; k < marks.length; k++) {
            if (marks[k].childElementCount <= 1 && (marks[k].textContent || '').trim() === '广告') {
              hit = marks[k];
              break;
            }
          }
        }
        if (hit && slot.parentNode) slot.parentNode.removeChild(slot);
      }
    }

    // 开屏/弹层广告：出现倒计时文字即视为广告覆盖层，向上找到广告容器隐藏。
    // 只藏最内层广告容器（display:none 让下面的页面内容立刻露出来），
    // 不能提前用 CSS 藏，否则芒果TV的轮播初始化会被卡住。
    function adHideSplash() {
      var all = document.querySelectorAll('body *');
      for (var i = 0; i < all.length; i++) {
        var el = all[i];
        if (el.childElementCount > 6) continue;
        if ((el.textContent || '').indexOf('广告倒计时') < 0) continue;
        var root = el, found = null;
        for (var d = 0; d < 8 && root.parentElement; d++) {
          root = root.parentElement;
          var c = adCls(root) + ' ' + (root.getAttribute('data-track-id') || '') +
            ' ' + (root.getAttribute('data-ai-entity') || '');
          if (/mgad__screen(\s|$)|adScreen|focus-home-ad|(^|\s)ad(\s|$)|广告/i.test(c)) {
            found = root;
            break;
          }
        }
        if (!found) {
          // 兜底：覆盖视口较大、绝对/固定定位的祖先
          root = el;
          for (var k = 0; k < 6 && root.parentElement; k++) {
            root = root.parentElement;
            var r = root.getBoundingClientRect();
            var pos = '';
            try { pos = getComputedStyle(root).position; } catch (e) {}
            if ((pos === 'fixed' || pos === 'absolute') && r.width > innerWidth * 0.5 && r.height > innerHeight * 0.3) {
              found = root;
              break;
            }
          }
        }
        if (found) adHide(found);
      }
    }

    // 可跳过广告：自动点击“跳过广告/关闭广告/跳过片头”等按钮
    var SKIP_TEXT = /^(跳过广告|关闭广告|跳过片头|跳过|关闭|skip ad|skip)$/i;
    function adText(el, pseudo) {
      var s = '';
      try { s = pseudo ? getComputedStyle(el, '::before').content : (el.textContent || ''); } catch (e) {}
      s = (s || '').replace(/^["']|["']$/g, '').trim();
      return s;
    }
    function adClickSkips() {
      var els = document.querySelectorAll('a,span,div,button,i,em');
      for (var i = 0; i < els.length; i++) {
        var el = els[i];
        if (el.__vbAdClicked || el.childElementCount > 0) continue;
        var t = adText(el, false);
        var pt = adText(el, true);
        var word = SKIP_TEXT.test(t) ? t : (SKIP_TEXT.test(pt) ? pt : '');
        if (!word) continue;
        var ok = /广告|skip/i.test(word);
        var p = el;
        for (var d = 0; d < 5 && p && !ok; d++, p = p.parentElement) {
          if (/(^|[\s_-])(ad|ads|advert|skip|close)([\s_-]|$)/i.test(adCls(p))) ok = true;
          var ptxt = p.textContent || '';
          if (ptxt.indexOf('广告') >= 0 && ptxt.length < 60) ok = true;
        }
        if (!ok || !adVisible(el)) continue;
        el.__vbAdClicked = true;
        try { el.click(); } catch (e) {}
      }
    }

    function adRun() {
      try {
        adInjectCss();
        adHideFeeds();
        adRemoveCarouselAds();
        adHideSplash();
        adClickSkips();
      } catch (e) {}
    }

    adInjectCss();
    adRun();
    if (document.readyState === 'loading') {
      document.addEventListener('DOMContentLoaded', adRun);
    }
    // 开屏广告通常 1~3 秒内出现，前 20 秒每 500ms 检查一次
    var ticks = 0;
    var adFast = setInterval(function () {
      adRun();
      if (++ticks >= 40) clearInterval(adFast);
    }, 500);
    // 之后每 3 秒兜底（信息流滚动加载、前贴片跳过按钮稍后出现）
    setInterval(adRun, 3000);
    try {
      var adPending = false;
      var adObserver = new MutationObserver(function (muts) {
        // 弹幕/播放器内部的高频 DOM 变化不触发全量扫描
        for (var i = 0; i < muts.length; i++) {
          var t = muts[i].target;
          if (t && t.closest && t.closest('video,[class*="danmu"],[class*="barrage"],[class*="bullet"],[class*="subtitle"],[class*="player"]')) return;
        }
        if (adPending) return;
        adPending = true;
        setTimeout(function () { adPending = false; adRun(); }, 300);
      });
      if (document.documentElement) {
        adObserver.observe(document.documentElement, { childList: true, subtree: true });
      } else {
        document.addEventListener('DOMContentLoaded', function () {
          adObserver.observe(document.documentElement, { childList: true, subtree: true });
        });
      }
    } catch (e) {}
  }
  try { vbAdStart(); } catch (e) {}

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
    var el = t && t.closest ? t.closest('.card[data-site]') : null;
    if (el) preconnectSite(el.getAttribute('data-site'));
  }, true);

  document.addEventListener('keydown', function (e) {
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
        // 等所有 WebView 建好再显示，避免启动时白底闪烁
        .with_visible(false)
        .build(&event_loop)?;

    #[cfg(windows)]
    set_window_icon(&window);
    #[cfg(windows)]
    set_dark_window_background(&window);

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
    let menu_proxy = event_loop.create_proxy();

    let size = window.inner_size();
    let scale = window.scale_factor();
    let w = size.width as f64 / scale;
    let h = size.height as f64 / scale;

    let mut context = WebContext::new(Some(profile_dir()));

    // 图标：先用本地缓存渲染，后台线程启动后异步刷新（有变化会回推界面）
    let mut icons = icons::load_all();
    let mut settings = load_settings();
    let init_script = INIT_SCRIPT
        .replace("__VB_VERSION__", update::VERSION)
        .replace("__VB_ICON_MAP__", &icons::json(&icons))
        .replace("__VB_TILE__", &TILE_SIZE.to_string())
        .replace("__VB_ICON__", &TILE_ICON.to_string())
        .replace("__VB_ADBLOCK__", if settings.adblock { "true" } else { "false" });

    let active = Arc::new(AtomicU8::new(WEBVIEW_MAIN));
    let last_site = load_last_site();
    let last_url = load_last_url();
    let start_target = match settings.startup {
        StartupMode::Home => None,
        StartupMode::LastSite => last_site.clone(),
        StartupMode::LastVideo => last_url.clone().or_else(|| last_site.clone()),
    };
    // 深色默认背景，避免 WebView2 surface 在首帧前闪白
    const DARK_BG: (u8, u8, u8, u8) = (15, 19, 27, 255);
    let content_builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_background_color(DARK_BG);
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
                } else if let Some(v) = msg.strip_prefix("settings:adblock:") {
                    let _ = content_proxy.send_event(UserEvent::SetAdblock(v == "1"));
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

    // 左侧菜单：先于 bar 创建，保证标题栏叠在它上面
    let menu = WebViewBuilder::new_with_web_context(&mut context)
        .with_background_color(DARK_BG)
        .with_html(
            MENU_HTML
                .replace("__VB_MENU_ICON_MAP__", &icons::json(&icons))
                .replace("__VB_VERSION__", update::VERSION)
                .replace("__VB_TILE__", &TILE_SIZE.to_string())
                .replace("__VB_ICON__", &TILE_ICON.to_string())
                .replace(
                    "__VB_COMPACT__",
                    if settings.compact { "compact" } else { "" },
                ),
        )
        .with_bounds(rect(0.0, BAR_HEIGHT, menu_width(settings.compact), h - BAR_HEIGHT))
        .with_visible(false)
        .with_focused(false)
        .with_ipc_handler(move |req| {
            let msg = req.body().trim().to_string();
            if let Some(url) = msg.strip_prefix("nav:") {
                let _ = menu_proxy.send_event(UserEvent::Navigate(url.to_string()));
            } else if msg == "home" {
                let _ = menu_proxy.send_event(UserEvent::Home);
            } else if msg == "settings:open" {
                let _ = menu_proxy.send_event(UserEvent::OpenSettings);
            } else if msg == "update:check" {
                let _ = menu_proxy.send_event(UserEvent::CheckUpdate);
            } else if msg == "menu:enter" {
                let _ = menu_proxy.send_event(UserEvent::MenuEnter);
            } else if msg == "menu:leave" {
                let _ = menu_proxy.send_event(UserEvent::MenuLeave);
            } else if msg == "menu:toggle-layout" {
                let _ = menu_proxy.send_event(UserEvent::MenuToggleLayout);
            }
        })
        .with_additional_browser_args(browser_args.clone())
        .build_as_child(&window)?;

    let bar = WebViewBuilder::new_with_web_context(&mut context)
        .with_background_color(DARK_BG)
        .with_html(BAR_HTML.replace(
            "__VB_MENU_W__",
            &menu_width(settings.compact).to_string(),
        ))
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
                "menu:hover" => Some(UserEvent::MenuHover),
                "menu:click" => Some(UserEvent::MenuClick),
                "menu:zone" => Some(UserEvent::MenuZone),
                "menu:zone-leave" => Some(UserEvent::MenuZoneLeave),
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
            .with_background_color(DARK_BG)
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
                    } else if let Some(v) = msg.strip_prefix("settings:adblock:") {
                        let _ = content_proxy.send_event(UserEvent::SetAdblock(v == "1"));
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
    let mut compact = settings.compact;
    // 上次是点击固定的占位菜单：启动时直接按占位状态打开
    let mut menu_present = if settings.docked {
        MenuPresent::Docked
    } else {
        MenuPresent::Hidden
    };
    let mut menu_click_mode = settings.docked;
    let mut menu_in_bar = false;
    let mut menu_in_menu = false;
    let hide_proxy = event_loop.create_proxy();

    apply_mode(
        &window,
        &content,
        &bar,
        &menu,
        immersive_pref,
        &mut bar_shown,
        compact,
        menu_present != MenuPresent::Hidden,
        menu_present == MenuPresent::Docked,
    );
    if menu_present != MenuPresent::Hidden {
        menu_set_active_site(&menu, &content.url().unwrap_or_default());
    }
    update_max_button(&bar, window.is_maximized());
    window.set_visible(true);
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
                        &menu,
                        immersive_pref || site_fs,
                        bar_shown,
                        compact,
                        menu_present != MenuPresent::Hidden,
                        menu_present == MenuPresent::Docked,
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
                                &menu,
                                immersive_pref || site_fs,
                                bar_shown,
                                compact,
                                menu_present != MenuPresent::Hidden,
                                menu_present == MenuPresent::Docked,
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
                    menu_set_active_site(&menu, &url);
                    if menu_present == MenuPresent::Hover {
                        menu_present = MenuPresent::Hidden;
                        update_bounds(
                            &window,
                            &content,
                            &bar,
                            &menu,
                            immersive_pref || site_fs,
                            bar_shown,
                            compact,
                            false,
                            false,
                        );
                    }
                }
                UserEvent::Home => {
                    let _ = content.load_html(&launcher_html(&icons));
                    let _ = content.focus();
                    menu_set_active_site(&menu, "");
                    if menu_present == MenuPresent::Hover {
                        menu_present = MenuPresent::Hidden;
                        update_bounds(
                            &window,
                            &content,
                            &bar,
                            &menu,
                            immersive_pref || site_fs,
                            bar_shown,
                            compact,
                            false,
                            false,
                        );
                    }
                }
                UserEvent::Fullscreen(on) => {
                    site_fs = on;
                    apply_mode(
                        &window,
                        &content,
                        &bar,
                        &menu,
                        immersive_pref || site_fs,
                        &mut bar_shown,
                        compact,
                        menu_present != MenuPresent::Hidden,
                        menu_present == MenuPresent::Docked,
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
                        &menu,
                        immersive_pref,
                        &mut bar_shown,
                        compact,
                        menu_present != MenuPresent::Hidden,
                        menu_present == MenuPresent::Docked,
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
                        apply_mode(
                            &window,
                            &content,
                            &bar,
                            &menu,
                            false,
                            &mut bar_shown,
                            compact,
                            menu_present != MenuPresent::Hidden,
                            menu_present == MenuPresent::Docked,
                        );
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
                            // 只有真正拖动超过阈值才还原；单击标题栏保持最大化
                            let (x, y, w, h) = restore_rect(&window);
                            #[cfg(windows)]
                            drag_restore_impl(&window, (x, y, w, h));
                            #[cfg(not(windows))]
                            {
                                window.set_maximized(false);
                                update_max_button(&bar, false);
                            }
                        } else {
                            #[cfg(windows)]
                            drag_window_impl(&window, 0);
                            #[cfg(not(windows))]
                            let _ = window.drag_window();
                        }
                    }
                }
                UserEvent::MenuHover => {
                    // 点击模式未解除时，悬停一律不生效
                    if !menu_click_mode && menu_present == MenuPresent::Hidden {
                        menu_present = MenuPresent::Hover;
                        menu_in_bar = true;
                        menu_in_menu = false;
                        if settings.docked {
                            settings.docked = false;
                            save_settings(&settings);
                        }
                        update_bounds(
                            &window,
                            &content,
                            &bar,
                            &menu,
                            immersive_pref || site_fs,
                            bar_shown,
                            compact,
                            true,
                            false,
                        );
                        menu_set_active_site(&menu, &content.url().unwrap_or_default());
                        let _ = content.focus();
                    }
                }
                UserEvent::MenuClick => {
                    if menu_present == MenuPresent::Docked {
                        menu_present = MenuPresent::Hidden;
                        menu_click_mode = false;
                    } else {
                        menu_present = MenuPresent::Docked;
                        menu_click_mode = true;
                    }
                    menu_in_bar = true;
                    settings.docked = menu_present == MenuPresent::Docked;
                    save_settings(&settings);
                    update_bounds(
                        &window,
                        &content,
                        &bar,
                        &menu,
                        immersive_pref || site_fs,
                        bar_shown,
                        compact,
                        menu_present != MenuPresent::Hidden,
                        menu_present == MenuPresent::Docked,
                    );
                    menu_set_active_site(&menu, &content.url().unwrap_or_default());
                }
                UserEvent::MenuZone => {
                    menu_in_bar = true;
                }
                UserEvent::MenuZoneLeave => {
                    menu_in_bar = false;
                    let p = hide_proxy.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(220));
                        let _ = p.send_event(UserEvent::MenuHideIdle);
                    });
                }
                UserEvent::MenuEnter => {
                    menu_in_menu = true;
                }
                UserEvent::MenuLeave => {
                    menu_in_menu = false;
                    let p = hide_proxy.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(220));
                        let _ = p.send_event(UserEvent::MenuHideIdle);
                    });
                }
                UserEvent::MenuHideIdle => {
                    if menu_present == MenuPresent::Hover
                        && !menu_click_mode
                        && !menu_in_bar
                        && !menu_in_menu
                    {
                        menu_present = MenuPresent::Hidden;
                        update_bounds(
                            &window,
                            &content,
                            &bar,
                            &menu,
                            immersive_pref || site_fs,
                            bar_shown,
                            compact,
                            false,
                            false,
                        );
                    }
                }
                UserEvent::MenuToggleLayout => {
                    compact = !compact;
                    settings.compact = compact;
                    save_settings(&settings);
                    let _ = menu.evaluate_script(&format!(
                        "window.__vbSetCompact&&window.__vbSetCompact({})",
                        compact
                    ));
                    let _ = bar.evaluate_script(&format!(
                        "window.__vbSetMenuWidth&&window.__vbSetMenuWidth({})",
                        menu_width(compact)
                    ));
                    update_bounds(
                        &window,
                        &content,
                        &bar,
                        &menu,
                        immersive_pref || site_fs,
                        bar_shown,
                        compact,
                        menu_present != MenuPresent::Hidden,
                        menu_present == MenuPresent::Docked,
                    );
                }
                UserEvent::BarShow => {
                    show_bar(
                        &window,
                        &content,
                        &bar,
                        &menu,
                        immersive_pref || site_fs,
                        &mut bar_shown,
                        compact,
                        menu_present != MenuPresent::Hidden,
                        menu_present == MenuPresent::Docked,
                    );
                }
                UserEvent::BarHide => {
                    hide_bar(
                        &window,
                        &content,
                        &bar,
                        &menu,
                        immersive_pref || site_fs,
                        &mut bar_shown,
                        compact,
                        menu_present != MenuPresent::Hidden,
                        menu_present == MenuPresent::Docked,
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
                }
                UserEvent::CheckUpdate => {
                    // 已在检查时不会再发 UpdateReady，立即收回转圈，避免动画常驻
                    if !update::start_check(update_proxy.clone(), true) {
                        let _ = menu.evaluate_script(
                            "window.__vbUpdateDone&&window.__vbUpdateDone()",
                        );
                    }
                }
                UserEvent::UpdateReady(res) => {
                    // 先收起更新文字后的转圈，再根据结果显示提示
                    let _ = menu.evaluate_script(
                        "window.__vbUpdateDone&&window.__vbUpdateDone()",
                    );
                    // 用户确认升级并成功启动助手后退出主程序，让安装器接管
                    if update::handle_result(res) {
                        *control_flow = ControlFlow::Exit;
                    }
                }
                UserEvent::IconsUpdated(map) => {
                    icons = map;
                    push_icons(&content, &icons);
                    push_menu_icons(&menu, &icons);
                }
                UserEvent::OpenSettings => {
                    let _ = content.load_html(&settings_html(&settings));
                    let _ = content.focus();
                    menu_set_active_site(&menu, "");
                    if menu_present == MenuPresent::Hover {
                        menu_present = MenuPresent::Hidden;
                        update_bounds(
                            &window,
                            &content,
                            &bar,
                            &menu,
                            immersive_pref || site_fs,
                            bar_shown,
                            compact,
                            false,
                            false,
                        );
                    }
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
                UserEvent::SetAdblock(on) => {
                    settings.adblock = on;
                    save_settings(&settings);
                }
            },
            _ => {}
        }
    });
}
