//! Buffers, buffer views (meshopt-compressed ones decoded in parallel) and
//! typed reads of accessors, including normalized integers and sparse
//! substitutions.

use crate::json::Value;
use crate::meshopt;
use rayon::prelude::*;
use std::borrow::Cow;

const BYTE: u64 = 5120;
const UNSIGNED_BYTE: u64 = 5121;
const SHORT: u64 = 5122;
const UNSIGNED_SHORT: u64 = 5123;
const UNSIGNED_INT: u64 = 5125;
const FLOAT: u64 = 5126;

/// Elements an accessor without a buffer view may claim (it is zeros plus
/// sparse values, so nothing else bounds it).
const MAX_ZERO_FILLED: usize = 1 << 26;

pub const MESHOPT_EXTENSIONS: [&str; 2] = ["EXT_meshopt_compression", "KHR_meshopt_compression"];

fn meshopt_ext<'v, 'a>(v: &'v Value<'a>) -> Option<&'v Value<'a>> {
    let ext = v.get("extensions");
    MESHOPT_EXTENSIONS
        .iter()
        .map(|n| ext.get(n))
        .find(|e| !e.is_null())
}

/// The bytes of each buffer: the GLB binary chunk, an embedded data URI,
/// or nothing (an external file or a meshopt fallback placeholder).
pub fn buffers<'a>(
    doc: &Value<'a>,
    bin: Option<&'a [u8]>,
    warnings: &mut Vec<String>,
) -> Vec<Option<Cow<'a, [u8]>>> {
    let mut external = 0;
    let out = doc
        .get("buffers")
        .as_array()
        .iter()
        .enumerate()
        .map(|(i, b)| match b.get("uri").as_str() {
            Some(uri) => match data_uri(&uri) {
                Some(bytes) => Some(Cow::Owned(bytes)),
                None => {
                    external += 1;
                    None
                }
            },
            None if i == 0 => bin.map(Cow::Borrowed),
            None => None,
        })
        .collect();
    if external > 0 {
        warnings.push(format!(
            "{external} buffer(s) refer to separate files, which are not read"
        ));
    }
    out
}

/// A base64 `data:` URI's bytes.
fn data_uri(uri: &str) -> Option<Vec<u8>> {
    let rest = uri.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    if !meta.ends_with(";base64") {
        return None;
    }
    base64(data)
}

fn base64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let mut acc = 0u32;
    let mut n = 0;
    for b in s.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' | b' ' => continue,
            _ => return None,
        };
        acc = (acc << 6) | v as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((acc >> n) as u8);
        }
    }
    Some(out)
}

/// Every buffer view's bytes, decompressed where meshopt-compressed. A view
/// that cannot be read keeps its error, which surfaces only if an accessor
/// that is drawn uses it.
pub fn views<'b>(doc: &Value<'_>, buffers: &'b [Option<Cow<'_, [u8]>>]) -> Vec<View<'b>> {
    let slice = |buffer: Option<usize>, offset: usize, len: usize| -> Result<&'b [u8], String> {
        let b = buffer.ok_or("a buffer view without a buffer")?;
        let data = buffers
            .get(b)
            .ok_or_else(|| format!("buffer {b} does not exist"))?
            .as_deref()
            .ok_or_else(|| format!("buffer {b} has no data in the file"))?;
        offset
            .checked_add(len)
            .filter(|&e| e <= data.len())
            .map(|e| &data[offset..e])
            .ok_or_else(|| format!("a buffer view runs past the end of buffer {b}"))
    };
    doc.get("bufferViews")
        .as_array()
        .par_iter()
        .map(|v| {
            let stride = v.get("byteStride").as_index();
            let data = match meshopt_ext(v) {
                Some(m) => (|| {
                    let src = slice(
                        m.get("buffer").as_index(),
                        m.get("byteOffset").as_index().unwrap_or(0),
                        m.get("byteLength").as_index().unwrap_or(0),
                    )?;
                    let count = m
                        .get("count")
                        .as_index()
                        .ok_or("compressed view without a count")?;
                    let m_stride = m
                        .get("byteStride")
                        .as_index()
                        .ok_or("compressed view without a stride")?;
                    let mode = m.get("mode").as_str();
                    let mode = mode
                        .as_deref()
                        .and_then(meshopt::Mode::parse)
                        .ok_or("unknown meshopt mode")?;
                    let filter = match m.get("filter").as_str() {
                        Some(f) => meshopt::Filter::parse(&f)
                            .ok_or_else(|| format!("unknown meshopt filter {f}"))?,
                        None => meshopt::Filter::None,
                    };
                    meshopt::decode(src, count, m_stride, mode, filter)
                        .map(Cow::Owned)
                        .map_err(|e| format!("meshopt: {e}"))
                })(),
                None => slice(
                    v.get("buffer").as_index(),
                    v.get("byteOffset").as_index().unwrap_or(0),
                    v.get("byteLength").as_index().unwrap_or(0),
                )
                .map(Cow::Borrowed),
            };
            View { data, stride }
        })
        .collect()
}

