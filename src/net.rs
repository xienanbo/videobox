//! 极简 WinHTTP 客户端，供更新检查和图标抓取共用。
//!
//! 只支持 GET；默认要求 HTTPS（本机回环地址除外），可选使用系统代理
//! （环境变量或 WinINET 配置，Clash 等工具通常写在这里），并把响应体
//! 增量交给调用方，避免整包驻留内存。

#![allow(unsafe_op_in_unsafe_fn)]

use std::ptr::null_mut;

use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW,
};

use crate::util::wide;

pub struct Url {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl Url {
    pub fn parse(s: &str) -> Result<Self, String> {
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
            Some((h, p)) => (h.to_string(), p.parse::<u16>().map_err(|_| "URL 端口非法")?),
            None => (hostport.to_string(), if secure { 443 } else { 80 }),
        };
        if host.is_empty() || host.chars().any(|c| c.is_whitespace()) {
            return Err("URL 主机名为空".into());
        }
        Ok(Self {
            secure,
            host,
            port,
            path: path.to_string(),
        })
    }
}

pub fn is_loopback(host: &str) -> bool {
    host.eq_ignore_ascii_case("127.0.0.1") || host.eq_ignore_ascii_case("localhost")
}

#[derive(Clone, Copy)]
pub enum ProxyMode {
    /// 只用 `netsh winhttp` 的机器级代理
    Default,
    /// 环境变量 / WinINET（系统“Internet 选项”）里的代理
    System,
}

#[derive(Clone, Copy)]
pub enum RedirectPolicy {
    /// 跟随重定向
    Always,
    /// 允许 https→https，但禁止 https→http 降级
    DisallowHttpsToHttp,
}

#[derive(Clone, Copy)]
pub struct Timeouts {
    pub resolve: i32,
    pub connect: i32,
    pub send: i32,
    pub receive: i32,
}

impl Timeouts {
    pub const NORMAL: Self = Self {
        resolve: 5_000,
        connect: 10_000,
        send: 30_000,
        receive: 30_000,
    };
    pub const SHORT: Self = Self {
        resolve: 3_000,
        connect: 8_000,
        send: 15_000,
        receive: 15_000,
    };
}

pub struct GetOptions<'a> {
    pub headers: &'a str,
    /// 响应体上限（字节）
    pub max_bytes: usize,
    pub proxy: ProxyMode,
    pub redirect: RedirectPolicy,
    pub timeouts: Timeouts,
    /// 重定向后的最终主机校验；None 表示只依赖 HTTPS 限制
    pub final_host_ok: Option<fn(&str) -> bool>,
}

impl<'a> GetOptions<'a> {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            headers: "",
            max_bytes,
            proxy: ProxyMode::Default,
            redirect: RedirectPolicy::Always,
            timeouts: Timeouts::NORMAL,
            final_host_ok: None,
        }
    }
}

struct WinHandle(*mut std::ffi::c_void);

impl Drop for WinHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

/// 发起 GET，响应体按块交给 `sink`；状态码非 200、超过上限或校验失败都返回错误。
pub fn get(
    url: &str,
    opts: &GetOptions<'_>,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let u = Url::parse(url)?;
    if !u.secure && !is_loopback(&u.host) {
        return Err("只允许 https 地址".into());
    }

    unsafe {
        let agent = wide(&format!("VideoBox/{}", crate::VERSION));
        let proxy = match opts.proxy {
            ProxyMode::System => system_proxy(),
            ProxyMode::Default => None,
        };
        let proxy_w = proxy.as_ref().map(|(p, _)| wide(p));
        let bypass_w = proxy.as_ref().map(|(_, b)| wide(b));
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
        WinHttpSetTimeouts(
            session,
            opts.timeouts.resolve,
            opts.timeouts.connect,
            opts.timeouts.send,
            opts.timeouts.receive,
        );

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

        let redirect: u32 = match opts.redirect {
            RedirectPolicy::Always => WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS,
            RedirectPolicy::DisallowHttpsToHttp => {
                WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP
            }
        };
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

        let headers = wide(opts.headers);
        let (hdr_ptr, hdr_len) = if opts.headers.is_empty() {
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

        let status = query_u32(
            request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
        )
        .unwrap_or(0);
        if status != 200 {
            return Err(format!("HTTP {status}"));
        }

        if let (Some(check), Some(final_url)) = (opts.final_host_ok, query_url(request))
            && let Ok(fu) = Url::parse(&final_url)
        {
            let h = fu.host.to_ascii_lowercase();
            if !check(&h) {
                return Err(format!("重定向到不允许的域名: {h}"));
            }
        }

        let mut buf = vec![0u8; 64 * 1024];
        let mut total: usize = 0;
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
            total = total.saturating_add(n as usize);
            if total > opts.max_bytes {
                return Err("响应超过大小上限".into());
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
    (r != 0).then_some(value)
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

/// WinHTTP 的 DEFAULT_PROXY 只认 `netsh winhttp` 的机器级代理，不认 Clash 等工具
/// 写在 WinINET（Internet 选项）里的代理。GitHub 的 release 资产域名直连会被重置，
/// 所以显式读取环境变量 / WinINET 配置，作为 NAMED_PROXY 传给 WinHTTP。
pub fn system_proxy() -> Option<(String, String)> {
    for key in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if let Ok(v) = std::env::var(key)
            && let Some(p) = normalize_proxy(&v)
        {
            return Some((p, "127.0.0.1;localhost;<local>".into()));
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
    v.trim()
        .trim_end_matches('/')
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .to_string()
}

fn reg_dword(
    root: windows_sys::Win32::System::Registry::HKEY,
    sub: &str,
    name: &str,
) -> Option<u32> {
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

fn reg_sz(
    root: windows_sys::Win32::System::Registry::HKEY,
    sub: &str,
    name: &str,
) -> Option<String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_parsing() {
        let u = Url::parse("https://api.github.com/repos/x/y/releases/latest").unwrap();
        assert!(u.secure);
        assert_eq!(u.host, "api.github.com");
        assert_eq!(u.port, 443);
        assert_eq!(u.path, "/repos/x/y/releases/latest");

        let u = Url::parse("http://127.0.0.1:8080/a").unwrap();
        assert!(!u.secure);
        assert_eq!(u.port, 8080);
        assert!(Url::parse("file:///c:/x").is_err());
        assert!(Url::parse("https://user@host/x").is_err());
    }

    #[test]
    fn proxy_normalization() {
        assert_eq!(
            normalize_proxy("http://127.0.0.1:7897/").as_deref(),
            Some("127.0.0.1:7897")
        );
        assert_eq!(
            normalize_proxy("127.0.0.1:7897").as_deref(),
            Some("127.0.0.1:7897")
        );
        assert_eq!(
            normalize_proxy("http=127.0.0.1:1;https=127.0.0.1:2").as_deref(),
            Some("127.0.0.1:2")
        );
        assert_eq!(normalize_proxy("  "), None);
    }
}
