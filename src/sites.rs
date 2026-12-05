//! 支持的站点：单一事实源。
//!
//! 菜单、启动页、快捷键、图标抓取、站点识别和“最后访问”逻辑都从这里的
//! [`SITES`] 派生，新增站点只需要加一条记录。

use std::fs;
use std::path::PathBuf;

use crate::config;

pub struct Site {
    /// 稳定标识，同时用于 `data-site` 和图标缓存文件名
    pub key: &'static str,
    pub name: &'static str,
    /// 站点首页
    pub home: &'static str,
    /// 域名后缀；命中 `host == d` 或 `host.ends_with(".d")`
    pub hosts: &'static [&'static str],
    pub color: &'static str,
    /// 菜单图标里的单字兜底
    pub glyph: &'static str,
    /// 启动页卡片里的短名兜底
    pub card_glyph: &'static str,
    /// 按优先级尝试的 favicon / touch icon 地址
    pub icons: &'static [&'static str],
}

pub const SITES: &[Site] = &[
    Site {
        key: "qq",
        name: "腾讯视频",
        home: "https://v.qq.com",
        hosts: &["v.qq.com"],
        color: "#00a870",
        glyph: "腾",
        card_glyph: "腾讯",
        icons: &[
            "https://vfiles.gtimg.cn/wuji_dashboard/xy/starter/4ea79867.png",
            "https://v.qq.com/favicon.ico",
        ],
    },
    Site {
        key: "iqiyi",
        name: "爱奇艺",
        home: "https://www.iqiyi.com",
        hosts: &["iqiyi.com"],
        color: "#00be06",
        glyph: "奇",
        card_glyph: "爱奇艺",
        icons: &["https://www.iqiyi.com/favicon.ico"],
    },
    Site {
        key: "youku",
        name: "优酷",
        home: "https://www.youku.com",
        hosts: &["youku.com"],
        color: "#1f8fff",
        glyph: "优",
        card_glyph: "优酷",
        icons: &["https://www.youku.com/favicon.ico"],
    },
    Site {
        key: "bilibili",
        name: "哔哩哔哩",
        home: "https://www.bilibili.com",
        hosts: &["bilibili.com"],
        color: "#fb7299",
        glyph: "B",
        card_glyph: "B站",
        icons: &[
            "https://i0.hdslb.com/bfs/static/jinkela/long/images/512.png",
            "https://www.bilibili.com/favicon.ico",
        ],
    },
    Site {
        key: "mgtv",
        name: "芒果TV",
        home: "https://www.mgtv.com",
        hosts: &["mgtv.com"],
        color: "#ff6a00",
        glyph: "芒",
        card_glyph: "芒果",
        icons: &[
            "https://static.hitv.com/pc/icons/icon_64x64.1b7ca7.png",
            "https://www.mgtv.com/favicon.ico",
        ],
    },
];

pub fn host(url: &str) -> String {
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

fn matches_host(host: &str, domains: &[&str]) -> bool {
    domains
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

pub fn for_url(url: &str) -> Option<&'static Site> {
    let host = host(url);
    if host.is_empty() {
        return None;
    }
    SITES.iter().find(|s| matches_host(&host, s.hosts))
}

pub fn is_known(url: &str) -> bool {
    for_url(url).is_some()
}

/// 只记站点本身（scheme + host + /），不记具体视频页。
pub fn origin(url: &str) -> Option<String> {
    if url.len() > 2048 {
        return None;
    }
    let (scheme, _) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return None;
    }
    if !is_known(url) {
        return None;
    }
    Some(format!("{scheme}://{}/", host(url)))
}

pub fn load_last_site() -> Option<String> {
    let s = fs::read_to_string(config::last_site_path()).ok()?;
    let s = s.trim();
    // 兼容旧格式：如果是具体页面，取站点根
    origin(s)
}

pub fn load_last_url() -> Option<String> {
    let s = fs::read_to_string(config::last_url_path()).ok()?;
    let s = s.trim();
    if s.len() > 2048 || !(s.starts_with("https://") || s.starts_with("http://")) {
        return None;
    }
    is_known(s).then(|| s.to_string())
}

