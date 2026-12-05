//! 下载、安装包校验、进度窗口与“重启助手”模式。
//! 助手是一个复制到临时目录的自身副本：等主进程退出后提权运行安装包，
//! 安装完成再用普通权限拉起新版（Inno 从提权进程启动时拿不到原始用户令牌）。

#![allow(unsafe_op_in_unsafe_fn)]

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::config::update_dir;
use crate::net::{self, GetOptions, ProxyMode};
use crate::util::wide;

use super::sha256::Sha256;
use super::{MAX_INSTALLER, UpdateInfo, github_host_ok, log, msg_err};

const WM_PROGRESS: u32 = WM_APP + 2;
const WM_PROGRESS_DONE: u32 = WM_APP + 3;

/// 在独立线程创建进度窗口并跑自己的消息循环，主线程（tao 事件循环）阻塞等待结果。
/// 这样不会在 tao 的 GetMessage/DispatchMessage 里嵌套处理窗口消息。
pub(super) fn download_with_progress(info: &UpdateInfo) -> Option<PathBuf> {
    let info = info.clone();
    let (tx, rx) = std::sync::mpsc::channel::<Option<Result<PathBuf, String>>>();
    std::thread::spawn(move || {
        unsafe {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_PROGRESS_CLASS,
            };
            InitCommonControlsEx(&icc);
        }
        PROG_CANCEL.store(false, Ordering::SeqCst);
        PROG_DONE.store(false, Ordering::SeqCst);
        *PROG_RESULT.lock().unwrap_or_else(|e| e.into_inner()) = None;

        let hwnd = unsafe { create_progress(&info.version) };
        if hwnd.is_null() {
            let _ = tx.send(None);
            return;
        }

        let h = hwnd as usize;
        let info2 = info.clone();
        std::thread::spawn(move || {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                download_installer(&info2, &mut |got, total| {
                    let pct = got
                        .saturating_mul(100)
                        .checked_div(total)
                        .unwrap_or(0)
                        .min(100);
                    unsafe {
                        PostMessageW(h as HWND, WM_PROGRESS, pct as usize, 0);
                    }
                })
            }))
            .unwrap_or_else(|_| Err("下载过程异常".into()));
            *PROG_RESULT.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
            PROG_DONE.store(true, Ordering::SeqCst);
            unsafe {
                PostMessageW(h as HWND, WM_PROGRESS_DONE, 0, 0);
            }
        });

        let mut msg: MSG = unsafe { std::mem::zeroed() };
        loop {
            let r = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
            if r <= 0 {
                break;
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if PROG_DONE.load(Ordering::SeqCst) {
                break;
            }
        }
        unsafe {
            DestroyWindow(hwnd);
        }
        let res = PROG_RESULT.lock().unwrap_or_else(|e| e.into_inner()).take();
        let _ = tx.send(res);
    });

    match rx.recv() {
        Ok(Some(Ok(p))) => Some(p),
        Ok(Some(Err(e))) if e == "已取消" => None,
        Ok(Some(Err(e))) => {
            unsafe {
                msg_err(&format!("下载更新失败：{}", e));
            }
            None
        }
        _ => None,
    }
}

