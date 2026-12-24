//! JSON out for the MCP server: a small owned value with a compact,
//! single-line writer, and base64 for images. JSON in is the glTF reader's
//! parser (`stepper_gltf::json`).

use std::fmt::{self, Write};
use stepper_gltf::json::Value;

pub enum J {
    Null,
    Bool(bool),
    Int(i64),
    Num(f64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(&'static str, J)>),
    /// Already-serialised JSON, written as is. Must not contain newlines.
    Raw(String),
}

/// An object from its members.
pub fn obj<const N: usize>(members: [(&'static str, J); N]) -> J {
    J::Obj(members.into())
}

impl J {
    /// Add a member to an object (no-op for anything else).
    pub fn with(mut self, key: &'static str, v: J) -> J {
        if let J::Obj(m) = &mut self {
            m.push((key, v));
        }
        self
    }
}

impl From<&str> for J {
    fn from(s: &str) -> J {
        J::Str(s.to_string())
    }
}
impl From<String> for J {
    fn from(s: String) -> J {
        J::Str(s)
    }
}
impl From<bool> for J {
    fn from(b: bool) -> J {
        J::Bool(b)
    }
}
impl From<i64> for J {
    fn from(v: i64) -> J {
        J::Int(v)
    }
}
impl From<f64> for J {
    fn from(v: f64) -> J {
        J::Num(v)
    }
}
impl From<Vec<J>> for J {
    fn from(v: Vec<J>) -> J {
        J::Arr(v)
    }
}

impl fmt::Display for J {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            J::Null => f.write_str("null"),
            J::Bool(b) => write!(f, "{b}"),
            J::Int(v) => write!(f, "{v}"),
            J::Num(v) if v.is_finite() => write!(f, "{v}"),
            J::Num(_) => f.write_str("null"),
            J::Str(s) => write_str(f, s),
            J::Arr(items) => {
                f.write_char('[')?;
                for (i, v) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_char(',')?;
                    }
                    write!(f, "{v}")?;
                }
                f.write_char(']')
            }
            J::Obj(members) => {
                f.write_char('{')?;
                for (i, (k, v)) in members.iter().enumerate() {
                    if i > 0 {
                        f.write_char(',')?;
                    }
                    write_str(f, k)?;
                    write!(f, ":{v}")?;
                }
                f.write_char('}')
            }
            J::Raw(s) => f.write_str(s),
        }
    }
}

fn write_str(f: &mut fmt::Formatter<'_>, s: &str) -> fmt::Result {
    f.write_char('"')?;
    for c in s.chars() {
        match c {
            '"' => f.write_str("\\\"")?,
            '\\' => f.write_str("\\\\")?,
            '\n' => f.write_str("\\n")?,
            '\r' => f.write_str("\\r")?,
            '\t' => f.write_str("\\t")?,
            // Control characters, and the two separators some JavaScript
            // parsers reject inside strings.
            c if (c as u32) < 0x20 || c == '\u{2028}' || c == '\u{2029}' => {
                write!(f, "\\u{:04x}", c as u32)?
            }
            c => f.write_char(c)?,
        }
    }
    f.write_char('"')
}

/// A parsed value written back out, e.g. a request id to echo. Strings keep
/// their original escapes, so the text is valid JSON as it came.
pub fn echo(v: &Value) -> J {
    fn text(v: &Value, out: &mut String) {
        match v {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Num(s) => out.push_str(s),
            Value::Str(s, _) => {
                out.push('"');
                out.push_str(s);
                out.push('"');
            }
            Value::Arr(items) => {
                out.push('[');
                for (i, x) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    text(x, out);
                }
                out.push(']');
            }
            Value::Obj(members) => {
                out.push('{');
                for (i, (k, x)) in members.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push('"');
                    out.push_str(k);
                    out.push_str("\":");
                    text(x, out);
                }
                out.push('}');
            }
        }
    }
    let mut s = String::new();
    text(v, &mut s);
    J::Raw(s)
}

/// JSON written over several lines, as one line (for constants kept
/// readable in the source; none of their strings spans a line).
pub fn one_line(text: &str) -> String {
    text.lines().map(str::trim).collect::<Vec<_>>().join("")
}

pub fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (c.get(1).copied().unwrap_or(0) as u32) << 8
            | c.get(2).copied().unwrap_or(0) as u32;
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            A[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            A[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use stepper_gltf::json::parse;

    #[test]
    fn writes_compact_escaped_json() {
        let v = obj([
            ("a", J::Int(-3)),
            ("b", J::from("q\"\\\n\t\u{1}é")),
            ("c", J::Arr(vec![J::Null, J::Bool(true), J::Num(1.5), J::Num(f64::NAN)])),
            ("d", obj([])),
        ]);
        let s = v.to_string();
        assert_eq!(
            s,
            r#"{"a":-3,"b":"q\"\\\n\t\u0001é","c":[null,true,1.5,null],"d":{}}"#
        );
        assert!(!s.contains('\n'));
        let back = parse(&s).unwrap();
        assert_eq!(back.get("b").as_str().unwrap(), "q\"\\\n\t\u{1}é");
    }

    #[test]
    fn echoes_ids_and_values_verbatim() {
        let v = parse(r#"{"id": "a\"b", "n": 12, "x": [1, {"k": null}]}"#).unwrap();
        assert_eq!(echo(v.get("id")).to_string(), r#""a\"b""#);
        assert_eq!(echo(v.get("n")).to_string(), "12");
        assert_eq!(echo(v.get("x")).to_string(), r#"[1,{"k":null}]"#);
    }

    #[test]
    fn base64_matches_rfc4648() {
        for (raw, enc) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(raw.as_bytes()), enc);
        }
        assert_eq!(base64(&[0xfb, 0xff]), "+/8=");
    }
}
