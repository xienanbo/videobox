//! 自动更新：GitHub Releases + WinHTTP + BCrypt SHA-256。
//!
//! 检查流程：
//!   1. GET api.github.com/repos/xienanbo/videobox/releases/latest
//!   2. 从 tag_name 读版本，从 assets 里找 VideoBox-Setup.exe，读 size / digest(sha256)
//!   3. 版本更高 → 提示用户；确认后下载安装包、校验 SHA-256
//!   4. 复制自身到 %TEMP% 作为重启助手，助手等待主进程退出后提权运行安装包，
//!      安装完成再用普通权限拉起新版（详见 [`install`]）。
//!
//! 只依赖系统组件（WinHTTP / BCrypt / shell32 / comctl32）；结果通过 tao 的
//! EventLoopProxy 送回主线程。

#![allow(unsafe_op_in_unsafe_fn)]

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tao::event_loop::EventLoopProxy;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_TOPMOST,
    MB_YESNO, MessageBoxW,
};

use crate::app::UserEvent;
use crate::config;
use crate::net;
use crate::util::wide;

mod install;
mod json;
mod sha256;

pub use install::helper_main;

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
    Available { info: UpdateInfo },
    Skipped { manual: bool },
    Error { msg: String, manual: bool },
}

static CHECKING: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------- 入口

