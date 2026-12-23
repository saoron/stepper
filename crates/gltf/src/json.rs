//! A small JSON reader for glTF documents. Values borrow from the input
//! text, and numbers stay text until they are read, so the large accessor
//! tables of a CAD export cost little to parse.

use std::borrow::Cow;

#[derive(Debug, Clone, Default)]
pub enum Value<'a> {
    #[default]
    Null,
    Bool(bool),
    /// The number as written; parsed when read.
    Num(&'a str),
    /// The text between the quotes, and whether it holds escapes.
    Str(&'a str, bool),
    Arr(Vec<Value<'a>>),
    Obj(Vec<(&'a str, Value<'a>)>),
}

static NULL: Value<'static> = Value::Null;

impl<'a> Value<'a> {
    /// The member `key` of an object, or null (for a missing key or a
    /// value that is not an object), so lookups chain.
    pub fn get(&self, key: &str) -> &Value<'a> {
        if let Value::Obj(members) = self {
            for (k, v) in members {
                if *k == key {
                    return v;
                }
            }
        }
        &NULL
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Num(s) => s.parse().ok(),
            _ => None,
        }
    }

    pub fn as_f32(&self) -> Option<f32> {
        self.as_f64().map(|v| v as f32)
    }

    /// A non-negative integer (an index or a count).
    pub fn as_index(&self) -> Option<usize> {
        let Value::Num(s) = self else { return None };
        if s.bytes().all(|b| b.is_ascii_digit()) {
            return s.parse().ok();
        }
        let v: f64 = s.parse().ok()?;
        (v >= 0.0 && v.fract() == 0.0 && v < 9.0e15).then_some(v as usize)
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<Cow<'a, str>> {
        match self {
            Value::Str(s, false) => Some(Cow::Borrowed(s)),
            Value::Str(s, true) => Some(Cow::Owned(unescape(s))),
            _ => None,
        }
    }

    /// The elements of an array; empty for anything else.
    pub fn as_array(&self) -> &[Value<'a>] {
        match self {
            Value::Arr(v) => v,
            _ => &[],
        }
    }

    /// An array of exactly `N` numbers.
    pub fn as_f64s<const N: usize>(&self) -> Option<[f64; N]> {
        let a = self.as_array();
        if a.len() != N {
            return None;
        }
        let mut out = [0.0; N];
        for (o, v) in out.iter_mut().zip(a) {
            *o = v.as_f64()?;
        }
        Some(out)
    }
}

/// Parse a whole JSON document.
pub fn parse(text: &str) -> Result<Value<'_>, String> {
    let mut p = Parser {
        text,
        s: text.as_bytes(),
        i: 0,
    };
    p.ws();
    let v = p.value(0)?;
    p.ws();
    if p.i != p.s.len() {
        return Err(p.err("unexpected text after the document"));
    }
    Ok(v)
}

/// Deeper nesting than any glTF needs; guards the recursion.
const MAX_DEPTH: u32 = 512;

