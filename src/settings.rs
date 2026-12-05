//! 设置项与 `settings.txt` 的读写。
//!
//! 文件是简单的 `key=value`，忽略空行与 `;`/`#` 注释；也兼容最早只有一行
//! `0`/`1`（表示全屏偏好）的旧格式。

use std::fs;

use crate::config;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StartupMode {
    Home,
    LastSite,
    LastVideo,
}

impl StartupMode {
    pub fn as_key(self) -> &'static str {
        match self {
            StartupMode::Home => "home",
            StartupMode::LastSite => "site",
            StartupMode::LastVideo => "video",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "home" => Some(StartupMode::Home),
            "site" => Some(StartupMode::LastSite),
            "video" => Some(StartupMode::LastVideo),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Settings {
    pub immersive: bool,
    pub startup: StartupMode,
    pub preload_last: bool,
    /// 菜单布局：true=精简图标栏，false=完整菜单（跨启动记忆）
    pub compact: bool,
    /// 上次退出时菜单是否为点击固定的占位模式（跨启动记忆）
    pub docked: bool,
    /// 尝试自动关闭开屏/弹层/信息流广告（默认开启）
    pub adblock: bool,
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

fn truthy(v: &str) -> bool {
    v == "1" || v == "true"
}

impl Settings {
    pub fn load() -> Self {
        match fs::read_to_string(config::settings_path()) {
            Ok(text) => Self::parse(&text),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let path = config::settings_path();
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let text = format!(
            "; VideoBox 设置\nimmersive={}\nstartup={}\npreload_last={}\ncompact={}\ndocked={}\nadblock={}\n",
            self.immersive as u8,
            self.startup.as_key(),
            self.preload_last as u8,
            self.compact as u8,
            self.docked as u8,
            self.adblock as u8
        );
        let _ = fs::write(path, text);
    }

    fn parse(text: &str) -> Self {
        let mut s = Self::default();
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
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let v = v.trim();
            match k.trim() {
                "immersive" => s.immersive = truthy(v),
                "startup" => {
                    if let Some(m) = StartupMode::parse(v) {
                        s.startup = m;
                    }
                }
                "preload_last" => s.preload_last = truthy(v),
                "compact" => s.compact = truthy(v),
                "docked" => s.docked = truthy(v),
                "adblock" => s.adblock = truthy(v),
                _ => {}
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_single_value() {
        assert!(Settings::parse("1\n").immersive);
        assert!(!Settings::parse("0").immersive);
        assert_eq!(Settings::parse("1").startup, StartupMode::Home);
    }

    #[test]
    fn key_values() {
        let s = Settings::parse(
            "; comment\nimmersive=1\nstartup=video\npreload_last=0\ncompact=true\ndocked=1\nadblock=0\n",
        );
        assert!(s.immersive);
        assert_eq!(s.startup, StartupMode::LastVideo);
        assert!(!s.preload_last);
        assert!(s.compact);
        assert!(s.docked);
        assert!(!s.adblock);
    }

    #[test]
    fn unknown_keys_are_ignored() {
        let s = Settings::parse("future_option=1\nstartup=site\n");
        assert_eq!(s.startup, StartupMode::LastSite);
        assert_eq!(s.startup.as_key(), "site");
    }
}
