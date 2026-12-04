#![allow(unsafe_op_in_unsafe_fn)]

// 自动更新：GitHub Releases + WinHTTP + BCrypt SHA-256。
//
// 检查流程：
//   1. GET api.github.com/repos/xienanbo/videobox/releases/latest
//   2. 从 tag_name 读版本，从 assets 里找 VideoBox-Setup.exe，读 size / digest(sha256)
//   3. 版本更高 → 提示用户；确认后下载安装包、校验 SHA-256
//   4. 复制自身到 %TEMP% 作为重启助手，助手等待主进程退出后提权运行安装包，
//      安装完成再用普通权限拉起新版（Inno 从提权进程启动时拿不到原始用户令牌，
//      所以不能让安装器自己重启）。
//
// 只依赖 WinHTTP / BCrypt / shell32 / comctl32，都是系统组件。
// 结果通过 tao 的 EventLoopProxy 送回主线程（UserEvent::UpdateReady）。

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::Security::Cryptography::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use tao::event_loop::EventLoopProxy;

use crate::UserEvent;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const WM_PROGRESS: u32 = WM_APP + 2;
const WM_PROGRESS_DONE: u32 = WM_APP + 3;

const TITLE: &str = "VideoBox 更新";
const DEFAULT_API: &str = "https://api.github.com/repos/xienanbo/videobox/releases/latest";
const PREFERRED_ASSET: &str = "VideoBox-Setup.exe";
const MAX_JSON: usize = 4 * 1024 * 1024;
const MAX_INSTALLER: u64 = 64 * 1024 * 1024;
const STARTUP_DELAY: Duration = Duration::from_secs(3);

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

pub enum CheckResult {
    UpToDate { current: String, manual: bool },
    Available { info: UpdateInfo, manual: bool },
    Skipped { manual: bool },
    Error { msg: String, manual: bool },
}

static CHECKING: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------- 入口

pub fn start_startup_check(proxy: EventLoopProxy<UserEvent>) {
    cleanup_stale();
    std::thread::spawn(move || {
        std::thread::sleep(STARTUP_DELAY);
        if CHECKING.swap(true, Ordering::SeqCst) {
            return;
        }
        let res = check(false);
        CHECKING.store(false, Ordering::SeqCst);
        let _ = proxy.send_event(UserEvent::UpdateReady(res));
    });
}

/// 返回 false 表示已有一轮检查在进行（不会再有 UpdateReady 送到）。
pub fn start_check(proxy: EventLoopProxy<UserEvent>, manual: bool) -> bool {
    if CHECKING.swap(true, Ordering::SeqCst) {
        if manual {
            unsafe { msg_box("正在检查更新，请稍候…"); }
        }
        return false;
    }
    std::thread::spawn(move || {
        let res = check(manual);
        CHECKING.store(false, Ordering::SeqCst);
        let _ = proxy.send_event(UserEvent::UpdateReady(res));
    });
    true
}

/// 命令行诊断模式（无界面）：结果写 update.log，退出码 0=最新 3=有更新 4=失败
pub fn cli_check() -> ! {
    let msg = match check(true) {
        CheckResult::UpToDate { current, .. } => {
            log(&format!("cli check: up to date v{current}"));
            0
        }
        CheckResult::Available { info, .. } => {
            log(&format!(
                "cli check: update {} url={} size={} sha256={}",
                info.version, info.url, info.size, info.sha256
            ));
            3
        }
        CheckResult::Skipped { .. } => {
            log("cli check: skipped");
            0
        }
        CheckResult::Error { msg, .. } => {
            log(&format!("cli check: error {msg}"));
            4
        }
    };
    std::process::exit(msg);
}

/// 命令行下载诊断（无界面）：校验并下载到 %TEMP%\VideoBox\update，退出码 0=成功 5=失败
pub fn cli_download() -> ! {
    match check(true) {
        CheckResult::Available { info, .. } => match download_installer(&info, &mut |_, _| {}) {
            Ok(p) => {
                log(&format!("cli download: ok {}", p.display()));
                std::process::exit(0);
            }
            Err(e) => {
                log(&format!("cli download: error {e}"));
                std::process::exit(5);
            }
        },
        CheckResult::UpToDate { current, .. } => {
            log(&format!("cli download: up to date v{current}"));
            std::process::exit(0);
        }
        CheckResult::Skipped { .. } => {
            log("cli download: skipped");
            std::process::exit(0);
        }
        CheckResult::Error { msg, .. } => {
            log(&format!("cli download: check error {msg}"));
            std::process::exit(5);
        }
    }
}

