//! Byte-level scanning of the DATA section and a cursor over entity parameters.
//!
//! No tokens are materialized: entity bodies are parsed in place, in
//! parallel, straight into typed entities.

use memchr::{memchr, memchr2};

/// One `#id = BODY;` record; `body` is the byte range of BODY.
#[derive(Clone, Copy, Debug)]
pub struct Record {
    pub id: u32,
    pub start: u32,
    pub end: u32,
}

/// Characters of an entity / type keyword.
static IDENT: [bool; 256] = {
    let mut t = [false; 256];
    let mut c = 0;
    while c < 256 {
        t[c] = (c as u8).is_ascii_alphanumeric() || c == b'_' as usize;
        c += 1;
    }
    t
};

#[inline]
fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\n' | b'\r' | b'\t' | b'\x0c')
}

/// Locate the DATA section: returns (start, end) byte offsets.
pub fn data_section(buf: &[u8]) -> Option<(usize, usize)> {
    let start = memchr::memmem::find(buf, b"DATA;")? + 5;
    let end = memchr::memmem::rfind(buf, b"ENDSEC;")
        .filter(|&e| e > start)
        .unwrap_or(buf.len());
    Some((start, end))
}

/// Split [start, end) into roughly `n` chunks whose boundaries fall on record starts.
pub fn split_chunks(buf: &[u8], start: usize, end: usize, n: usize) -> Vec<(usize, usize)> {
    let len = end - start;
    if n <= 1 || len < 1 << 20 {
        return vec![(start, end)];
    }
    let mut cuts = vec![start];
    for k in 1..n {
        let mut p = start + len * k / n;
        // Advance to a line beginning with `#<digits>\s*=`.
        loop {
            let Some(nl) = memchr(b'\n', &buf[p..end]) else {
                p = end;
                break;
            };
            p += nl + 1;
            if p >= end {
                break;
            }
            if buf[p] == b'#' {
                let mut q = p + 1;
                while q < end && buf[q].is_ascii_digit() {
                    q += 1;
                }
                while q < end && (buf[q] == b' ' || buf[q] == b'\t') {
                    q += 1;
                }
                if q > p + 1 && q < end && buf[q] == b'=' {
                    break;
                }
            }
        }
        if p > *cuts.last().unwrap() && p < end {
            cuts.push(p);
        }
    }
    cuts.push(end);
    cuts.windows(2).map(|w| (w[0], w[1])).collect()
}

/// Scan records in [start, end). Calls `f` for each.
pub fn scan(buf: &[u8], start: usize, end: usize, mut f: impl FnMut(Record)) {
    let mut i = start;
    while i < end {
        // Skip whitespace / comments.
        let b = buf[i];
        if is_ws(b) {
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < end && buf[i + 1] == b'*' {
            i = match memchr::memmem::find(&buf[i + 2..end], b"*/") {
                Some(k) => i + 2 + k + 2,
                None => end,
            };
            continue;
        }
        if b != b'#' {
            // Not a record (e.g. ENDSEC); skip to next ';'.
            match memchr(b';', &buf[i..end]) {
                Some(k) => {
                    i += k + 1;
                    continue;
                }
                None => break,
            }
        }
        i += 1;
        let mut id: u64 = 0;
        while i < end && buf[i].is_ascii_digit() {
            id = id * 10 + (buf[i] - b'0') as u64;
            i += 1;
        }
        while i < end && is_ws(buf[i]) {
            i += 1;
        }
        if i >= end || buf[i] != b'=' {
            continue;
        }
        i += 1;
        while i < end && is_ws(buf[i]) {
            i += 1;
        }
        let body_start = i;
        // Find terminating ';' outside strings.
        loop {
            match memchr2(b';', b'\'', &buf[i..end]) {
                Some(k) => {
                    i += k;
                    if buf[i] == b';' {
                        break;
                    }
                    // String: skip to closing quote ('' is an escaped quote).
                    i += 1;
                    loop {
                        match memchr(b'\'', &buf[i..end]) {
                            Some(k) => {
                                i += k + 1;
                                if i < end && buf[i] == b'\'' {
                                    i += 1;
                                    continue;
                                }
                                break;
                            }
                            None => {
                                i = end;
                                break;
                            }
                        }
                    }
                }
                None => {
                    i = end;
                    break;
                }
            }
            if i >= end {
                break;
            }
        }
        if id <= u32::MAX as u64 {
            f(Record {
                id: id as u32,
                start: body_start as u32,
                end: i.min(end) as u32,
            });
        }
        i += 1;
    }
}

/// Cursor over a parameter list. Every `take_*` consumes one parameter and
/// the comma after it; on a type mismatch it returns `None` but still skips
/// the parameter so the caller can continue.
pub struct P<'a> {
    pub b: &'a [u8],
    pub i: usize,
}

