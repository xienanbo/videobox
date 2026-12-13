//! Windows 平台层：窗口拖动/最大化、单实例、图标、WebView2 请求过滤与全屏事件。
//!
//! 所有 `unsafe` Win32 细节集中在这里，`app` 只调用语义化的函数。

use tao::platform::windows::WindowExtWindows;
use tao::window::Window;
use wry::{WebView, WebViewExtWindows};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, POINT, RECT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    CloseWindow, FindWindowW, GetCursorPos, GetSystemMetrics, GetWindowPlacement, GetWindowRect,
    ICON_BIG, ICON_SMALL, LoadIconW, MB_ICONINFORMATION, MB_OK, MessageBoxW, SM_CXDRAG, SM_CYDRAG,
    SW_RESTORE, SW_SHOWMAXIMIZED, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    SendMessageW, SetForegroundWindow, SetWindowPlacement, SetWindowPos, ShowWindow,
    WINDOWPLACEMENT, WM_SETICON,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows_sys::Win32::Graphics::Gdi::CreateSolidBrush;
use windows_sys::Win32::UI::WindowsAndMessaging::{GCLP_HBRBACKGROUND, SetClassLongPtrW};

use std::path::PathBuf;

use tao::event_loop::EventLoopProxy;

use crate::app::UserEvent;
use crate::ipc::Source;

pub fn restore_rect(window: &Window) -> (i32, i32, i32, i32) {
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

pub fn set_window_placement(window: &Window, maximized: bool, rect: Option<(i32, i32, i32, i32)>) {
    let hwnd = HWND(window.hwnd() as _);
    let mut placement = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..WINDOWPLACEMENT::default()
    };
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

pub fn drag_window(window: &Window, delay_ms: u64) {
    let hwnd = window.hwnd();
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
pub fn drag_restore(window: &Window, restore: (i32, i32, i32, i32)) {
    let hwnd = window.hwnd();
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

        let mut placement = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..WINDOWPLACEMENT::default()
        };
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
            && (rect.left != nx
                || rect.top != ny
                || rect.right - rect.left != w
                || rect.bottom - rect.top != h)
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

pub fn minimize(window: &Window) {
    unsafe {
        let _ = CloseWindow(HWND(window.hwnd() as _));
    }
}

pub fn set_window_icon(window: &Window) {
    #[allow(clippy::manual_dangling_ptr)] // MAKEINTRESOURCE(1)，不是普通指针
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
pub fn set_dark_window_background(window: &Window) {
    unsafe {
        let brush = CreateSolidBrush(0x001b130f);
        if !brush.is_null() {
            let _ = SetClassLongPtrW(window.hwnd() as _, GCLP_HBRBACKGROUND, brush as isize);
        }
    }
}

pub fn ensure_single_instance() {
    // 调试时通过 CDP 端口区分实例，便于在本机同时跑开发版和已安装版。
    let dev_port = crate::config::cdp_port();
    let mutex_name = match &dev_port {
        Some(port) => format!("VideoBox_SingleInstance_dev_{port}"),
        None => "VideoBox_SingleInstance".to_string(),
    };
    unsafe {
        // 带调试口启动时，若正式实例正占着同一个 WebView2 profile，开发版会启动失败；
        // 提前提示并退出，避免用户看到窗口闪退。
        if dev_port.is_some() && using_default_profile() && normal_instance_running() {
            let _ = MessageBoxW(
                None,
                &HSTRING::from(
                    "请先退出正在运行的 VideoBox，再使用 --cdp 启动调试模式。\n\nWebView2 的 profile 同一时间只能被一个进程使用。",
                ),
                &HSTRING::from("VideoBox"),
                MB_OK | MB_ICONINFORMATION,
            );
            std::process::exit(1);
        }

        // Raw HANDLE is Copy and not dropped; it stays valid for the process lifetime.
        let _ = CreateMutexW(None, false, &HSTRING::from(mutex_name));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if dev_port.is_none()
                && let Ok(hwnd) = FindWindowW(None, &HSTRING::from("VideoBox"))
                && !hwnd.is_invalid()
            {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
            std::process::exit(0);
        }
    }
}

/// 当前进程是否使用默认用户 profile（而不是调试时自定义的 LOCALAPPDATA）。
fn using_default_profile() -> bool {
    let current = crate::config::profile_dir();
    let Some(user) = std::env::var_os("USERPROFILE") else {
        return true;
    };
    let default = PathBuf::from(user)
        .join("AppData")
        .join("Local")
        .join("VideoBox")
        .join("profile");
    current
        .to_string_lossy()
        .eq_ignore_ascii_case(&default.to_string_lossy())
}

/// 正式实例（不带调试口）是否正在运行。
fn normal_instance_running() -> bool {
    unsafe {
        match OpenMutexW(
            SYNCHRONIZATION_SYNCHRONIZE,
            false,
            &HSTRING::from("VideoBox_SingleInstance"),
        ) {
            Ok(handle) => {
                let _ = CloseHandle(handle);
                true
            }
            Err(_) => false,
        }
    }
}

const BLOCKED_HOSTS: &[&str] = &[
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

pub fn install_blocker(webview: &WebView) {
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
    use webview2_com::{WebResourceRequestedEventHandler, take_pwstr};

    let core = webview.webview();
    let env = webview.environment();

    unsafe {
        let _ = core.AddWebResourceRequestedFilter(
            &HSTRING::from("*"),
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
        );
    }

    let mut token = Default::default();
    let handler = WebResourceRequestedEventHandler::create(Box::new(move |_sender, args| unsafe {
        let Some(args) = args else { return Ok(()) };
        let request = args.Request()?;
        let mut uri = PWSTR::null();
        request.Uri(&mut uri)?;
        let uri = take_pwstr(uri);
        let lower = uri.to_ascii_lowercase();
        if BLOCKED_HOSTS.iter().any(|host| lower.contains(host)) {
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
    }));

    unsafe {
        let _ = core.add_WebResourceRequested(&handler, &mut token);
    }
}

pub fn install_fullscreen_handler(
    webview: &WebView,
    proxy: EventLoopProxy<UserEvent>,
    source: Source,
) {
    use webview2_com::ContainsFullScreenElementChangedEventHandler;

    let core = webview.webview();
    let mut token = Default::default();
    let handler =
        ContainsFullScreenElementChangedEventHandler::create(Box::new(move |sender, _args| {
            unsafe {
                let Some(sender) = sender else { return Ok(()) };
                let mut fs = windows::core::BOOL::default();
                sender.ContainsFullScreenElement(&mut fs)?;
                let _ = proxy.send_event(UserEvent::Fullscreen {
                    source,
                    on: fs.as_bool(),
                });
            }
            Ok(())
        }));

    unsafe {
        let _ = core.add_ContainsFullScreenElementChanged(&handler, &mut token);
    }
}