/// 返回 true 表示已启动更新助手，主程序应退出以便安装。
pub fn handle_result(res: CheckResult) -> bool {
    match res {
        CheckResult::UpToDate { current, manual } => {
            if manual {
                unsafe { msg_box(&format!("当前已是最新版本 v{}。", current)); }
            }
            false
        }
        CheckResult::Skipped { manual } => {
            if manual {
                unsafe { msg_box("这个版本已被跳过。"); }
            }
            false
        }
        CheckResult::Error { msg, manual } => {
            if manual {
                unsafe { msg_err(&format!("检查更新失败：{}", msg)); }
            }
            false
        }
        CheckResult::Available { info, .. } => prompt(&info),
    }
}

fn prompt(info: &UpdateInfo) -> bool {
    // 两个确定性的问题：避免 MessageBox 的取消键/右上角 × 被误解为“跳过”
    let text = format!(
        "发现新版本 {}（当前 {}）。\n\n是：立即升级\n否：稍后提醒",
        info.version, VERSION
    );
    let r = unsafe {
        MessageBoxW(
            null_mut(),
            wide(&text).as_ptr(),
            wide(TITLE).as_ptr(),
            MB_YESNO | MB_ICONINFORMATION | MB_DEFBUTTON2 | MB_TOPMOST,
        )
    };
    if r == IDYES {
        if let Some(path) = download_with_progress(info) {
            return apply_update(&path);
        }
        return false;
    }

    let text2 = format!(
        "下次启动还要提醒 {} 吗？\n\n是：跳过这个版本（仍可在菜单里手动检查）\n否：下次继续提醒",
        info.version
    );
    let r2 = unsafe {
        MessageBoxW(
            null_mut(),
            wide(&text2).as_ptr(),
            wide(TITLE).as_ptr(),
            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2 | MB_TOPMOST,
        )
    };
    if r2 == IDYES {
        save_skip(&info.version);
    }
    false
}

// ---------------------------------------------------------------- 检查

fn check(manual: bool) -> CheckResult {
    let api = api_url();
    if let Err(e) = api_url_ok(&api) {
        return CheckResult::Error { msg: e, manual };
    }
    let body = match http_get_text(&api) {
        Ok(b) => b,
        Err(e) => return CheckResult::Error { msg: e, manual },
    };
    let root = match json::parse(&body) {
        Ok(v) => v,
        Err(e) => return CheckResult::Error { msg: format!("解析 GitHub 响应失败: {e}"), manual },
    };

    let tag = match root.get("tag_name").and_then(|v| v.as_str()) {
        Some(t) => t,
        None => return CheckResult::Error { msg: "响应缺少 tag_name".into(), manual },
    };
    let version = tag.trim_start_matches('v').to_string();
    let (Some(new), Some(cur)) = (parse_ver(&version), parse_ver(VERSION)) else {
        return CheckResult::Error { msg: format!("版本号格式异常: {version}"), manual };
    };
    if new <= cur {
        return CheckResult::UpToDate { current: VERSION.to_string(), manual };
    }

    let assets = root.get("assets").and_then(|v| v.as_arr()).unwrap_or(&[]);
    let asset = assets
        .iter()
        .find(|a| a.get("name").and_then(|n| n.as_str()) == Some(PREFERRED_ASSET))
        .or_else(|| {
            assets.iter().find(|a| {
                a.get("name")
                    .and_then(|n| n.as_str())
                    .map(|n| n.starts_with("VideoBox-Setup") && n.ends_with(".exe"))
                    .unwrap_or(false)
            })
        });
    let Some(asset) = asset else {
        return CheckResult::Error { msg: "Release 里找不到 VideoBox-Setup.exe".into(), manual };
    };
    let url = asset.get("browser_download_url").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let size = asset.get("size").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let digest = asset.get("digest").and_then(|v| v.as_str()).unwrap_or("");
    let sha256 = match digest.strip_prefix("sha256:").map(|s| s.to_ascii_lowercase()) {
        Some(s) if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) => s,
        _ => {
            return CheckResult::Error {
                msg: "安装包资产缺少可用的 sha256 digest（需要 GitHub 提供 digest 字段）".into(),
                manual,
            }
        }
    };
    if size <= 0.0 || size > MAX_INSTALLER as f64 {
        return CheckResult::Error { msg: "安装包大小异常".into(), manual };
    }
    if let Err(e) = asset_url_ok(&url) {
        return CheckResult::Error { msg: e, manual };
    }

    if !manual && load_skip() == version {
        return CheckResult::Skipped { manual };
    }

    CheckResult::Available {
        info: UpdateInfo {
            version,
            url,
            sha256,
            size: size as u64,
        },
        manual,
    }
}