impl<'a> P<'a> {
    #[inline]
    pub fn new(b: &'a [u8]) -> Self {
        P { b, i: 0 }
    }

    #[inline]
    pub fn ws(&mut self) {
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if is_ws(c) {
                self.i += 1;
            } else if c == b'/' && self.b.get(self.i + 1) == Some(&b'*') {
                match memchr::memmem::find(&self.b[self.i + 2..], b"*/") {
                    Some(k) => self.i += 2 + k + 2,
                    None => self.i = self.b.len(),
                }
            } else {
                break;
            }
        }
    }

    #[inline]
    pub fn peek(&mut self) -> u8 {
        self.ws();
        *self.b.get(self.i).unwrap_or(&0)
    }

    #[inline]
    fn sep(&mut self) {
        self.ws();
        if self.i < self.b.len() && self.b[self.i] == b',' {
            self.i += 1;
        }
    }

    /// Read an upper-case keyword (entity or type name).
    #[inline]
    pub fn keyword(&mut self) -> &'a [u8] {
        self.ws();
        let b = self.b;
        let s = self.i;
        let mut i = s;
        while i < b.len() && IDENT[b[i] as usize] {
            i += 1;
        }
        self.i = i;
        &b[s..i]
    }

    #[inline]
    pub fn open(&mut self) -> bool {
        if self.peek() == b'(' {
            self.i += 1;
            true
        } else {
            false
        }
    }

    /// Consume ')' and a following comma.
    #[inline]
    pub fn close(&mut self) {
        if self.peek() == b')' {
            self.i += 1;
        }
        self.sep();
    }

    #[inline]
    pub fn at_close(&mut self) -> bool {
        let c = self.peek();
        c == b')' || c == 0
    }

    /// Skip one parameter of any kind.
    pub fn skip(&mut self) {
        match self.peek() {
            b'\'' => {
                self.string_raw();
            }
            b'"' => {
                self.i += 1;
                while self.i < self.b.len() && self.b[self.i] != b'"' {
                    self.i += 1;
                }
                self.i += 1;
            }
            b'(' => {
                let mut depth = 0i32;
                while self.i < self.b.len() {
                    match self.b[self.i] {
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                self.i += 1;
                                break;
                            }
                        }
                        b'\'' => {
                            self.string_raw();
                            continue;
                        }
                        _ => {}
                    }
                    self.i += 1;
                }
            }
            c if c.is_ascii_alphabetic() => {
                // Typed parameter NAME(...)
                self.keyword();
                if self.peek() == b'(' {
                    self.skip();
                    return;
                }
            }
            _ => {
                while self.i < self.b.len() && !matches!(self.b[self.i], b',' | b')') {
                    self.i += 1;
                }
            }
        }
        self.sep();
    }

    fn string_raw(&mut self) -> &'a [u8] {
        // At opening quote.
        self.i += 1;
        let s = self.i;
        loop {
            match memchr(b'\'', &self.b[self.i..]) {
                Some(k) => {
                    self.i += k + 1;
                    if self.b.get(self.i) == Some(&b'\'') {
                        self.i += 1;
                        continue;
                    }
                    return &self.b[s..self.i - 1];
                }
                None => {
                    self.i = self.b.len();
                    return &self.b[s..];
                }
            }
        }
    }

    pub fn string(&mut self) -> Option<String> {
        if self.peek() != b'\'' {
            self.skip();
            return None;
        }
        let raw = self.string_raw();
        self.sep();
        Some(decode_string(raw))
    }

    /// Entity reference `#n`; `$` / `*` give None.
    #[inline]
    pub fn eref(&mut self) -> Option<u32> {
        if self.peek() != b'#' {
            self.skip();
            return None;
        }
        self.i += 1;
        let mut v: u32 = 0;
        while self.i < self.b.len() && self.b[self.i].is_ascii_digit() {
            v = v
                .wrapping_mul(10)
                .wrapping_add((self.b[self.i] - b'0') as u32);
            self.i += 1;
        }
        self.sep();
        Some(v)
    }

    /// Real or integer; unwraps typed parameters like `LENGTH_MEASURE(1.)`.
    #[inline]
    pub fn real(&mut self) -> Option<f64> {
        let c = self.peek();
        if c.is_ascii_alphabetic() {
            self.keyword();
            if self.open() {
                let v = self.real();
                self.close();
                return v;
            }
            self.sep();
            return None;
        }
        let b = self.b;
        let s = self.i;
        let mut i = s;
        while i < b.len() && matches!(b[i], b'0'..=b'9' | b'.' | b'-' | b'+' | b'E' | b'e') {
            i += 1;
        }
        self.i = i;
        let t = &b[s..i];
        let v = if t.is_empty() { None } else { parse_f64(t) };
        if v.is_none() && t.is_empty() {
            self.skip();
            return None;
        }
        self.sep();
        v
    }

    #[inline]
    pub fn int(&mut self) -> Option<i64> {
        self.real().map(|v| v as i64)
    }

    /// Enumeration `.NAME.` -> b"NAME".
    pub fn enumv(&mut self) -> Option<&'a [u8]> {
        if self.peek() != b'.' {
            self.skip();
            return None;
        }
        self.i += 1;
        let s = self.i;
        while self.i < self.b.len() && self.b[self.i] != b'.' {
            self.i += 1;
        }
        let v = &self.b[s..self.i];
        self.i += 1;
        self.sep();
        Some(v)
    }

    pub fn boolean(&mut self) -> Option<bool> {
        match self.enumv()? {
            b"T" | b"TRUE" => Some(true),
            b"F" | b"FALSE" => Some(false),
            _ => None,
        }
    }

    /// `(a, b, c)` with each element read by `f`.
    pub fn list<T>(&mut self, mut f: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        if !self.open() {
            self.skip();
            return None;
        }
        let mut out = Vec::new();
        while !self.at_close() {
            let before = self.i;
            if let Some(v) = f(self) {
                out.push(v);
            }
            if self.i == before {
                self.skip();
                if self.i == before {
                    break;
                }
            }
        }
        self.close();
        Some(out)
    }

    pub fn refs(&mut self) -> Vec<u32> {
        self.list(|p| p.eref()).unwrap_or_default()
    }

    pub fn reals(&mut self) -> Vec<f64> {
        self.list(|p| p.real()).unwrap_or_default()
    }
}