pub struct View<'b> {
    pub data: Result<Cow<'b, [u8]>, String>,
    pub stride: Option<usize>,
}

/// Bytes of a buffer view, offset of the first element, stride.
type Span<'d> = (&'d [u8], usize, usize);
/// Sparse substitutions: element indices, value bytes, value stride.
type Sparse<'d> = (Vec<u32>, &'d [u8], usize);

pub struct Accessors<'d, 'a, 'b> {
    list: &'d [Value<'a>],
    views: &'d [View<'b>],
}

/// Where an accessor's elements are and how to read them.
struct Layout {
    count: usize,
    comps: usize,
    ctype: u64,
    normalized: bool,
}

fn comp_size(ctype: u64) -> Option<usize> {
    Some(match ctype {
        BYTE | UNSIGNED_BYTE => 1,
        SHORT | UNSIGNED_SHORT => 2,
        UNSIGNED_INT | FLOAT => 4,
        _ => return None,
    })
}

fn comps_of(ty: &str) -> Option<usize> {
    Some(match ty {
        "SCALAR" => 1,
        "VEC2" => 2,
        "VEC3" => 3,
        "VEC4" | "MAT2" => 4,
        "MAT3" => 9,
        "MAT4" => 16,
        _ => return None,
    })
}

/// Run `$body` with `$read` bound to an inlined reader for the component
/// type: `|bytes| -> f32`, mapping normalized integers to 0..1 or -1..1.
macro_rules! with_reader {
    ($ctype:expr, $norm:expr, $read:ident => $body:expr) => {
        match ($ctype, $norm) {
            (FLOAT, _) => {
                let $read = |b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                Some($body)
            }
            (BYTE, false) => {
                let $read = |b: &[u8]| b[0] as i8 as f32;
                Some($body)
            }
            (BYTE, true) => {
                let $read = |b: &[u8]| (b[0] as i8 as f32 / 127.0).max(-1.0);
                Some($body)
            }
            (UNSIGNED_BYTE, false) => {
                let $read = |b: &[u8]| b[0] as f32;
                Some($body)
            }
            (UNSIGNED_BYTE, true) => {
                let $read = |b: &[u8]| b[0] as f32 / 255.0;
                Some($body)
            }
            (SHORT, false) => {
                let $read = |b: &[u8]| i16::from_le_bytes([b[0], b[1]]) as f32;
                Some($body)
            }
            (SHORT, true) => {
                let $read =
                    |b: &[u8]| (i16::from_le_bytes([b[0], b[1]]) as f32 / 32767.0).max(-1.0);
                Some($body)
            }
            (UNSIGNED_SHORT, false) => {
                let $read = |b: &[u8]| u16::from_le_bytes([b[0], b[1]]) as f32;
                Some($body)
            }
            (UNSIGNED_SHORT, true) => {
                let $read = |b: &[u8]| u16::from_le_bytes([b[0], b[1]]) as f32 / 65535.0;
                Some($body)
            }
            (UNSIGNED_INT, _) => {
                let $read = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32;
                Some($body)
            }
            _ => None,
        }
    };
}

/// `count` elements of `N` components, `stride` bytes apart from `off`
/// (bounds already checked).
fn gather<const N: usize>(
    data: &[u8],
    off: usize,
    stride: usize,
    count: usize,
    cs: usize,
    read: impl Fn(&[u8]) -> f32,
) -> Vec<[f32; N]> {
    let span = &data[off..off
        + if count == 0 {
            0
        } else {
            (count - 1) * stride + cs * N
        }];
    let mut out = Vec::with_capacity(count);
    for k in 0..count {
        let e = &span[k * stride..k * stride + cs * N];
        out.push(std::array::from_fn(|c| read(&e[c * cs..c * cs + cs])));
    }
    out
}