pub fn start_startup_check(proxy: EventLoopProxy<UserEvent>) {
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
            unsafe { msg_box("正在检查更新，请稍候…") };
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
    let code = match check(true) {
        CheckResult::UpToDate { current, .. } => {
            log(&format!("cli check: up to date v{current}"));
            0
        }
        CheckResult::Available { info } => {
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
    std::process::exit(code);
}

/// 命令行下载诊断（无界面）：校验并下载到 %TEMP%\VideoBox\update，退出码 0=成功 5=失败
pub fn cli_download() -> ! {
    let code = match check(true) {
        CheckResult::Available { info } => {
            match install::download_installer(&info, &mut |_, _| {}) {
                Ok(p) => {
                    log(&format!("cli download: ok {}", p.display()));
                    0
                }
                Err(e) => {
                    log(&format!("cli download: error {e}"));
                    5
                }
            }
        }
        CheckResult::UpToDate { current, .. } => {
            log(&format!("cli download: up to date v{current}"));
            0
        }
        CheckResult::Skipped { .. } => {
            log("cli download: skipped");
            0
        }
        CheckResult::Error { msg, .. } => {
            log(&format!("cli download: check error {msg}"));
            5
        }
    };
    std::process::exit(code);
}

/// 返回 true 表示已启动更新助手，主程序应退出以便安装。
pub fn handle_result(res: CheckResult) -> bool {
    match res {
        CheckResult::UpToDate { current, manual } => {
            if manual {
                unsafe { msg_box(&format!("当前已是最新版本 v{}。", current)) };
            }
            false
        }
        CheckResult::Skipped { manual } => {
            if manual {
                unsafe { msg_box("这个版本已被跳过。") };
            }
            false
        }
        CheckResult::Error { msg, manual } => {
            if manual {
                unsafe { msg_err(&format!("检查更新失败：{}", msg)) };
            }
            false
        }
        CheckResult::Available { info } => prompt(&info),
    }
}

fn prompt(info: &UpdateInfo) -> bool {
    // 两个确定性的问题：避免 MessageBox 的取消键/右上角 × 被误解为“跳过”
    let text = format!(
        "发现新版本 {}（当前 {}）。\n\n是：立即升级\n否：稍后提醒",
        info.version,
        crate::VERSION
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
        if let Some(path) = install::download_with_progress(info) {
            return install::apply_update(&path);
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
        Err(e) => {
            return CheckResult::Error {
                msg: format!("解析 GitHub 响应失败: {e}"),
                manual,
            };
        }
    };

    let tag = match root.get("tag_name").and_then(|v| v.as_str()) {
        Some(t) => t,
        None => {
            return CheckResult::Error {
                msg: "响应缺少 tag_name".into(),
                manual,
            };
        }
    };
    let version = tag.trim_start_matches('v').to_string();
    let (Some(new), Some(cur)) = (parse_ver(&version), parse_ver(crate::VERSION)) else {
        return CheckResult::Error {
            msg: format!("版本号格式异常: {version}"),
            manual,
        };
    };
    if new <= cur {
        return CheckResult::UpToDate {
            current: crate::VERSION.to_string(),
            manual,
        };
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
        return CheckResult::Error {
            msg: "Release 里找不到 VideoBox-Setup.exe".into(),
            manual,
        };
    };
    let url = asset
        .get("browser_download_url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let size = asset.get("size").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let digest = asset.get("digest").and_then(|v| v.as_str()).unwrap_or("");
    let sha256 = match digest
        .strip_prefix("sha256:")
        .map(|s| s.to_ascii_lowercase())
    {
        Some(s) if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) => s,
        _ => {
            return CheckResult::Error {
                msg: "安装包资产缺少可用的 sha256 digest（需要 GitHub 提供 digest 字段）".into(),
                manual,
            };
        }
    };
    if size <= 0.0 || size > MAX_INSTALLER as f64 {
        return CheckResult::Error {
            msg: "安装包大小异常".into(),
            manual,
        };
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
    }
}

fn api_url_ok(url: &str) -> Result<(), String> {
    let u = net::Url::parse(url)?;
    if u.secure {
        if u.host.eq_ignore_ascii_case("api.github.com") {
            Ok(())
        } else {
            Err("更新检查地址必须是 api.github.com 或本机测试地址".into())
        }
    } else if net::is_loopback(&u.host) {
        Ok(())
    } else {
        Err("更新检查地址必须使用 https".into())
    }
}

fn asset_url_ok(url: &str) -> Result<(), String> {
    let u = net::Url::parse(url)?;
    if (u.secure && u.host.eq_ignore_ascii_case("github.com"))
        || (!u.secure && net::is_loopback(&u.host))
    {
        Ok(())
    } else {
        Err("安装包地址必须是 https://github.com/…".into())
    }
}

fn github_host_ok(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h == "github.com"
        || h == "api.github.com"
        || h.ends_with(".githubusercontent.com")
        || net::is_loopback(&h)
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

fn http_get_text(url: &str) -> Result<String, String> {
    let mut buf: Vec<u8> = Vec::new();
    let mut opts = net::GetOptions::new(MAX_JSON);
    opts.headers = "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n";
    opts.proxy = net::ProxyMode::System;
    opts.redirect = net::RedirectPolicy::Always;
    opts.timeouts = net::Timeouts::NORMAL;
    opts.final_host_ok = Some(github_host_ok);
    net::get(url, &opts, &mut |chunk| {
        buf.extend_from_slice(chunk);
        Ok(())
    })?;
    String::from_utf8(buf).map_err(|_| "GitHub 响应不是 UTF-8".into())
}

// ---------------------------------------------------------------- 杂项

fn skip_path() -> std::path::PathBuf {
    config::state_dir().join("update-skip.txt")
}

fn load_skip() -> String {
    fs::read_to_string(skip_path())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn save_skip(version: &str) {
    let _ = fs::create_dir_all(config::state_dir());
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

fn log(s: &str) {
    let Ok(dir) = config::update_dir() else {
        return;
    };
    let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("update.log"))
    else {
        return;
    };
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let _ = writeln!(f, "[{}] {}", secs, s);
}

pub fn cleanup_stale() {
    let Ok(dir) = config::update_dir() else {
        return;
    };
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

pub(super) unsafe fn msg_box(text: &str) {
    MessageBoxW(
        null_mut(),
        wide(text).as_ptr(),
        wide(TITLE).as_ptr(),
        MB_OK | MB_ICONINFORMATION | MB_TOPMOST,
    );
}

pub(super) unsafe fn msg_err(text: &str) {
    MessageBoxW(
        null_mut(),
        wide(text).as_ptr(),
        wide(TITLE).as_ptr(),
        MB_OK | MB_ICONWARNING | MB_TOPMOST,
    );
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
    fn url_policies() {
        assert!(api_url_ok("https://api.github.com/x").is_ok());
        assert!(api_url_ok("https://github.com/x").is_err());
        assert!(api_url_ok("http://127.0.0.1:9/x").is_ok());
        assert!(asset_url_ok("https://github.com/a/b").is_ok());
        assert!(asset_url_ok("https://example.com/a.exe").is_err());
    }

    #[test]
    fn github_redirect_hosts() {
        assert!(github_host_ok("github.com"));
        assert!(github_host_ok("objects.githubusercontent.com"));
        assert!(!github_host_ok("evil.com"));
        assert!(!github_host_ok("evilgithub.com"));
    }
}