fn api_url_ok(url: &str) -> Result<(), String> {
    let u = UrlParts::parse(url)?;
    if u.secure {
        if u.host.eq_ignore_ascii_case("api.github.com") {
            Ok(())
        } else {
            Err("更新检查地址必须是 api.github.com 或本机测试地址".into())
        }
    } else if is_loopback(&u.host) {
        Ok(())
    } else {
        Err("更新检查地址必须使用 https".into())
    }
}

fn asset_url_ok(url: &str) -> Result<(), String> {
    let u = UrlParts::parse(url)?;
    if u.secure && u.host.eq_ignore_ascii_case("github.com") {
        Ok(())
    } else if !u.secure && is_loopback(&u.host) {
        Ok(())
    } else {
        Err("安装包地址必须是 https://github.com/…".into())
    }
}

fn is_loopback(host: &str) -> bool {
    host.eq_ignore_ascii_case("127.0.0.1") || host.eq_ignore_ascii_case("localhost")
}

fn parse_ver(s: &str) -> Option<(u32, u32, u32)> {
    let mut it = s.split('.');
    let a = it.next()?.parse().ok()?;
    let b = it.next()?.parse().ok()?;
    let c = it.next()?.parse().ok()?;
    if it.next().is_some() {
        return None;
    }
    Some((a, b, c))
}

// ---------------------------------------------------------------- 下载

/// 在独立线程创建进度窗口并跑自己的消息循环，主线程（tao 事件循环）阻塞等待结果。
/// 这样不会在 tao 的 GetMessage/DispatchMessage 里嵌套处理窗口消息。
fn download_with_progress(info: &UpdateInfo) -> Option<PathBuf> {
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
                    let pct =
                        if total > 0 { (got.saturating_mul(100) / total).min(100) } else { 0 };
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
            unsafe { msg_err(&format!("下载更新失败：{}", e)); }
            None
        }
        _ => None,
    }
}

fn download_installer(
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

    let res = http_request(&info.url, false, &mut |chunk| {
        if PROG_CANCEL.load(Ordering::SeqCst) {
            return Err("已取消".into());
        }
        got += chunk.len() as u64;
        if got > MAX_INSTALLER {
            return Err("安装包超过大小上限".into());
        }
        file.write_all(chunk).map_err(|e| format!("写入失败: {e}"))?;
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
        return Err(format!("大小不符：收到 {} 字节，清单为 {} 字节", got, info.size));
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

fn apply_update(installer: &Path) -> bool {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            unsafe { msg_err(&format!("无法定位当前程序：{}", e)); }
            return false;
        }
    };
    let dir = match update_dir() {
        Ok(d) => d,
        Err(e) => {
            unsafe { msg_err(&e); }
            return false;
        }
    };
    let helper = dir.join(format!("videobox-helper-{}.exe", std::process::id()));
    if let Err(e) = fs::copy(&exe, &helper) {
        unsafe { msg_err(&format!("无法创建更新助手：{}", e)); }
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
            unsafe { msg_err(&format!("无法启动更新助手：{}", e)); }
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
            unsafe { msg_err(&format!("更新未能开始：{}\n\n程序将继续使用当前版本。", e)); }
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
            unsafe { msg_err(&format!("无法启动 VideoBox：{}", e)); }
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
        -sc(14), 0, 0, 0, 400, 0, 0, 0,
        DEFAULT_CHARSET as u32, OUT_TT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32,
        ANTIALIASED_QUALITY as u32, (DEFAULT_PITCH | FF_DONTCARE) as u32,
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

// ---------------------------------------------------------------- HTTP

struct UrlParts {
    secure: bool,
    host: String,
    port: u16,
    path: String,
}

impl UrlParts {
    fn parse(s: &str) -> Result<Self, String> {
        let (scheme, rest) = s.split_once("://").ok_or("URL 缺少协议")?;
        let secure = match scheme.to_ascii_lowercase().as_str() {
            "https" => true,
            "http" => false,
            _ => return Err("不支持的协议".into()),
        };
        let (hostport, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        if hostport.is_empty() || hostport.contains('@') {
            return Err("URL 主机名非法".into());
        }
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) => (
                h.to_string(),
                p.parse::<u16>().map_err(|_| "URL 端口非法")?,
            ),
            None => (hostport.to_string(), if secure { 443 } else { 80 }),
        };
        if host.is_empty() || host.chars().any(|c| c.is_whitespace()) {
            return Err("URL 主机名为空".into());
        }
        Ok(Self { secure, host, port, path: path.to_string() })
    }
}

struct WinHandle(*mut std::ffi::c_void);

impl Drop for WinHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0); }
        }
    }
}

