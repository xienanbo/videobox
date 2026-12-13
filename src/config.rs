//! 应用存储路径。所有需要落盘的位置都从这里派生，避免各处重复拼 LOCALAPPDATA。

use std::path::PathBuf;
use std::sync::OnceLock;

/// 命令行 `--cdp` 指定的调试端口；只允许设置一次。
static CLI_CDP_PORT: OnceLock<Option<String>> = OnceLock::new();

/// 记录命令行调试端口（`--cdp <port>` / `--cdp=<port>`）。
pub fn set_cli_cdp_port(port: Option<String>) {
    let _ = CLI_CDP_PORT.set(port);
}

/// 调试用 CDP 端口：命令行 `--cdp` 优先，其次环境变量 `VIDEOBOX_CDP_PORT`。
pub fn cdp_port() -> Option<String> {
    if let Some(Some(port)) = CLI_CDP_PORT.get() {
        return Some(port.clone());
    }
    std::env::var("VIDEOBOX_CDP_PORT")
        .ok()
        .filter(|p| !p.is_empty())
}

/// 解析 `--cdp <port>` / `--cdp=<port>`；端口非法时返回 `None`。
pub fn cdp_arg(args: &[String]) -> Option<u16> {
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let value = if arg == "--cdp" {
            args.get(i + 1).map(String::as_str)
        } else {
            arg.strip_prefix("--cdp=")
        };
        if let Some(value) = value {
            return value.parse::<u16>().ok().filter(|p| *p > 0);
        }
        i += 1;
    }
    None
}

fn local_app_data() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `%LOCALAPPDATA%\VideoBox`
pub fn state_dir() -> PathBuf {
    local_app_data().join("VideoBox")
}

/// WebView2 的持久化用户目录（登录状态、缓存）。
pub fn profile_dir() -> PathBuf {
    state_dir().join("profile")
}

pub fn settings_path() -> PathBuf {
    state_dir().join("settings.txt")
}

pub fn last_site_path() -> PathBuf {
    state_dir().join("last-site.txt")
}

pub fn last_url_path() -> PathBuf {
    state_dir().join("last-url.txt")
}

pub fn icon_dir() -> PathBuf {
    state_dir().join("icons")
}

/// 更新临时目录：`%TEMP%\VideoBox\update`，不存在时创建。
pub fn update_dir() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("VideoBox").join("update");
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建更新目录: {e}"))?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_cdp_flag() {
        assert_eq!(cdp_arg(&args(&["videobox.exe", "--cdp", "9333"])), Some(9333));
        assert_eq!(cdp_arg(&args(&["--cdp=9222"])), Some(9222));
        assert_eq!(cdp_arg(&args(&["--cdp", "0"])), None);
        assert_eq!(cdp_arg(&args(&["--cdp", "70000"])), None);
        assert_eq!(cdp_arg(&args(&["--cdp", "abc"])), None);
        assert_eq!(cdp_arg(&args(&["--cdp"])), None);
        assert_eq!(cdp_arg(&args(&["--check-update"])), None);
    }
}
