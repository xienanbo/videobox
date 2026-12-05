//! 与业务无关的小工具。

/// 转成以 NUL 结尾的 UTF-16，供 Win32 宽字符 API 使用。
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_appends_nul() {
        assert_eq!(wide("ab"), vec![0x61, 0x62, 0]);
        assert_eq!(wide("中"), vec![0x4e2d, 0]);
    }
}