struct Parser<'a> {
    text: &'a str,
    s: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn err(&self, what: &str) -> String {
        format!("glTF JSON: {what} at byte {}", self.i)
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn ws(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.peek() {
            self.i += 1;
        }
    }

    fn value(&mut self, depth: u32) -> Result<Value<'a>, String> {
        if depth > MAX_DEPTH {
            return Err(self.err("nesting too deep"));
        }
        match self.peek() {
            Some(b'{') => {
                self.i += 1;
                let mut members = Vec::new();
                self.ws();
                if self.peek() == Some(b'}') {
                    self.i += 1;
                    return Ok(Value::Obj(members));
                }
                loop {
                    self.ws();
                    if self.peek() != Some(b'"') {
                        return Err(self.err("expected a member name"));
                    }
                    let (key, _) = self.string()?;
                    self.ws();
                    if self.peek() != Some(b':') {
                        return Err(self.err("expected ':'"));
                    }
                    self.i += 1;
                    self.ws();
                    let v = self.value(depth + 1)?;
                    members.push((key, v));
                    self.ws();
                    match self.peek() {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {
                            self.i += 1;
                            return Ok(Value::Obj(members));
                        }
                        _ => return Err(self.err("expected ',' or '}'")),
                    }
                }
            }
            Some(b'[') => {
                self.i += 1;
                let mut items = Vec::new();
                self.ws();
                if self.peek() == Some(b']') {
                    self.i += 1;
                    return Ok(Value::Arr(items));
                }
                loop {
                    self.ws();
                    items.push(self.value(depth + 1)?);
                    self.ws();
                    match self.peek() {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            return Ok(Value::Arr(items));
                        }
                        _ => return Err(self.err("expected ',' or ']'")),
                    }
                }
            }
            Some(b'"') => {
                let (s, escaped) = self.string()?;
                Ok(Value::Str(s, escaped))
            }
            Some(b't') => self.literal("true", Value::Bool(true)),
            Some(b'f') => self.literal("false", Value::Bool(false)),
            Some(b'n') => self.literal("null", Value::Null),
            Some(b'-' | b'0'..=b'9') => {
                let start = self.i;
                self.i += 1;
                while let Some(b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-') = self.peek() {
                    self.i += 1;
                }
                Ok(Value::Num(&self.text[start..self.i]))
            }
            Some(_) => Err(self.err("unexpected character")),
            None => Err(self.err("unexpected end")),
        }
    }

    fn literal(&mut self, word: &str, v: Value<'a>) -> Result<Value<'a>, String> {
        if self.s[self.i..].starts_with(word.as_bytes()) {
            self.i += word.len();
            Ok(v)
        } else {
            Err(self.err("unexpected word"))
        }
    }

    /// At an opening quote: the string's raw text and whether it has escapes.
    fn string(&mut self) -> Result<(&'a str, bool), String> {
        self.i += 1;
        let start = self.i;
        let mut escaped = false;
        loop {
            match self.peek() {
                Some(b'"') => {
                    // Quotes are ASCII, so both ends are character boundaries.
                    let s = &self.text[start..self.i];
                    self.i += 1;
                    return Ok((s, escaped));
                }
                Some(b'\\') => {
                    escaped = true;
                    self.i += 2;
                }
                Some(_) => self.i += 1,
                None => return Err(self.err("unterminated string")),
            }
        }
    }
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    let hex4 = |it: &mut std::str::Chars| -> Option<u32> {
        let h: String = it.by_ref().take(4).collect();
        if h.len() == 4 {
            u32::from_str_radix(&h, 16).ok()
        } else {
            None
        }
    };
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('b') => out.push('\u{8}'),
            Some('f') => out.push('\u{c}'),
            Some('u') => {
                let Some(hi) = hex4(&mut it) else {
                    out.push('\u{fffd}');
                    continue;
                };
                let code = if (0xd800..0xdc00).contains(&hi) {
                    // A surrogate pair: the low half follows as another \u.
                    let rest = it.as_str();
                    match rest.strip_prefix("\\u") {
                        Some(r) => {
                            let mut lo_it = r.chars();
                            match hex4(&mut lo_it) {
                                Some(lo) if (0xdc00..0xe000).contains(&lo) => {
                                    it = lo_it;
                                    0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00)
                                }
                                _ => 0xfffd,
                            }
                        }
                        None => 0xfffd,
                    }
                } else {
                    hi
                };
                out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
            }
            Some(c) => out.push(c), // \" \\ \/
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_and_lookups() {
        let v = parse(r#" { "a": [1, -2.5e1, 3], "b": {"c": true, "d": null}, "s": "x\"y\u00e9\ud83d\ude00", "e": [] } "#)
            .unwrap();
        assert_eq!(v.get("a").as_array().len(), 3);
        assert_eq!(v.get("a").as_array()[1].as_f64(), Some(-25.0));
        assert_eq!(v.get("a").as_array()[2].as_index(), Some(3));
        assert_eq!(v.get("a").as_array()[1].as_index(), None);
        assert_eq!(v.get("b").get("c").as_bool(), Some(true));
        assert!(v.get("b").get("d").is_null());
        assert!(v.get("missing").get("deeper").is_null());
        assert_eq!(v.get("s").as_str().unwrap(), "x\"y\u{e9}\u{1f600}");
        assert!(v.get("e").as_array().is_empty());
        assert_eq!(v.get("a").as_f64s::<3>(), Some([1.0, -25.0, 3.0]));
        assert_eq!(v.get("a").as_f64s::<2>(), None);
    }

    #[test]
    fn errors() {
        assert!(parse("{").is_err());
        assert!(parse(r#"{"a" 1}"#).is_err());
        assert!(parse("[1,]").is_err());
        assert!(parse(r#""open"#).is_err());
        assert!(parse("[1] 2").is_err());
        assert!(parse(&"[".repeat(1000)).is_err());
    }
}
