//! 站点图标：启动时异步抓取各站点自己的 favicon / touch icon，缓存到本地，
//! 以 data URI 注入启动页和菜单；取不到时前端继续用文字色块兜底。
//!
//! 缓存目录：`%LOCALAPPDATA%\VideoBox\icons\<key>.bin`
//! 只访问 [`SITES`](crate::sites::SITES) 里的固定 https 地址，不跟随 https→http 降级重定向。

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use tao::event_loop::EventLoopProxy;

use crate::app::UserEvent;
use crate::config;
use crate::net::{self, GetOptions, RedirectPolicy, Timeouts};
use crate::sites;

const MAX_ICON: usize = 512 * 1024;

fn cache_file(key: &str) -> PathBuf {
    config::icon_dir().join(format!("{key}.bin"))
}

/// 读取本地缓存，返回 key -> data URI。
pub fn load_all() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for site in sites::SITES {
        let Ok(bytes) = fs::read(cache_file(site.key)) else {
            continue;
        };
        if bytes.len() > MAX_ICON {
            continue;
        }
        if let Some(mime) = sniff(&bytes) {
            map.insert(site.key.to_string(), data_uri(mime, &bytes));
        }
    }
    map
}

/// 转成可嵌入 JS 的对象字面量。data URI 只含 base64 和 `;:,/` 等安全字符。
pub fn json(map: &BTreeMap<String, String>) -> String {
    let mut out = String::from("{");
    for (i, (k, v)) in map.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(k);
        out.push_str("\":\"");
        out.push_str(v);
        out.push('"');
    }
    out.push('}');
    out
}

/// 每次启动在后台刷新一遍，内容有变化才回推给界面。
pub fn refresh_async(proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        let mut changed = false;
        for site in sites::SITES {
            for url in site.icons {
                let Ok(bytes) = http_get(url) else { continue };
                if bytes.len() > MAX_ICON || sniff(&bytes).is_none() {
                    continue;
                }
                if write_icon(site.key, &bytes) {
                    changed = true;
                }
                break;
            }
        }
        if changed {
            let _ = proxy.send_event(UserEvent::IconsUpdated(load_all()));
        }
    });
}

fn write_icon(key: &str, bytes: &[u8]) -> bool {
    let dir = config::icon_dir();
    if fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let path = cache_file(key);
    if fs::read(&path).is_ok_and(|old| old == bytes) {
        return false;
    }
    let tmp = dir.join(format!("{key}.bin.tmp"));
    if fs::write(&tmp, bytes).is_err() {
        return false;
    }
    let _ = fs::remove_file(&path);
    fs::rename(&tmp, &path).is_ok()
}

fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some("image/png")
    } else if b.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        Some("image/x-icon")
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else if b.len() < MAX_ICON
        && (b.starts_with(b"<svg") || b.starts_with(b"<?xml"))
        && b.windows(4).any(|w| w == b"<svg")
    {
        Some("image/svg+xml")
    } else {
        None
    }
}

fn data_uri(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", b64(bytes))
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// 极简 GET：只支持内置的 https 地址，最多读 MAX_ICON 字节。
fn http_get(url: &str) -> Result<Vec<u8>, String> {
    let mut out: Vec<u8> = Vec::new();
    let mut opts = GetOptions::new(MAX_ICON);
    opts.redirect = RedirectPolicy::DisallowHttpsToHttp;
    opts.timeouts = Timeouts::SHORT;
    net::get(url, &opts, &mut |chunk| {
        out.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_known() {
        assert_eq!(b64(b"Man"), "TWFu");
        assert_eq!(b64(b"Ma"), "TWE=");
        assert_eq!(b64(b"M"), "TQ==");
        assert_eq!(b64(b""), "");
    }

    #[test]
    fn sniff_types() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\nxxxx"), Some("image/png"));
        assert_eq!(sniff(b"\x00\x00\x01\x00xxxx"), Some("image/x-icon"));
        assert_eq!(sniff(b"<html>"), None);
    }
}