fn http_get_text(url: &str) -> Result<String, String> {
    let mut buf: Vec<u8> = Vec::new();
    http_request(url, true, &mut |chunk| {
        if buf.len() + chunk.len() > MAX_JSON {
            return Err("GitHub 响应过大".into());
        }
        buf.extend_from_slice(chunk);
        Ok(())
    })?;
    String::from_utf8(buf).map_err(|_| "GitHub 响应不是 UTF-8".into())
}

// WinHTTP 的 DEFAULT_PROXY 只认 `netsh winhttp` 的机器级代理，不认 Clash 等工具
// 写在 WinINET（Internet 选项）里的代理。GitHub 的 release 资产域名直连会被重置，
// 所以这里显式读取环境变量 / WinINET 配置，作为 NAMED_PROXY 传给 WinHTTP。
fn system_proxy() -> Option<(String, String)> {
    for key in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        if let Ok(v) = std::env::var(key) {
            if let Some(p) = normalize_proxy(&v) {
                return Some((p, "127.0.0.1;localhost;<local>".into()));
            }
        }
    }
    const KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings";
    if reg_dword(HKEY_CURRENT_USER, KEY, "ProxyEnable").unwrap_or(0) != 1 {
        return None;
    }
    let p = normalize_proxy(&reg_sz(HKEY_CURRENT_USER, KEY, "ProxyServer")?)?;
    let mut bypass = String::from("127.0.0.1;localhost;<local>");
    if let Some(ov) = reg_sz(HKEY_CURRENT_USER, KEY, "ProxyOverride") {
        for item in ov.split(';') {
            let item = item.trim();
            if !item.is_empty() && !bypass.split(';').any(|b| b.eq_ignore_ascii_case(item)) {
                bypass.push(';');
                bypass.push_str(item);
            }
        }
    }
    Some((p, bypass))
}

/// 支持 `http://host:port`、`host:port`、`http=host:port;https=host:port` 等写法。
fn normalize_proxy(v: &str) -> Option<String> {
    let v = v.trim();
    if v.is_empty() {
        return None;
    }
    if v.contains('=') {
        let mut http = None;
        for part in v.split(';') {
            let mut kv = part.splitn(2, '=');
            let (k, val) = (kv.next()?.trim(), kv.next()?.trim());
            if k.eq_ignore_ascii_case("https") && !val.is_empty() {
                return Some(strip_scheme(val));
            }
            if k.eq_ignore_ascii_case("http") && !val.is_empty() {
                http = Some(strip_scheme(val));
            }
        }
        return http;
    }
    Some(strip_scheme(v))
}

fn strip_scheme(v: &str) -> String {
    v.trim().trim_end_matches('/')
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .to_string()
}

fn reg_dword(root: windows_sys::Win32::System::Registry::HKEY, sub: &str, name: &str) -> Option<u32> {
    let sub_w = wide(sub);
    let name_w = wide(name);
    let mut v: u32 = 0;
    let mut cb: u32 = 4;
    let r = unsafe {
        RegGetValueW(
            root,
            sub_w.as_ptr(),
            name_w.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut v as *mut u32 as *mut _,
            &mut cb,
        )
    };
    (r == 0).then_some(v)
}

fn reg_sz(root: windows_sys::Win32::System::Registry::HKEY, sub: &str, name: &str) -> Option<String> {
    let sub_w = wide(sub);
    let name_w = wide(name);
    let mut buf = vec![0u16; 1024];
    let mut cb: u32 = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            root,
            sub_w.as_ptr(),
            name_w.as_ptr(),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            null_mut(),
            buf.as_mut_ptr() as *mut _,
            &mut cb,
        )
    };
    if r != 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

