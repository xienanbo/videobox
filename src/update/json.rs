//! 只够解析 GitHub Release 响应的小型 JSON 解析器（不引入 serde）。

#[derive(Debug)]
#[allow(dead_code)]
pub enum J {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl J {
    pub fn get(&self, key: &str) -> Option<&J> {
        if let J::Obj(m) = self {
            m.iter().find(|(k, _)| k == key).map(|(_, v)| v)
        } else {
            None
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        if let J::Str(s) = self { Some(s) } else { None }
    }
    pub fn as_f64(&self) -> Option<f64> {
        if let J::Num(n) = self { Some(*n) } else { None }
    }
    pub fn as_arr(&self) -> Option<&[J]> {
        if let J::Arr(a) = self { Some(a) } else { None }
    }
}

pub fn parse(s: &str) -> Result<J, String> {
    let mut p = Parser {
        b: s.as_bytes(),
        i: 0,
    };
    p.ws();
    let v = p.value(0)?;
    p.ws();
    if p.i != p.b.len() {
        return Err(format!("JSON 末尾有多余内容 @{}", p.i));
    }
    Ok(v)
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\r' | b'\n') {
            self.i += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }
    fn value(&mut self, depth: usize) -> Result<J, String> {
        if depth > 64 {
            return Err("JSON 嵌套过深".into());
        }
        self.ws();
        match self.peek() {
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => Ok(J::Str(self.string()?)),
            Some(b't') => {
                self.literal("true")?;
                Ok(J::Bool(true))
            }
            Some(b'f') => {
                self.literal("false")?;
                Ok(J::Bool(false))
            }
            Some(b'n') => {
                self.literal("null")?;
                Ok(J::Null)
            }
            Some(b'-') | Some(b'0'..=b'9') => self.number(),
            _ => Err(format!("JSON 非法字符 @{}", self.i)),
        }
    }
    fn object(&mut self, depth: usize) -> Result<J, String> {
        self.i += 1;
        let mut m = Vec::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Ok(J::Obj(m));
        }
        loop {
            self.ws();
            let k = self.string()?;
            self.ws();
            if self.peek() != Some(b':') {
                return Err(format!("JSON 缺少冒号 @{}", self.i));
            }
            self.i += 1;
            let v = self.value(depth + 1)?;
            m.push((k, v));
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    break;
                }
                _ => return Err(format!("JSON 对象未闭合 @{}", self.i)),
            }
        }
        Ok(J::Obj(m))
    }
    fn array(&mut self, depth: usize) -> Result<J, String> {
        self.i += 1;
        let mut a = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            return Ok(J::Arr(a));
        }
        loop {
            let v = self.value(depth + 1)?;
            a.push(v);
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    break;
                }
                _ => return Err(format!("JSON 数组未闭合 @{}", self.i)),
            }
        }
        Ok(J::Arr(a))
    }
    fn string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err(format!("JSON 需要字符串 @{}", self.i));
        }
        self.i += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let c = self.peek().ok_or("JSON 字符串未闭合")?;
            self.i += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let e = self.peek().ok_or("JSON 转义未结束")?;
                    self.i += 1;
                    match e {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'/' => out.push(b'/'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let hi = self.hex4()?;
                            let cp = if (0xD800..=0xDBFF).contains(&hi) {
                                if self.peek() == Some(b'\\') {
                                    self.i += 1;
                                    if self.peek() != Some(b'u') {
                                        return Err("JSON 代理对非法".into());
                                    }
                                    self.i += 1;
                                    let lo = self.hex4()?;
                                    if (0xDC00..=0xDFFF).contains(&lo) {
                                        0x10000
                                            + (((hi - 0xD800) as u32) << 10)
                                            + (lo - 0xDC00) as u32
                                    } else {
                                        0xFFFD
                                    }
                                } else {
                                    0xFFFD
                                }
                            } else {
                                hi as u32
                            };
                            let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
                            let mut tmp = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut tmp).as_bytes());
                        }
                        _ => return Err(format!("JSON 未知转义 @{}", self.i)),
                    }
                }
                c if c < 0x20 => return Err("JSON 字符串含控制字符".into()),
                c => out.push(c),
            }
        }
        String::from_utf8(out).map_err(|_| "JSON 字符串不是 UTF-8".into())
    }
    fn hex4(&mut self) -> Result<u16, String> {
        if self.i + 4 > self.b.len() {
            return Err("JSON \\u 转义不完整".into());
        }
        let s =
            std::str::from_utf8(&self.b[self.i..self.i + 4]).map_err(|_| "JSON \\u 转义非法")?;
        let v = u16::from_str_radix(s, 16).map_err(|_| "JSON \\u 转义非法")?;
        self.i += 4;
        Ok(v)
    }
    fn literal(&mut self, s: &str) -> Result<(), String> {
        if self.b[self.i..].starts_with(s.as_bytes()) {
            self.i += s.len();
            Ok(())
        } else {
            Err(format!("JSON 非法字面量 @{}", self.i))
        }
    }
    fn number(&mut self) -> Result<J, String> {
        let start = self.i;
        while let Some(c) = self.peek() {
            if matches!(c, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                self.i += 1;
            } else {
                break;
            }
        }
        let s = std::str::from_utf8(&self.b[start..self.i]).map_err(|_| "JSON 数字非法")?;
        let n = s.parse::<f64>().map_err(|_| "JSON 数字非法")?;
        Ok(J::Num(n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_response() {
        let s = r#"{
          "tag_name": "v1.2.3",
          "assets": [
            {"name": "VideoBox-Setup.exe", "size": 123, "digest": "sha256:aa", "browser_download_url": "https://github.com/x/y/releases/download/v1.2.3/VideoBox-Setup.exe"}
          ]
        }"#;
        let v = parse(s).unwrap();
        assert_eq!(v.get("tag_name").unwrap().as_str(), Some("v1.2.3"));
        let a = &v.get("assets").unwrap().as_arr().unwrap()[0];
        assert_eq!(a.get("name").unwrap().as_str(), Some("VideoBox-Setup.exe"));
        assert_eq!(a.get("size").unwrap().as_f64(), Some(123.0));
    }

    #[test]
    fn escapes() {
        let v = parse(r#"{"a":"x\n中😀"}"#).unwrap();
        assert_eq!(v.get("a").unwrap().as_str(), Some("x\n中😀"));
    }

    #[test]
    fn rejects_trailing_garbage() {
        assert!(parse("{} x").is_err());
        assert!(parse("[1,]").is_err());
    }
}
