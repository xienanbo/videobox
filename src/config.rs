//! 应用存储路径。所有需要落盘的位置都从这里派生，避免各处重复拼 LOCALAPPDATA。

use std::path::PathBuf;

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