fn http_request(
    url: &str,
    api: bool,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let u = UrlParts::parse(url)?;
    if !u.secure && !is_loopback(&u.host) {
        return Err("只允许 https 地址".into());
    }

    unsafe {
        let agent = wide(&format!("VideoBox/{}", VERSION));
        let proxy = system_proxy();
        let proxy_w = proxy.as_ref().map(|(p, _)| wide(p));
        let bypass_w = proxy.as_ref().map(|(_, b)| wide(b));
        if let Some((p, _)) = &proxy {
            log(&format!("http: using proxy {p}"));
        }
        let session = WinHttpOpen(
            agent.as_ptr(),
            if proxy.is_some() {
                WINHTTP_ACCESS_TYPE_NAMED_PROXY
            } else {
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY
            },
            proxy_w.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()),
            bypass_w.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()),
            0,
        );
        if session.is_null() {
            return Err(werr("WinHttpOpen"));
        }
        let _session = WinHandle(session);
        WinHttpSetTimeouts(session, 5000, 10000, 30000, 30000);

        let host = wide(&u.host);
        let connect = WinHttpConnect(session, host.as_ptr(), u.port, 0);
        if connect.is_null() {
            return Err(werr("WinHttpConnect"));
        }
        let _connect = WinHandle(connect);

        let verb = wide("GET");
        let path = wide(&u.path);
        let flags = if u.secure { WINHTTP_FLAG_SECURE } else { 0 };
        let request = WinHttpOpenRequest(
            connect,
            verb.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        );
        if request.is_null() {
            return Err(werr("WinHttpOpenRequest"));
        }
        let _request = WinHandle(request);

        let redirect: u32 = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        WinHttpSetOption(
            request,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &redirect as *const u32 as *const _,
            4,
        );
        if u.secure {
            let protos: u32 =
                WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
            WinHttpSetOption(
                request,
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                &protos as *const u32 as *const _,
                4,
            );
        }

        let headers = if api {
            wide("Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n")
        } else {
            Vec::new()
        };
        let (hdr_ptr, hdr_len) = if headers.is_empty() {
            (std::ptr::null(), 0)
        } else {
            (headers.as_ptr(), (headers.len() - 1) as u32)
        };
        if WinHttpSendRequest(request, hdr_ptr, hdr_len, std::ptr::null(), 0, 0, 0) == 0 {
            return Err(werr("WinHttpSendRequest"));
        }
        if WinHttpReceiveResponse(request, null_mut()) == 0 {
            return Err(werr("WinHttpReceiveResponse"));
        }

        let status = query_u32(request, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER)
            .unwrap_or(0);
        if status != 200 {
            return Err(format!("HTTP {}", status));
        }

        if let Some(final_url) = query_url(request) {
            if let Ok(fu) = UrlParts::parse(&final_url) {
                let h = fu.host.to_ascii_lowercase();
                let ok = h == "github.com"
                    || h == "api.github.com"
                    || h.ends_with(".githubusercontent.com")
                    || is_loopback(&h);
                if !ok {
                    return Err(format!("重定向到不允许的域名: {h}"));
                }
            }
        }

        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let mut n: u32 = 0;
            if WinHttpReadData(
                request,
                buf.as_mut_ptr() as *mut _,
                buf.len() as u32,
                &mut n,
            ) == 0
            {
                return Err(werr("WinHttpReadData"));
            }
            if n == 0 {
                break;
            }
            sink(&buf[..n as usize])?;
        }
    }
    Ok(())
}

unsafe fn query_u32(request: *mut std::ffi::c_void, field: u32) -> Option<u32> {
    let mut value: u32 = 0;
    let mut len: u32 = 4;
    let r = WinHttpQueryHeaders(
        request,
        field,
        std::ptr::null(),
        &mut value as *mut u32 as *mut _,
        &mut len,
        null_mut(),
    );
    if r != 0 {
        Some(value)
    } else {
        None
    }
}

unsafe fn query_url(request: *mut std::ffi::c_void) -> Option<String> {
    let mut len: u32 = 0;
    WinHttpQueryOption(request, WINHTTP_OPTION_URL, null_mut(), &mut len);
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize / 2 + 1];
    let mut l = len;
    if WinHttpQueryOption(
        request,
        WINHTTP_OPTION_URL,
        buf.as_mut_ptr() as *mut _,
        &mut l,
    ) == 0
    {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..n]))
}