fn uint_at(b: &[u8], ctype: u64) -> Option<u32> {
    Some(match ctype {
        UNSIGNED_BYTE => b[0] as u32,
        UNSIGNED_SHORT => u16::from_le_bytes([b[0], b[1]]) as u32,
        UNSIGNED_INT => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        _ => return None,
    })
}

impl<'d, 'a, 'b> Accessors<'d, 'a, 'b> {
    pub fn new(doc: &'d Value<'a>, views: &'d [View<'b>]) -> Self {
        Accessors {
            list: doc.get("accessors").as_array(),
            views,
        }
    }

    fn get(&self, i: usize) -> Result<&'d Value<'a>, String> {
        self.list
            .get(i)
            .ok_or_else(|| format!("accessor {i} does not exist"))
    }

    pub fn count(&self, i: usize) -> Result<usize, String> {
        self.get(i)?
            .get("count")
            .as_index()
            .ok_or_else(|| format!("accessor {i} has no count"))
    }

    fn layout(&self, i: usize) -> Result<Layout, String> {
        let a = self.get(i)?;
        let count = self.count(i)?;
        let ty = a.get("type").as_str().unwrap_or_default();
        let comps = comps_of(&ty).ok_or_else(|| format!("accessor {i}: unknown type {ty}"))?;
        let ctype = a.get("componentType").as_index().unwrap_or(0) as u64;
        comp_size(ctype).ok_or_else(|| format!("accessor {i}: unknown component type {ctype}"))?;
        Ok(Layout {
            count,
            comps,
            ctype,
            normalized: a.get("normalized").as_bool().unwrap_or(false),
        })
    }

    /// The bytes an accessor's `count` elements live in, from its view and
    /// offset, as (data, first byte, stride); `None` without a view.
    fn span(
        &self,
        what: &str,
        view: Option<usize>,
        offset: usize,
        count: usize,
        elem: usize,
        packed: bool,
    ) -> Result<Option<Span<'d>>, String> {
        let Some(v) = view else { return Ok(None) };
        let view = self
            .views
            .get(v)
            .ok_or_else(|| format!("{what}: buffer view {v} does not exist"))?;
        let data = view.data.as_deref().map_err(|e| format!("{what}: {e}"))?;
        let stride = if packed {
            elem
        } else {
            view.stride.unwrap_or(elem).max(elem)
        };
        if count > 0 {
            let end = (count - 1)
                .checked_mul(stride)
                .and_then(|x| x.checked_add(offset))
                .and_then(|x| x.checked_add(elem));
            if end.is_none_or(|e| e > data.len()) {
                return Err(format!("{what} runs past the end of its buffer view"));
            }
        }
        Ok(Some((data, offset, stride)))
    }

    /// Sparse substitutions: (element index, offset of its value bytes).
    fn sparse(
        &self,
        i: usize,
        l: &Layout,
        elem: usize,
    ) -> Result<Option<Sparse<'d>>, String> {
        let s = self.get(i)?.get("sparse");
        if s.is_null() {
            return Ok(None);
        }
        let what = format!("accessor {i} (sparse)");
        let n = s
            .get("count")
            .as_index()
            .ok_or_else(|| format!("{what}: no count"))?;
        let ind = s.get("indices");
        let ictype = ind.get("componentType").as_index().unwrap_or(0) as u64;
        let isize = comp_size(ictype).filter(|_| uint_at(&[0; 4], ictype).is_some());
        let isize = isize.ok_or_else(|| format!("{what}: bad index type"))?;
        let (idata, ioff, _) = self
            .span(
                &what,
                ind.get("bufferView").as_index(),
                ind.get("byteOffset").as_index().unwrap_or(0),
                n,
                isize,
                true,
            )?
            .ok_or_else(|| format!("{what}: indices without a buffer view"))?;
        let mut indices = Vec::with_capacity(n);
        for k in 0..n {
            let e = uint_at(&idata[ioff + k * isize..], ictype).unwrap_or(0);
            if e as usize >= l.count {
                return Err(format!("{what}: index {e} out of range"));
            }
            indices.push(e);
        }
        let val = s.get("values");
        let (vdata, voff, _) = self
            .span(
                &what,
                val.get("bufferView").as_index(),
                val.get("byteOffset").as_index().unwrap_or(0),
                n,
                elem,
                true,
            )?
            .ok_or_else(|| format!("{what}: values without a buffer view"))?;
        Ok(Some((indices, vdata, voff)))
    }

    /// Elements of exactly `N` float components (normalized integers are
    /// mapped to 0..1 or -1..1, as the accessor says).
    pub fn floats<const N: usize>(&self, i: usize) -> Result<Vec<[f32; N]>, String> {
        let l = self.layout(i)?;
        if l.comps != N {
            return Err(format!(
                "accessor {i}: {} components, expected {N}",
                l.comps
            ));
        }
        let cs = comp_size(l.ctype).unwrap_or(4);
        let elem = cs * N;
        let a = self.get(i)?;
        let what = format!("accessor {i}");
        let span = self.span(
            &what,
            a.get("bufferView").as_index(),
            a.get("byteOffset").as_index().unwrap_or(0),
            l.count,
            elem,
            false,
        )?;
        let bad = || format!("{what}: bad component type");
        let mut out: Vec<[f32; N]> = match span {
            Some((data, off, stride)) => {
                with_reader!(l.ctype, l.normalized, read => gather(data, off, stride, l.count, cs, read)).ok_or_else(bad)?
            }
            None if l.count <= MAX_ZERO_FILLED => vec![[0.0; N]; l.count],
            None => return Err(format!("{what}: too many elements")),
        };
        if let Some((idx, vdata, voff)) = self.sparse(i, &l, elem)? {
            let vals: Vec<[f32; N]> =
                with_reader!(l.ctype, l.normalized, read => gather(vdata, voff, elem, idx.len(), cs, read)).ok_or_else(bad)?;
            for (&e, v) in idx.iter().zip(vals) {
                out[e as usize] = v;
            }
        }
        Ok(out)
    }

    /// The first `N` components of each element, whatever its width, with
    /// missing ones taken from `fill` (a VEC3 colour read as RGBA).
    pub fn floats_padded<const N: usize>(
        &self,
        i: usize,
        fill: [f32; N],
    ) -> Result<Vec<[f32; N]>, String> {
        let l = self.layout(i)?;
        macro_rules! widen {
            ($m:literal) => {{
                let v = self.floats::<$m>(i)?;
                v.iter()
                    .map(|e| std::array::from_fn(|c| if c < $m { e[c] } else { fill[c] }))
                    .collect()
            }};
        }
        Ok(match l.comps {
            1 => widen!(1),
            2 => widen!(2),
            3 => widen!(3),
            4 => widen!(4),
            n => return Err(format!("accessor {i}: {n} components")),
        })
    }

    /// Unsigned integer scalars (primitive indices).
    pub fn indices(&self, i: usize) -> Result<Vec<u32>, String> {
        let l = self.layout(i)?;
        if l.comps != 1 || uint_at(&[0; 4], l.ctype).is_none() {
            return Err(format!(
                "accessor {i}: indices must be unsigned integer scalars"
            ));
        }
        let cs = comp_size(l.ctype).unwrap_or(4);
        let a = self.get(i)?;
        let what = format!("accessor {i}");
        let span = self.span(
            &what,
            a.get("bufferView").as_index(),
            a.get("byteOffset").as_index().unwrap_or(0),
            l.count,
            cs,
            false,
        )?;
        let mut out: Vec<u32> = match span {
            Some((data, off, stride)) => match (l.ctype, stride) {
                (UNSIGNED_SHORT, 2) => data[off..off + l.count * 2]
                    .chunks_exact(2)
                    .map(|b| u16::from_le_bytes([b[0], b[1]]) as u32)
                    .collect(),
                (UNSIGNED_INT, 4) => data[off..off + l.count * 4]
                    .chunks_exact(4)
                    .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                    .collect(),
                _ => (0..l.count)
                    .map(|k| uint_at(&data[off + k * stride..], l.ctype).unwrap_or(0))
                    .collect(),
            },
            None if l.count <= MAX_ZERO_FILLED => vec![0; l.count],
            None => return Err(format!("{what}: too many elements")),
        };
        if let Some((idx, vdata, voff)) = self.sparse(i, &l, cs)? {
            for (k, &e) in idx.iter().enumerate() {
                out[e as usize] = uint_at(&vdata[voff + k * cs..], l.ctype).unwrap_or(0);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_decodes() {
        assert_eq!(base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64("AAEC").unwrap(), [0, 1, 2]);
        assert_eq!(
            data_uri("data:application/octet-stream;base64,AAEC").unwrap(),
            [0, 1, 2]
        );
        assert!(data_uri("model.bin").is_none());
    }
}