pub(super) fn download_installer(
    info: &UpdateInfo,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf, String> {
    let dir = update_dir()?;
    let final_path = dir.join(format!("VideoBox-Setup-{}.exe", info.version));
    let part = dir.join("VideoBox-Setup.part");
    let _ = fs::remove_file(&part);

    let mut file = File::create(&part).map_err(|e| format!("无法创建临时文件: {e}"))?;
    let mut hash = Sha256::new()?;
    let mut got: u64 = 0;

    let mut opts = GetOptions::new(MAX_INSTALLER as usize);
    opts.proxy = ProxyMode::System;
    opts.final_host_ok = Some(github_host_ok);
    let res = net::get(&info.url, &opts, &mut |chunk| {
        if PROG_CANCEL.load(Ordering::SeqCst) {
            return Err("已取消".into());
        }
        got += chunk.len() as u64;
        file.write_all(chunk)
            .map_err(|e| format!("写入失败: {e}"))?;
        hash.update(chunk)?;
        progress(got, info.size);
        Ok(())
    });

    let _ = file.flush();
    drop(file);
    if let Err(e) = res {
        let _ = fs::remove_file(&part);
        return Err(e);
    }
    if got != info.size {
        let _ = fs::remove_file(&part);
        return Err(format!(
            "大小不符：收到 {} 字节，清单为 {} 字节",
            got, info.size
        ));
    }
    let digest = hash.finish()?;
    if digest != info.sha256 {
        let _ = fs::remove_file(&part);
        return Err("SHA-256 校验失败，安装包可能已损坏".into());
    }
    let _ = fs::remove_file(&final_path);
    fs::rename(&part, &final_path).map_err(|e| format!("保存安装包失败: {e}"))?;
    Ok(final_path)
}

// ---------------------------------------------------------------- 应用更新（主进程）

pub(super) fn apply_update(installer: &Path) -> bool {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            unsafe {
                msg_err(&format!("无法定位当前程序：{}", e));
            }
            return false;
        }
    };
    let dir = match update_dir() {
        Ok(d) => d,
        Err(e) => {
            unsafe {
                msg_err(&e);
            }
            return false;
        }
    };
    let helper = dir.join(format!("videobox-helper-{}.exe", std::process::id()));
    if let Err(e) = fs::copy(&exe, &helper) {
        unsafe {
            msg_err(&format!("无法创建更新助手：{}", e));
        }
        return false;
    }

    let mut cmd = std::process::Command::new(&helper);
    cmd.arg("--apply-update")
        .arg(installer)
        .arg(&exe)
        .arg(std::process::id().to_string());
    match cmd.spawn() {
        Ok(_) => {
            log("主进程退出，等待助手安装");
            true
        }
        Err(e) => {
            unsafe {
                msg_err(&format!("无法启动更新助手：{}", e));
            }
            false
        }
    }
}

// ---------------------------------------------------------------- 重启助手模式

pub fn helper_main(args: &[String]) -> ! {
    let code = run_helper(args);
    std::process::exit(code);
}

fn run_helper(a: &[String]) -> i32 {
    if a.len() < 3 {
        return 2;
    }
    let installer = PathBuf::from(&a[0]);
    let app = PathBuf::from(&a[1]);
    let pid: u32 = a[2].parse().unwrap_or(0);
    log(&format!(
        "helper start: pid={pid} installer={} app={}",
        installer.display(),
        app.display()
    ));

    if pid != 0 {
        unsafe { wait_pid(pid, 60_000) };
    }

    const PARAMS: &str = "/SILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS";
    match unsafe { shell_exec_runas(&installer, PARAMS) } {
        Ok(code) => {
            log(&format!("installer exit code = {code}"));
            if code == 0 {
                let _ = fs::remove_file(&installer);
            }
            launch(&app);
            if code == 0 { 0 } else { 1 }
        }
        Err(e) => {
            log(&format!("installer launch failed: {e}"));
            unsafe {
                msg_err(&format!("更新未能开始：{}\n\n程序将继续使用当前版本。", e));
            }
            launch(&app);
            1
        }
    }
}

fn launch(app: &Path) {
    match std::process::Command::new(app).spawn() {
        Ok(_) => log("relaunched app"),
        Err(e) => {
            log(&format!("relaunch failed: {e}"));
            unsafe {
                msg_err(&format!("无法启动 VideoBox：{}", e));
            }
        }
    }
}

unsafe fn wait_pid(pid: u32, ms: u32) {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    let h = OpenProcess(SYNCHRONIZE, 0, pid);
    if !h.is_null() {
        WaitForSingleObject(h, ms);
        CloseHandle(h);
    }
}

unsafe fn shell_exec_runas(file: &Path, params: &str) -> Result<u32, String> {
    let verb = wide("runas");
    let file_w = wide(&file.to_string_lossy());
    let params_w = wide(params);
    let mut sei: SHELLEXECUTEINFOW = std::mem::zeroed();
    sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI;
    sei.lpVerb = verb.as_ptr();
    sei.lpFile = file_w.as_ptr();
    sei.lpParameters = params_w.as_ptr();
    sei.nShow = SW_SHOWNORMAL;

    if ShellExecuteExW(&mut sei) == 0 {
        let err = std::io::Error::last_os_error();
        let code = err.raw_os_error().unwrap_or(0) as u32;
        if code == ERROR_CANCELLED {
            return Err("用户取消了管理员授权".into());
        }
        return Err(format!("{}", err));
    }
    if sei.hProcess.is_null() {
        return Err("安装程序没有返回进程句柄".into());
    }
    WaitForSingleObject(sei.hProcess, 10 * 60 * 1000);
    let mut code: u32 = 1;
    GetExitCodeProcess(sei.hProcess, &mut code);
    CloseHandle(sei.hProcess);
    Ok(code)
}

