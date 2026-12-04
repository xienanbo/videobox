//! 站点图标：启动时异步抓取各站点自己的 favicon / touch icon，缓存到本地，
//! 以 data URI 注入启动页和抽屉；取不到时前端继续用文字色块兜底。
//!
//! 缓存目录：%LOCALAPPDATA%\VideoBox\icons\<key>.bin
//! 只访问内置的固定 https 地址，不跟随 https→http 降级重定向。

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::ptr::null_mut;

use tao::event_loop::EventLoopProxy;
use windows_sys::Win32::Networking::WinHttp::*;

use crate::UserEvent;

const MAX_ICON: usize = 512 * 1024;

struct Site {
    key: &'static str,
    /// 按优先级尝试；第一个返回合法图片的地址会被缓存
    urls: &'static [&'static str],
}

const SITES: &[Site] = &[
    Site {
        key: "qq",
        urls: &[
            "https://vfiles.gtimg.cn/wuji_dashboard/xy/starter/4ea79867.png",
            "https://v.qq.com/favicon.ico",
        ],
    },
    Site {
        key: "iqiyi",
        urls: &["https://www.iqiyi.com/favicon.ico"],
    },
    Site {
        key: "youku",
        urls: &["https://www.youku.com/favicon.ico"],
    },
    Site {
        key: "bilibili",
        urls: &[
            "https://i0.hdslb.com/bfs/static/jinkela/long/images/512.png",
            "https://www.bilibili.com/favicon.ico",
        ],
    },
    Site {
        key: "mgtv",
        urls: &[
            "https://static.hitv.com/pc/icons/icon_64x64.1b7ca7.png",
            "https://www.mgtv.com/favicon.ico",
        ],
    },
];

pub fn cache_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("VideoBox")
        .join("icons")
}

fn cache_file(key: &str) -> PathBuf {
    cache_dir().join(format!("{key}.bin"))
}

/// 读取本地缓存，返回 key -> data URI。
pub fn load_all() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for site in SITES {
        let Ok(bytes) = fs::read(cache_file(site.key)) else { continue };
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

pub fn apply_script(map: &BTreeMap<String, String>) -> String {
    format!("window.__vbSetIcons&&window.__vbSetIcons({})", json(map))
}

/// 每次启动在后台刷新一遍，内容有变化才回推给界面。
pub fn refresh_async(proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        let mut changed = false;
        for site in SITES {
            for url in site.urls {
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
    let dir = cache_dir();
    if fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let path = cache_file(key);
    if let Ok(old) = fs::read(&path) {
        if old == bytes {
            return false;
        }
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
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { T[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct Handle(*mut core::ffi::c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0); }
        }
    }
}

/// 极简 GET：只支持内置的 https 地址，无端口，最多读 MAX_ICON 字节。
fn http_get(url: &str) -> Result<Vec<u8>, String> {
    let (scheme, rest) = url.split_once("://").ok_or("URL 缺少协议")?;
    if !scheme.eq_ignore_ascii_case("https") {
        return Err("只允许 https".into());
    }
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if host.is_empty() || host.contains('@') || host.contains(':') {
        return Err("主机名非法".into());
    }

    unsafe {
        let agent = wide(&format!("VideoBox/{}", env!("CARGO_PKG_VERSION")));
        let session = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        if session.is_null() {
            return Err("WinHttpOpen 失败".into());
        }
        let _session = Handle(session);
        WinHttpSetTimeouts(session, 3000, 8000, 15000, 15000);

        let host_w = wide(host);
        let connect = WinHttpConnect(session, host_w.as_ptr(), 443, 0);
        if connect.is_null() {
            return Err("WinHttpConnect 失败".into());
        }
        let _connect = Handle(connect);

        let verb = wide("GET");
        let path_w = wide(path);
        let request = WinHttpOpenRequest(
            connect,
            verb.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if request.is_null() {
            return Err("WinHttpOpenRequest 失败".into());
        }
        let _request = Handle(request);

        let redirect: u32 = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
        WinHttpSetOption(
            request,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &redirect as *const u32 as *const _,
            4,
        );
        let protos: u32 =
            WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
        WinHttpSetOption(
            request,
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            &protos as *const u32 as *const _,
            4,
        );

        if WinHttpSendRequest(request, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) == 0 {
            return Err("WinHttpSendRequest 失败".into());
        }
        if WinHttpReceiveResponse(request, null_mut()) == 0 {
            return Err("WinHttpReceiveResponse 失败".into());
        }

        let mut status: u32 = 0;
        let mut len: u32 = 4;
        if WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut u32 as *mut _,
            &mut len,
            null_mut(),
        ) == 0
            || status != 200
        {
            return Err(format!("HTTP {status}"));
        }

        let mut out: Vec<u8> = Vec::new();
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            let mut n: u32 = 0;
            if WinHttpReadData(request, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut n) == 0
            {
                return Err("WinHttpReadData 失败".into());
            }
            if n == 0 {
                break;
            }
            if out.len() + n as usize > MAX_ICON {
                return Err("图标超过大小上限".into());
            }
            out.extend_from_slice(&buf[..n as usize]);
        }
        Ok(out)
    }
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