fn werr(name: &str) -> String {
    format!("{}: {}", name, std::io::Error::last_os_error())
}

// ---------------------------------------------------------------- SHA-256

struct Sha256 {
    alg: BCRYPT_ALG_HANDLE,
    hash: BCRYPT_HASH_HANDLE,
}

impl Drop for Sha256 {
    fn drop(&mut self) {
        unsafe {
            if !self.hash.is_null() {
                BCryptDestroyHash(self.hash);
            }
            if !self.alg.is_null() {
                BCryptCloseAlgorithmProvider(self.alg, 0);
            }
        }
    }
}

impl Sha256 {
    fn new() -> Result<Self, String> {
        unsafe {
            let mut alg: BCRYPT_ALG_HANDLE = null_mut();
            let st = BCryptOpenAlgorithmProvider(
                &mut alg,
                BCRYPT_SHA256_ALGORITHM,
                std::ptr::null(),
                0,
            );
            if st < 0 {
                return Err(format!("BCryptOpenAlgorithmProvider: 0x{:08X}", st as u32));
            }
            let mut hash: BCRYPT_HASH_HANDLE = null_mut();
            let st = BCryptCreateHash(alg, &mut hash, null_mut(), 0, std::ptr::null(), 0, 0);
            if st < 0 {
                BCryptCloseAlgorithmProvider(alg, 0);
                return Err(format!("BCryptCreateHash: 0x{:08X}", st as u32));
            }
            Ok(Self { alg, hash })
        }
    }