/// Exact powers of ten representable in an f64.
const POW10: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

/// Clinger's fast path: with at most 15 significant digits and a decimal
/// exponent within ±22, mantissa and power of ten are both exact in an f64,
/// so one multiply or divide gives the correctly rounded value. Covers
/// nearly every number CAD exporters write; anything else returns `None`.
#[inline]
fn fast_f64(t: &[u8]) -> Option<f64> {
    let n = t.len();
    let mut i = 0;
    let neg = match t.first() {
        Some(b'-') => {
            i = 1;
            true
        }
        Some(b'+') => {
            i = 1;
            false
        }
        _ => false,
    };
    let mut mant: u64 = 0;
    let mut digits = 0u32;
    let mut exp: i32 = 0;
    let mut any = false;
    while i < n && t[i].is_ascii_digit() {
        let d = (t[i] - b'0') as u64;
        if mant != 0 || d != 0 {
            mant = mant * 10 + d;
            digits += 1;
            if digits > 15 {
                return None;
            }
        }
        any = true;
        i += 1;
    }
    if i < n && t[i] == b'.' {
        i += 1;
        while i < n && t[i].is_ascii_digit() {
            let d = (t[i] - b'0') as u64;
            if mant != 0 || d != 0 {
                mant = mant * 10 + d;
                digits += 1;
                if digits > 15 {
                    return None;
                }
            }
            exp -= 1;
            any = true;
            i += 1;
        }
    }
    if !any {
        return None;
    }
    if i < n && (t[i] == b'E' || t[i] == b'e') {
        i += 1;
        let eneg = match t.get(i) {
            Some(b'-') => {
                i += 1;
                true
            }
            Some(b'+') => {
                i += 1;
                false
            }
            _ => false,
        };
        let s = i;
        let mut e: i32 = 0;
        while i < n && t[i].is_ascii_digit() {
            e = e * 10 + (t[i] - b'0') as i32;
            if e > 1000 {
                return None;
            }
            i += 1;
        }
        if i == s {
            return None;
        }
        exp += if eneg { -e } else { e };
    }
    if i != n {
        return None;
    }
    let m = mant as f64;
    let v = if mant == 0 {
        0.0
    } else if exp >= 0 {
        m * *POW10.get(exp as usize)?
    } else {
        m / *POW10.get((-exp) as usize)?
    };
    Some(if neg { -v } else { v })
}

