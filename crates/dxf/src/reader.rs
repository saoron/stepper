//! Group-code / value pairs from ASCII or binary DXF.

use std::borrow::Cow;

const BINARY_SENTINEL: &[u8] = b"AutoCAD Binary DXF\r\n\x1a\0";

#[derive(Clone, Copy, Debug)]
pub enum Val<'a> {
    /// ASCII value line (or a binary string), undecoded.
    Text(&'a [u8]),
    F64(f64),
    Int(i64),
}

#[derive(Clone, Copy, Debug)]
pub struct Pair<'a> {
    pub code: i32,
    pub val: Val<'a>,
}

impl<'a> Pair<'a> {
    pub fn f(&self) -> f64 {
        match self.val {
            Val::F64(v) => v,
            Val::Int(v) => v as f64,
            Val::Text(t) => parse_f64(t),
        }
    }

    pub fn i(&self) -> i64 {
        match self.val {
            Val::Int(v) => v,
            Val::F64(v) => v as i64,
            Val::Text(t) => parse_i64(t),
        }
    }

    pub fn raw(&self) -> &'a [u8] {
        match self.val {
            Val::Text(t) => t,
            _ => b"",
        }
    }

    /// The value as text: UTF-8, or Windows-1252 for older files.
    pub fn s(&self) -> Cow<'a, str> {
        decode(self.raw())
    }

    pub fn is(&self, code: i32, value: &[u8]) -> bool {
        self.code == code && self.raw() == value
    }
}

pub fn decode(b: &[u8]) -> Cow<'_, str> {
    match std::str::from_utf8(b) {
        Ok(s) => Cow::Borrowed(s),
        // Pre-2007 files are in the drawing's code page; 1252 covers the
        // common case, and every byte maps to something.
        Err(_) => Cow::Owned(b.iter().map(|&c| cp1252(c)).collect()),
    }
}

fn cp1252(c: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match c {
        0x80..=0x9f => HIGH[(c - 0x80) as usize],
        _ => c as char,
    }
}

fn trim(b: &[u8]) -> &[u8] {
    let s = b.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(b.len());
    let e = b.iter().rposition(|c| !c.is_ascii_whitespace()).map_or(s, |e| e + 1);
    &b[s..e.max(s)]
}

fn parse_f64(t: &[u8]) -> f64 {
    let t = trim(t);
    std::str::from_utf8(t)
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0)
}

fn parse_i64(t: &[u8]) -> i64 {
    let t = trim(t);
    let s = std::str::from_utf8(t).unwrap_or("0");
    s.parse::<i64>()
        .ok()
        .or_else(|| s.parse::<f64>().ok().map(|f| f as i64))
        .unwrap_or(0)
}

pub fn is_binary(buf: &[u8]) -> bool {
    buf.starts_with(BINARY_SENTINEL)
}

/// Quick sniff: a DXF starts with group code 0 then SECTION (an optional
/// 999 comment first), or with the binary sentinel.
pub fn is_dxf(buf: &[u8]) -> bool {
    if is_binary(buf) {
        return true;
    }
    let mut r = Reader::new(&buf[..buf.len().min(4096)]);
    loop {
        match r.next() {
            Some(p) if p.code == 999 => continue,
            Some(p) => return p.is(0, b"SECTION"),
            None => return false,
        }
    }
}

pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    binary: bool,
    /// Binary R12 files use one-byte group codes.
    short_codes: bool,
    peeked: Option<Pair<'a>>,
    pub line: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Reader<'a> {
        let binary = is_binary(buf);
        let mut pos = 0;
        let mut short_codes = false;
        if binary {
            pos = BINARY_SENTINEL.len();
            short_codes = buf.get(pos + 1).is_some_and(|&b| b != 0);
        } else if buf.starts_with(b"\xef\xbb\xbf") {
            pos = 3;
        }
        Reader {
            buf,
            pos,
            binary,
            short_codes,
            peeked: None,
            line: 0,
        }
    }

    pub fn peek(&mut self) -> Option<Pair<'a>> {
        if self.peeked.is_none() {
            self.peeked = self.read();
        }
        self.peeked
    }

    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<Pair<'a>> {
        self.peeked.take().or_else(|| self.read())
    }

    fn read(&mut self) -> Option<Pair<'a>> {
        if self.binary {
            self.read_binary()
        } else {
            self.read_ascii()
        }
    }

    fn line(&mut self) -> Option<&'a [u8]> {
        if self.pos >= self.buf.len() {
            return None;
        }
        let rest = &self.buf[self.pos..];
        let end = memchr::memchr(b'\n', rest).unwrap_or(rest.len());
        self.pos += (end + 1).min(rest.len());
        self.line += 1;
        let mut l = &rest[..end];
        if l.last() == Some(&b'\r') {
            l = &l[..l.len() - 1];
        }
        Some(l)
    }

    fn read_ascii(&mut self) -> Option<Pair<'a>> {
        let code_line = self.line()?;
        let code = parse_i64(code_line) as i32;
        let val = self.line().unwrap_or(b"");
        Some(Pair {
            code,
            val: Val::Text(val),
        })
    }

    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let b = self.buf.get(self.pos..self.pos + n)?;
        self.pos += n;
        Some(b)
    }

    fn read_binary(&mut self) -> Option<Pair<'a>> {
        let code = if self.short_codes {
            match self.bytes(1)?[0] {
                255 => i16::from_le_bytes(self.bytes(2)?.try_into().ok()?) as i32,
                c => c as i32,
            }
        } else {
            u16::from_le_bytes(self.bytes(2)?.try_into().ok()?) as i32
        };
        let val = match code {
            10..=59 | 110..=149 | 210..=239 | 460..=469 | 1010..=1059 => {
                Val::F64(f64::from_le_bytes(self.bytes(8)?.try_into().ok()?))
            }
            60..=79 | 170..=179 | 270..=289 | 370..=389 | 400..=409 | 1060..=1070 => {
                Val::Int(i16::from_le_bytes(self.bytes(2)?.try_into().ok()?) as i64)
            }
            90..=99 | 420..=429 | 440..=459 | 1071 => {
                Val::Int(i32::from_le_bytes(self.bytes(4)?.try_into().ok()?) as i64)
            }
            160..=169 => Val::Int(i64::from_le_bytes(self.bytes(8)?.try_into().ok()?)),
            290..=299 => Val::Int(self.bytes(1)?[0] as i64),
            310..=319 | 1004 => {
                let n = self.bytes(1)?[0] as usize;
                Val::Text(self.bytes(n)?)
            }
            _ => {
                let rest = &self.buf[self.pos..];
                let end = memchr::memchr(0, rest)?;
                self.pos += end + 1;
                Val::Text(&rest[..end])
            }
        };
        Some(Pair { code, val })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_pairs() {
        let src = b"999\r\ncomment\r\n  0\r\nSECTION\r\n  2\r\nENTITIES\r\n 10\r\n1.5\r\n 62\r\n   7\r\n";
        assert!(is_dxf(src));
        let mut r = Reader::new(src);
        assert_eq!(r.next().unwrap().code, 999);
        assert!(r.next().unwrap().is(0, b"SECTION"));
        assert_eq!(r.next().unwrap().s(), "ENTITIES");
        assert_eq!(r.next().unwrap().f(), 1.5);
        assert_eq!(r.next().unwrap().i(), 7);
        assert!(r.next().is_none());
    }

    #[test]
    fn binary_pairs() {
        let mut b = BINARY_SENTINEL.to_vec();
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(b"SECTION\0");
        b.extend_from_slice(&10u16.to_le_bytes());
        b.extend_from_slice(&2.5f64.to_le_bytes());
        b.extend_from_slice(&62u16.to_le_bytes());
        b.extend_from_slice(&3i16.to_le_bytes());
        assert!(is_dxf(&b));
        let mut r = Reader::new(&b);
        assert!(r.next().unwrap().is(0, b"SECTION"));
        assert_eq!(r.next().unwrap().f(), 2.5);
        assert_eq!(r.next().unwrap().i(), 3);
        assert!(r.next().is_none());
    }

    #[test]
    fn legacy_code_page() {
        assert_eq!(decode(b"\xb1 0.1"), "± 0.1");
        assert_eq!(decode("Ø5".as_bytes()), "Ø5");
    }
}