// ---------------------------------------------------------------- 下载进度窗口

const PCLS: &str = "VideoBoxUpdateProgress";
static PROG_CANCEL: AtomicBool = AtomicBool::new(false);
static PROG_DONE: AtomicBool = AtomicBool::new(false);
static PROG_RESULT: Mutex<Option<Result<PathBuf, String>>> = Mutex::new(None);
static mut PROG_TEXT: HWND = null_mut();
static mut PROG_BAR: HWND = null_mut();
static mut PROG_FONT: HFONT = null_mut();

unsafe fn create_progress(version: &str) -> HWND {
    let hinst = GetModuleHandleW(null_mut());
    let cls = wide(PCLS);
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(prog_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: null_mut(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: (COLOR_WINDOW + 1) as usize as HBRUSH,
        lpszMenuName: std::ptr::null(),
        lpszClassName: cls.as_ptr(),
    };
    RegisterClassW(&wc); // 已注册时失败，忽略

    let dpi = GetDpiForSystem().max(96);
    let sc = |v: i32| ((v * dpi as i32) + 48) / 96;
    let w = sc(470);
    let h = sc(176);
    let mut wa: RECT = std::mem::zeroed();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut _ as *mut _, 0);
    let x = wa.left + (wa.right - wa.left - w) / 2;
    let y = wa.top + (wa.bottom - wa.top - h) / 2;

    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST,
        cls.as_ptr(),
        wide("VideoBox 更新").as_ptr(),
        WS_POPUP | WS_CAPTION | WS_SYSMENU,
        x,
        y,
        w,
        h,
        null_mut(),
        null_mut(),
        hinst,
        null_mut(),
    );
    if hwnd.is_null() {
        return hwnd;
    }

    let face = wide("Microsoft YaHei UI");
    PROG_FONT = CreateFontW(
        -sc(14),
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_TT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        ANTIALIASED_QUALITY as u32,
        (DEFAULT_PITCH | FF_DONTCARE) as u32,
        face.as_ptr(),
    );

    let text = wide(&format!("正在下载新版本 {}…", version));
    PROG_TEXT = CreateWindowExW(
        0,
        wide("STATIC").as_ptr(),
        text.as_ptr(),
        WS_CHILD | WS_VISIBLE,
        sc(20),
        sc(20),
        w - sc(40),
        sc(24),
        hwnd,
        null_mut(),
        hinst,
        null_mut(),
    );
    PROG_BAR = CreateWindowExW(
        0,
        PROGRESS_CLASS,
        std::ptr::null(),
        WS_CHILD | WS_VISIBLE,
        sc(20),
        sc(54),
        w - sc(40),
        sc(20),
        hwnd,
        null_mut(),
        hinst,
        null_mut(),
    );
    let btn = CreateWindowExW(
        0,
        wide("BUTTON").as_ptr(),
        wide("取消").as_ptr(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
        w - sc(110),
        sc(96),
        sc(90),
        sc(30),
        hwnd,
        1usize as HMENU,
        hinst,
        null_mut(),
    );
    if !PROG_FONT.is_null() {
        SendMessageW(PROG_TEXT, WM_SETFONT, PROG_FONT as usize, 1);
        SendMessageW(btn, WM_SETFONT, PROG_FONT as usize, 1);
    }

    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
    hwnd
}

unsafe extern "system" fn prog_wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            if (w & 0xFFFF) == 1 {
                PROG_CANCEL.store(true, Ordering::SeqCst);
                let t = wide("正在取消…");
                SetWindowTextW(PROG_TEXT, t.as_ptr());
            }
            0
        }
        WM_CLOSE => {
            PROG_CANCEL.store(true, Ordering::SeqCst);
            0
        }
        WM_PROGRESS => {
            let pct = w as i32;
            SendMessageW(PROG_BAR, PBM_SETPOS, pct.max(0) as usize, 0);
            let t = wide(&format!("正在下载新版本… {}%", pct));
            SetWindowTextW(PROG_TEXT, t.as_ptr());
            0
        }
        WM_DESTROY => {
            if !PROG_FONT.is_null() {
                DeleteObject(PROG_FONT as _);
                PROG_FONT = null_mut();
            }
            PROG_TEXT = null_mut();
            PROG_BAR = null_mut();
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}