    fn update(&mut self, data: &[u8]) -> Result<(), String> {
        unsafe {
            let st = BCryptHashData(self.hash, data.as_ptr(), data.len() as u32, 0);
            if st < 0 {
                return Err(format!("BCryptHashData: 0x{:08X}", st as u32));
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Result<String, String> {
        unsafe {
            let mut out = [0u8; 32];
            let st = BCryptFinishHash(self.hash, out.as_mut_ptr(), out.len() as u32, 0);
            if st < 0 {
                return Err(format!("BCryptFinishHash: 0x{:08X}", st as u32));
            }
            BCryptDestroyHash(self.hash);
            self.hash = null_mut();
            Ok(hex(&out))
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

// ---------------------------------------------------------------- 杂项

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn state_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("VideoBox")
}

fn skip_path() -> PathBuf {
    state_dir().join("update-skip.txt")
}

fn load_skip() -> String {
    fs::read_to_string(skip_path())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn save_skip(version: &str) {
    let _ = fs::create_dir_all(state_dir());
    let _ = fs::write(skip_path(), version);
}

/// 检查地址：默认 GitHub Releases，可用环境变量覆盖（仅测试用）。
fn api_url() -> String {
    if let Ok(v) = std::env::var("VIDEOBOX_UPDATE_API") {
        let v = v.trim();
        if !v.is_empty() {
            return v.to_string();
        }
    }
    DEFAULT_API.to_string()
}

fn update_dir() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("VideoBox").join("update");
    fs::create_dir_all(&dir).map_err(|e| format!("无法创建更新目录: {e}"))?;
    Ok(dir)
}

fn log(s: &str) {
    if let Ok(dir) = update_dir() {
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("update.log"))
        {
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let _ = writeln!(f, "[{}] {}", secs, s);
        }
    }
}

pub fn cleanup_stale() {
    let Ok(dir) = update_dir() else { return };
    let Ok(rd) = fs::read_dir(&dir) else { return };
    let now = SystemTime::now();
    for entry in rd.flatten() {
        let path = entry.path();
        let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("");
        if ext != "exe" && ext != "part" {
            continue;
        }
        let old = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| now.duration_since(t).ok())
            .map(|d| d.as_secs() > 24 * 3600)
            .unwrap_or(false);
        if old {
            let _ = fs::remove_file(path);
        }
    }
}

unsafe fn msg_box(text: &str) {
    MessageBoxW(
        null_mut(),
        wide(text).as_ptr(),
        wide(TITLE).as_ptr(),
        MB_OK | MB_ICONINFORMATION | MB_TOPMOST,
    );
}

unsafe fn msg_err(text: &str) {
    MessageBoxW(
        null_mut(),
        wide(text).as_ptr(),
        wide(TITLE).as_ptr(),
        MB_OK | MB_ICONWARNING | MB_TOPMOST,
    );
}

// ---------------------------------------------------------------- JSON

mod json {
    #[derive(Debug)]
    pub enum J {
        Null,
        Bool(bool),
        Num(f64),
        Str(String),
        Arr(Vec<J>),
        Obj(Vec<(String, J)>),
    }

    impl J {
        pub fn get(&self, key: &str) -> Option<&J> {
            if let J::Obj(m) = self {
                m.iter().find(|(k, _)| k == key).map(|(_, v)| v)
            } else {
                None
            }
        }
        pub fn as_str(&self) -> Option<&str> {
            if let J::Str(s) = self {
                Some(s)
            } else {
                None
            }
        }
        pub fn as_f64(&self) -> Option<f64> {
            if let J::Num(n) = self {
                Some(*n)
            } else {
                None
            }
        }
        pub fn as_arr(&self) -> Option<&[J]> {
            if let J::Arr(a) = self {
                Some(a)
            } else {
                None
            }
        }
    }

    pub fn parse(s: &str) -> Result<J, String> {
        let mut p = Parser { b: s.as_bytes(), i: 0 };
        p.ws();
        let v = p.value(0)?;
        p.ws();
        if p.i != p.b.len() {
            return Err(format!("JSON 末尾有多余内容 @{}", p.i));
        }
        Ok(v)
    }

    struct Parser<'a> {
        b: &'a [u8],
        i: usize,
    }

    impl<'a> Parser<'a> {
        fn ws(&mut self) {
            while self.i < self.b.len()
                && matches!(self.b[self.i], b' ' | b'\t' | b'\r' | b'\n')
            {
                self.i += 1;
            }
        }
        fn peek(&self) -> Option<u8> {
            self.b.get(self.i).copied()
        }
        fn value(&mut self, depth: usize) -> Result<J, String> {
            if depth > 64 {
                return Err("JSON 嵌套过深".into());
            }
            self.ws();
            match self.peek() {
                Some(b'{') => self.object(depth),
                Some(b'[') => self.array(depth),
                Some(b'"') => Ok(J::Str(self.string()?)),
                Some(b't') => {
                    self.literal("true")?;
                    Ok(J::Bool(true))
                }
                Some(b'f') => {
                    self.literal("false")?;
                    Ok(J::Bool(false))
                }
                Some(b'n') => {
                    self.literal("null")?;
                    Ok(J::Null)
                }
                Some(b'-') | Some(b'0'..=b'9') => self.number(),
                _ => Err(format!("JSON 非法字符 @{}", self.i)),
            }
        }
        fn object(&mut self, depth: usize) -> Result<J, String> {
            self.i += 1;
            let mut m = Vec::new();
            self.ws();
            if self.peek() == Some(b'}') {
                self.i += 1;
                return Ok(J::Obj(m));
            }
            loop {
                self.ws();
                let k = self.string()?;
                self.ws();
                if self.peek() != Some(b':') {
                    return Err(format!("JSON 缺少冒号 @{}", self.i));
                }
                self.i += 1;
                let v = self.value(depth + 1)?;
                m.push((k, v));
                self.ws();
                match self.peek() {
                    Some(b',') => self.i += 1,
                    Some(b'}') => {
                        self.i += 1;
                        break;
                    }
                    _ => return Err(format!("JSON 对象未闭合 @{}", self.i)),
                }
            }
            Ok(J::Obj(m))
        }
        fn array(&mut self, depth: usize) -> Result<J, String> {
            self.i += 1;
            let mut a = Vec::new();
            self.ws();
            if self.peek() == Some(b']') {
                self.i += 1;
                return Ok(J::Arr(a));
            }
            loop {
                let v = self.value(depth + 1)?;
                a.push(v);
                self.ws();
                match self.peek() {
                    Some(b',') => self.i += 1,
                    Some(b']') => {
                        self.i += 1;
                        break;
                    }
                    _ => return Err(format!("JSON 数组未闭合 @{}", self.i)),
                }
            }
            Ok(J::Arr(a))
        }
        fn string(&mut self) -> Result<String, String> {
            if self.peek() != Some(b'"') {
                return Err(format!("JSON 需要字符串 @{}", self.i));
            }
            self.i += 1;
            let mut out: Vec<u8> = Vec::new();
            loop {
                let c = self.peek().ok_or("JSON 字符串未闭合")?;
                self.i += 1;
                match c {
                    b'"' => break,
                    b'\\' => {
                        let e = self.peek().ok_or("JSON 转义未结束")?;
                        self.i += 1;
                        match e {
                            b'"' => out.push(b'"'),
                            b'\\' => out.push(b'\\'),
                            b'/' => out.push(b'/'),
                            b'b' => out.push(8),
                            b'f' => out.push(12),
                            b'n' => out.push(b'\n'),
                            b'r' => out.push(b'\r'),
                            b't' => out.push(b'\t'),
                            b'u' => {
                                let hi = self.hex4()?;
                                let cp = if (0xD800..=0xDBFF).contains(&hi) {
                                    if self.peek() == Some(b'\\') {
                                        self.i += 1;
                                        if self.peek() != Some(b'u') {
                                            return Err("JSON 代理对非法".into());
                                        }
                                        self.i += 1;
                                        let lo = self.hex4()?;
                                        if (0xDC00..=0xDFFF).contains(&lo) {
                                            0x10000
                                                + (((hi - 0xD800) as u32) << 10)
                                                + (lo - 0xDC00) as u32
                                        } else {
                                            0xFFFD
                                        }
                                    } else {
                                        0xFFFD
                                    }
                                } else {
                                    hi as u32
                                };
                                let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
                                let mut tmp = [0u8; 4];
                                out.extend_from_slice(ch.encode_utf8(&mut tmp).as_bytes());
                            }
                            _ => return Err(format!("JSON 未知转义 @{}", self.i)),
                        }
                    }
                    c if c < 0x20 => return Err("JSON 字符串含控制字符".into()),
                    c => out.push(c),
                }
            }
            String::from_utf8(out).map_err(|_| "JSON 字符串不是 UTF-8".into())
        }
        fn hex4(&mut self) -> Result<u16, String> {
            if self.i + 4 > self.b.len() {
                return Err("JSON \\u 转义不完整".into());
            }
            let s = std::str::from_utf8(&self.b[self.i..self.i + 4])
                .map_err(|_| "JSON \\u 转义非法")?;
            let v = u16::from_str_radix(s, 16).map_err(|_| "JSON \\u 转义非法")?;
            self.i += 4;
            Ok(v)
        }
        fn literal(&mut self, s: &str) -> Result<(), String> {
            if self.b[self.i..].starts_with(s.as_bytes()) {
                self.i += s.len();
                Ok(())
            } else {
                Err(format!("JSON 非法字面量 @{}", self.i))
            }
        }
        fn number(&mut self) -> Result<J, String> {
            let start = self.i;
            while let Some(c) = self.peek() {
                if matches!(c, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    self.i += 1;
                } else {
                    break;
                }
            }
            let s = std::str::from_utf8(&self.b[start..self.i]).map_err(|_| "JSON 数字非法")?;
            let n = s.parse::<f64>().map_err(|_| "JSON 数字非法")?;
            Ok(J::Num(n))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare() {
        assert_eq!(parse_ver("1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_ver("v1.2.3"), None);
        assert_eq!(parse_ver("1.2"), None);
        assert!(parse_ver("1.2.4").unwrap() > parse_ver("1.2.3").unwrap());
    }

    #[test]
    fn json_release() {
        let s = r#"{
          "tag_name": "v1.2.3",
          "assets": [
            {"name": "VideoBox-Setup.exe", "size": 123, "digest": "sha256:aa", "browser_download_url": "https://github.com/x/y/releases/download/v1.2.3/VideoBox-Setup.exe"}
          ]
        }"#;
        let v = json::parse(s).unwrap();
        assert_eq!(v.get("tag_name").unwrap().as_str(), Some("v1.2.3"));
        let a = &v.get("assets").unwrap().as_arr().unwrap()[0];
        assert_eq!(a.get("name").unwrap().as_str(), Some("VideoBox-Setup.exe"));
        assert_eq!(a.get("size").unwrap().as_f64(), Some(123.0));
    }

    #[test]
    fn json_escapes() {
        let v = json::parse(r#"{"a":"x\n中😀"}"#).unwrap();
        assert_eq!(v.get("a").unwrap().as_str(), Some("x\n中😀"));
    }
}