/// 记录站点根和完整页面；未知 URL 直接忽略。
pub fn remember(url: &str) {
    if let Some(origin) = origin(url) {
        write_state(config::last_site_path(), &origin);
    }
    if url.len() <= 2048
        && (url.starts_with("https://") || url.starts_with("http://"))
        && is_known(url)
    {
        write_state(config::last_url_path(), url);
    }
}

fn write_state(path: PathBuf, text: &str) {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(path, text);
}

/// 只有当导航目标是站点首页（scheme://host/）时才复用预载页；
/// 深层页面（视频/列表）必须正常加载，不能被替换成首页。
pub fn is_site_home(url: &str, site: &str) -> bool {
    let target = host(url);
    if target.is_empty() || target != host(site) {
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

/// 注入到页面脚本里的站点表（只含前端需要的字段）。
pub fn json() -> String {
    let mut out = String::from("[");
    for (i, site) in SITES.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"key\":\"{}\",\"home\":\"{}\"}}",
            site.key, site.home
        ));
    }
    out.push(']');
    out
}

/// 侧边菜单里的站点项。
pub fn menu_items() -> String {
    let mut out = String::new();
    for site in SITES {
        out.push_str(&format!(
            "  <div class=\"item\" data-url=\"{home}\" data-site=\"{key}\" title=\"{name}\"><span class=\"logo\" data-icon=\"{key}\" style=\"background:{color}\">{glyph}</span><span class=\"label\">{name}</span></div>\n",
            home = site.home,
            key = site.key,
            name = site.name,
            color = site.color,
            glyph = site.glyph,
        ));
    }
    out
}

/// 首页的站点卡片。
pub fn launcher_cards() -> String {
    let mut out = String::new();
    for site in SITES {
        out.push_str(&format!(
            "    <div class=\"card\" data-site=\"{key}\" data-home=\"{home}\">\n      <div class=\"logo\" style=\"background:{color}\">{glyph}</div>\n      <div><div class=\"name\">{name}</div><div class=\"hint\">{hint}</div></div>\n    </div>\n",
            key = site.key,
            home = site.home,
            color = site.color,
            glyph = site.card_glyph,
            name = site.name,
            hint = hint(&host(site.home)),
        ));
    }
    out
}

fn hint(host: &str) -> &str {
    host.strip_prefix("www.").unwrap_or(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_parsing() {
        assert_eq!(host("https://v.qq.com/x/cover/abc.html?a=1"), "v.qq.com");
        assert_eq!(host("http://WWW.IQIYI.COM:8080/"), "www.iqiyi.com");
        assert_eq!(host("about:blank"), "");
    }

    #[test]
    fn site_matching() {
        assert_eq!(for_url("https://m.v.qq.com/x").unwrap().key, "qq");
        assert_eq!(
            for_url("https://www.iqiyi.com/v_1.html").unwrap().key,
            "iqiyi"
        );
        assert_eq!(
            for_url("https://www.bilibili.com/").unwrap().key,
            "bilibili"
        );
        assert!(for_url("https://example.com/").is_none());
        // 不能被形似域名骗过
        assert!(for_url("https://evilbilibili.com/").is_none());
    }

    #[test]
    fn origin_only_keeps_root() {
        assert_eq!(
            origin("https://v.qq.com/x/cover/abc.html").as_deref(),
            Some("https://v.qq.com/")
        );
        assert_eq!(origin("ftp://v.qq.com/"), None);
        assert_eq!(origin("https://example.com/"), None);
    }

    #[test]
    fn home_detection() {
        assert!(is_site_home("https://v.qq.com", "https://v.qq.com"));
        assert!(is_site_home("https://v.qq.com/", "https://v.qq.com/"));
        assert!(is_site_home("https://v.qq.com/?a=1", "https://v.qq.com"));
        assert!(!is_site_home(
            "https://v.qq.com/x/cover/a.html",
            "https://v.qq.com"
        ));
        assert!(!is_site_home("https://www.iqiyi.com/", "https://v.qq.com"));
    }

    #[test]
    fn generated_markup_contains_every_site() {
        let menu = menu_items();
        let cards = launcher_cards();
        for site in SITES {
            assert!(menu.contains(&format!("data-site=\"{}\"", site.key)));
            assert!(cards.contains(&format!("data-home=\"{}\"", site.home)));
        }
        assert!(json().starts_with('['));
    }
}
