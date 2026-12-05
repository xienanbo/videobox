//! 界面资源与模板渲染：标题栏、侧边菜单、首页、设置页，以及注入网页的脚本。
//!
//! HTML/JS 放在 `src/ui/*.html`、`src/web/*.js`，编译期用 `include_str!` 嵌入；
//! Rust 侧只负责把站点表、图标、版本号等动态数据填进模板。

use std::collections::BTreeMap;

use wry::Rect;
use wry::dpi::{LogicalPosition, LogicalSize};

use crate::VERSION;
use crate::icons;
use crate::settings::Settings;
use crate::sites;

pub const BAR_HEIGHT: f64 = 40.0;
/// 精简布局下菜单的宽度
pub const RAIL_WIDTH: f64 = 56.0;
/// 完整布局下菜单的宽度
pub const MENU_FULL_WIDTH: f64 = 248.0;
/// 站点 logo / 首页 / 设置 / 收起 图标底色块的边长
pub const TILE_SIZE: u32 = 26;
/// 首页、设置、收起、展开矢量图标在色块内的边长（接近 logo 的视觉体量）
pub const TILE_ICON: u32 = 14;
/// WebView2 surface 首帧前的默认深色背景，避免闪白
pub const DARK_BG: (u8, u8, u8, u8) = (15, 19, 27, 255);

const BAR_HTML: &str = include_str!("bar.html");
const MENU_HTML: &str = include_str!("menu.html");
const LAUNCHER_HTML: &str = include_str!("launcher.html");
const SETTINGS_HTML: &str = include_str!("settings.html");
const INIT_JS: &str = include_str!("../web/init.js");
const ADBLOCK_JS: &str = include_str!("../web/adblock.js");
const PRELOAD_MUTE_JS: &str = include_str!("../web/preload_mute.js");

fn fill(template: &str, pairs: &[(&str, String)]) -> String {
    let mut out = template.to_string();
    for (key, value) in pairs {
        out = out.replace(key, value);
    }
    out
}

pub fn menu_width(compact: bool) -> f64 {
    if compact { RAIL_WIDTH } else { MENU_FULL_WIDTH }
}

pub fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect {
        position: LogicalPosition::new(x, y).into(),
        size: LogicalSize::new(w.max(1.0), h.max(1.0)).into(),
    }
}

pub fn short_title(url: &str, page_title: &str) -> String {
    if url.is_empty() || url.starts_with("about:") || url.starts_with("data:") {
        return "VideoBox".to_string();
    }
    if let Some(site) = sites::for_url(url) {
        return site.name.to_string();
    }
    page_title.chars().take(60).collect()
}

pub fn bar_html(menu_width: f64) -> String {
    fill(
        BAR_HTML,
        &[
            ("__VB_MENU_W__", menu_width.to_string()),
            ("__VB_SITES_JSON__", sites::json()),
        ],
    )
}

pub fn menu_html(icons: &BTreeMap<String, String>, compact: bool) -> String {
    fill(
        MENU_HTML,
        &[
            ("__VB_SITE_ITEMS__", sites::menu_items()),
            ("__VB_MENU_ICON_MAP__", icons::json(icons)),
            ("__VB_SITES_JSON__", sites::json()),
            ("__VB_VERSION__", VERSION.to_string()),
            ("__VB_TILE__", TILE_SIZE.to_string()),
            ("__VB_ICON__", TILE_ICON.to_string()),
            (
                "__VB_COMPACT__",
                if compact { "compact" } else { "" }.to_string(),
            ),
        ],
    )
}

pub fn launcher_html(icons: &BTreeMap<String, String>) -> String {
    fill(
        LAUNCHER_HTML,
        &[
            ("__VB_ICON_MAP__", icons::json(icons)),
            ("__VB_SITE_CARDS__", sites::launcher_cards()),
        ],
    )
}

pub fn settings_html(settings: &Settings) -> String {
    let json = format!(
        "{{\"startup\":\"{}\",\"preload\":{},\"adblock\":{},\"version\":\"{}\"}}",
        settings.startup.as_key(),
        settings.preload_last,
        settings.adblock,
        VERSION
    );
    SETTINGS_HTML.replace("__VB_SETTINGS_JSON__", &json)
}

/// 注入所有内容页的脚本：图标兜底、滚动条、快捷键、预连接、广告清理。
pub fn init_script(adblock: bool, icons: &BTreeMap<String, String>) -> String {
    // 广告脚本放在前面：即使后续通用脚本在某个站点抛错，也不影响广告清理
    let script = format!("{ADBLOCK_JS}\n{INIT_JS}");
    fill(
        &script,
        &[
            ("__VB_ICON_MAP__", icons::json(icons)),
            ("__VB_SITES_JSON__", sites::json()),
            ("__VB_ADBLOCK__", adblock.to_string()),
        ],
    )
}

/// 预载页额外需要“不可见时静音”的补丁。
pub fn preload_script(init: &str) -> String {
    format!("{init}\n{PRELOAD_MUTE_JS}")
}

pub fn set_icons_script(icons: &BTreeMap<String, String>) -> String {
    format!(
        "window.__vbSetIcons&&window.__vbSetIcons({})",
        icons::json(icons)
    )
}

pub fn set_menu_icons_script(icons: &BTreeMap<String, String>) -> String {
    format!(
        "window.__vbSetMenuIcons&&window.__vbSetMenuIcons({})",
        icons::json(icons)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::StartupMode;

    fn no_icons() -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    #[test]
    fn menu_template_is_fully_substituted() {
        let html = menu_html(&no_icons(), true);
        assert!(!html.contains("__VB_"));
        assert!(html.contains("body class=\"compact\""));
        assert!(html.contains("data-site=\"qq\""));
        assert!(html.contains(VERSION));
    }

    #[test]
    fn bar_and_launcher_substituted() {
        assert!(!bar_html(56.0).contains("__VB_"));
        assert!(!launcher_html(&no_icons()).contains("__VB_"));
    }

    #[test]
    fn settings_json_round_trip() {
        let s = Settings {
            startup: StartupMode::LastVideo,
            adblock: false,
            ..Settings::default()
        };
        let html = settings_html(&s);
        assert!(html.contains("\"startup\":\"video\""));
        assert!(html.contains("\"adblock\":false"));
        assert!(html.contains(VERSION));
    }

    #[test]
    fn init_script_substituted() {
        let js = init_script(true, &no_icons());
        assert!(!js.contains("__VB_"));
        assert!(js.contains("var ADBLOCK_ON = true;"));
    }

    #[test]
    fn short_titles() {
        assert_eq!(short_title("about:blank", "设置"), "VideoBox");
        assert_eq!(short_title("https://m.youku.com/x", "x"), "优酷");
        assert_eq!(short_title("https://example.com/", "Example"), "Example");
    }
}