#[inline]
fn parse_f64(t: &[u8]) -> Option<f64> {
    if let Some(v) = fast_f64(t) {
        return Some(v);
    }
    parse_f64_slow(t)
}

#[cold]
fn parse_f64_slow(t: &[u8]) -> Option<f64> {
    // SAFETY: only ASCII digits/sign/dot/exponent were collected.
    let s = unsafe { std::str::from_utf8_unchecked(t) };
    s.parse::<f64>().ok().or_else(|| {
        // "1.E5" is accepted by Rust; handle oddities like "1.D5" / trailing junk.
        let s2: String = s
            .chars()
            .map(|c| if c == 'D' || c == 'd' { 'E' } else { c })
            .collect();
        s2.parse::<f64>().ok()
    })
}

/// Decode ISO 10303-21 string escapes (\X2\…\X0\, \X\hh, \S\c, '').
pub fn decode_string(raw: &[u8]) -> String {
    if !raw.iter().any(|&c| c == b'\\' || c == b'\'') {
        return String::from_utf8_lossy(raw).into_owned();
    }
    let mut out = String::new();
    let mut i = 0;
    let hex =
        |b: &[u8]| -> Option<u32> { u32::from_str_radix(std::str::from_utf8(b).ok()?, 16).ok() };
    while i < raw.len() {
        let c = raw[i];
        if c == b'\'' && raw.get(i + 1) == Some(&b'\'') {
            out.push('\'');
            i += 2;
        } else if c == b'\\' && raw[i..].starts_with(b"\\X2\\") {
            i += 4;
            let mut units = Vec::new();
            while i + 4 <= raw.len() && !raw[i..].starts_with(b"\\X0\\") {
                match hex(&raw[i..i + 4]) {
                    Some(u) => units.push(u as u16),
                    None => break,
                }
                i += 4;
            }
            out.push_str(&String::from_utf16_lossy(&units));
            if raw[i..].starts_with(b"\\X0\\") {
                i += 4;
            }
        } else if c == b'\\' && raw[i..].starts_with(b"\\X4\\") {
            i += 4;
            while i + 8 <= raw.len() && !raw[i..].starts_with(b"\\X0\\") {
                if let Some(ch) = hex(&raw[i..i + 8]).and_then(char::from_u32) {
                    out.push(ch);
                }
                i += 8;
            }
            if raw[i..].starts_with(b"\\X0\\") {
                i += 4;
            }
        } else if c == b'\\' && raw[i..].starts_with(b"\\X\\") && i + 5 <= raw.len() {
            if let Some(v) = hex(&raw[i + 3..i + 5]) {
                out.push(char::from_u32(v).unwrap_or('?'));
            }
            i += 5;
        } else if c == b'\\' && raw[i..].starts_with(b"\\S\\") && i + 3 < raw.len() {
            out.push(char::from_u32(raw[i + 3] as u32 + 128).unwrap_or('?'));
            i += 4;
        } else if c == b'\\' && raw.get(i + 1) == Some(&b'\\') {
            out.push('\\');
            i += 2;
        } else if c == b'\\' && raw.get(i + 1) == Some(&b'P') {
            // Code page switch \PA\ etc.
            i += 4;
        } else {
            // Raw UTF-8 passes through (common in practice).
            let len = match c {
                0x00..=0x7f => 1,
                0xc0..=0xdf => 2,
                0xe0..=0xef => 3,
                _ => 4,
            };
            let end = (i + len).min(raw.len());
            out.push_str(&String::from_utf8_lossy(&raw[i..end]));
            i = end;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_float_matches_std() {
        let cases = [
            "0.", "-0.", "1.", "1.5", "-8.5E-02", "122.849603", "-1.224646799147E-16", "1.E5",
            "1.E+05", ".5", "-.25", "3", "1234567890.12345", "0.000001234", "1.7976931348623157E308",
            "4.9E-324", "123456789012345678", "0.1", "2.2250738585072014E-308", "9007199254740993",
        ];
        for c in cases {
            let want: f64 = c.parse().unwrap();
            let got = super::parse_f64(c.as_bytes()).unwrap();
            assert_eq!(got.to_bits(), want.to_bits(), "{c}");
        }
        // Pseudo-random round trips through the fast path.
        let mut x: u64 = 0x1234_5678_9abc_def1;
        for _ in 0..200_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let m = (x >> 20) % 1_000_000_000_000;
            let e = (x % 40) as i32 - 20;
            let s = format!("{}{}E{}", if x & 1 == 1 { "-" } else { "" }, m as f64 / 1e6, e);
            let want: f64 = s.parse().unwrap();
            assert_eq!(super::parse_f64(s.as_bytes()).unwrap().to_bits(), want.to_bits(), "{s}");
        }
    }

    #[test]
    fn scans_records_with_strings() {
        let src = b"DATA;\n#1 = PRODUCT('a;b','it''s',(#2));\n#2=(A() B(1.,'x'));\nENDSEC;";
        let (s, e) = data_section(src).unwrap();
        let mut recs = Vec::new();
        scan(src, s, e, |r| recs.push(r));
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].id, 1);
        assert_eq!(
            &src[recs[0].start as usize..recs[0].end as usize],
            b"PRODUCT('a;b','it''s',(#2))"
        );
        assert_eq!(
            &src[recs[1].start as usize..recs[1].end as usize],
            b"(A() B(1.,'x'))"
        );
    }

    #[test]
    fn params() {
        let mut p = P::new(b"('',(1.,-2.5E-01,3),#12,.T.,$,LENGTH_MEASURE(2.))");
        assert!(p.open());
        assert_eq!(p.string().as_deref(), Some(""));
        assert_eq!(p.reals(), vec![1.0, -0.25, 3.0]);
        assert_eq!(p.eref(), Some(12));
        assert_eq!(p.boolean(), Some(true));
        assert_eq!(p.eref(), None);
        assert_eq!(p.real(), Some(2.0));
        assert!(p.at_close());
    }

    #[test]
    fn strings() {
        assert_eq!(decode_string(b"caf\\X2\\00E9\\X0\\"), "café");
        assert_eq!(decode_string(b"it''s"), "it's");
    }
}
