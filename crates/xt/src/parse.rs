//! Text layer and node stream: join records, then a schema-driven pass that
//! decodes every node into a flat value store.

use crate::schema::{self, F, Field, Layout};
use glam::DVec3;
use rayon::prelude::*;

/// Join the 80-column records: drop CR/LF and trailing spaces, keep leading
/// spaces (they are separators), append a sentinel space.
pub fn join(body: &[u8]) -> Vec<u8> {
    fn lines(c: &[u8], out: &mut Vec<u8>) {
        let mut start = 0;
        for nl in memchr::memchr_iter(b'\n', c).chain(std::iter::once(c.len())) {
            let mut end = nl;
            while end > start && c[end - 1] == b' ' {
                end -= 1;
            }
            out.extend_from_slice(&c[start..end]);
            start = nl + 1;
        }
    }
    fn join_chunk(c: &[u8], out: &mut Vec<u8>) {
        if memchr::memchr(b'\r', c).is_none() {
            lines(c, out);
        } else {
            // CR anywhere is insignificant.
            let v: Vec<u8> = c.iter().copied().filter(|&b| b != b'\r').collect();
            lines(&v, out);
        }
    }
    let mut out;
    if body.len() < 4 << 20 {
        out = Vec::with_capacity(body.len() + 1);
        join_chunk(body, &mut out);
    } else {
        // Chunks split right after a newline so no record is cut.
        let n = rayon::current_num_threads().max(1) * 4;
        let step = body.len() / n + 1;
        let mut cuts = vec![0usize];
        let mut pos = step;
        while pos < body.len() {
            match body[pos..].iter().position(|&b| b == b'\n') {
                Some(k) => {
                    cuts.push(pos + k + 1);
                    pos = pos + k + 1 + step;
                }
                None => break,
            }
        }
        cuts.push(body.len());
        cuts.dedup();
        let parts: Vec<Vec<u8>> = cuts
            .par_windows(2)
            .map(|w| {
                let mut o = Vec::with_capacity(w[1] - w[0]);
                // A chunk ending in '\n' would yield an empty last line: fine.
                join_chunk(&body[w[0]..w[1]], &mut o);
                o
            })
            .collect();
        out = Vec::with_capacity(parts.iter().map(|p| p.len()).sum::<usize>() + 1);
        for p in parts {
            out.extend_from_slice(&p);
        }
    }
    out.push(b' ');
    out
}

const POW10: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

/// Parse a real token (`.5`, `-1.25e-005`, `1e3`, ...). Exact fast path for
/// short mantissas, std fallback otherwise.
pub fn parse_real(s: &[u8]) -> Option<f64> {
    let mut i = 0;
    let neg = match s.first()? {
        b'-' => {
            i += 1;
            true
        }
        b'+' => {
            i += 1;
            false
        }
        _ => false,
    };
    let mut mant: u64 = 0;
    let mut nd = 0u32;
    let mut exp: i32 = 0;
    let mut any = false;
    let mut overflow = false;
    while i < s.len() && s[i].is_ascii_digit() {
        any = true;
        let d = (s[i] - b'0') as u64;
        if nd < 19 {
            mant = mant * 10 + d;
            if mant != 0 {
                nd += 1;
            }
        } else {
            exp += 1;
            overflow |= d != 0;
        }
        i += 1;
    }
    if i < s.len() && s[i] == b'.' {
        i += 1;
        while i < s.len() && s[i].is_ascii_digit() {
            any = true;
            let d = (s[i] - b'0') as u64;
            if nd < 19 {
                mant = mant * 10 + d;
                if mant != 0 {
                    nd += 1;
                }
                exp -= 1;
            } else {
                overflow |= d != 0;
            }
            i += 1;
        }
    }
    if !any {
        return None;
    }
    if i < s.len() && (s[i] == b'e' || s[i] == b'E') {
        i += 1;
        let eneg = match s.get(i) {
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
        let mut e: i32 = 0;
        let st = i;
        while i < s.len() && s[i].is_ascii_digit() {
            e = e.saturating_mul(10).saturating_add((s[i] - b'0') as i32);
            i += 1;
        }
        if i == st {
            return None;
        }
        exp = exp.saturating_add(if eneg { -e } else { e });
    }
    if i != s.len() {
        return None;
    }
    if !overflow && mant < (1u64 << 53) && exp.abs() <= 22 {
        let m = mant as f64;
        let v = if exp >= 0 {
            m * POW10[exp as usize]
        } else {
            m / POW10[(-exp) as usize]
        };
        return Some(if neg { -v } else { v });
    }
    std::str::from_utf8(s).ok()?.parse().ok()
}

pub struct Cur<'a> {
    pub b: &'a [u8],
    pub i: usize,
    /// Backslash escapes in character data (schema >= 12000).
    pub escapes: bool,
}

pub type Res<T> = Result<T, String>;

impl<'a> Cur<'a> {
    fn ctx(&self) -> String {
        let a = self.i.saturating_sub(40);
        let b = (self.i + 40).min(self.b.len());
        format!(
            "{} <@> {}",
            String::from_utf8_lossy(&self.b[a..self.i]),
            String::from_utf8_lossy(&self.b[self.i..b])
        )
    }

    #[inline]
    pub fn at_end(&self) -> bool {
        self.b[self.i..].iter().all(|&c| c == b' ')
    }

    #[inline]
    pub fn peek(&self) -> u8 {
        self.b.get(self.i).copied().unwrap_or(b' ')
    }

    /// Integer followed by one space, or `?` (null, no space).
    #[inline]
    pub fn int(&mut self) -> Res<Option<i64>> {
        let b = self.b;
        let mut i = self.i;
        if i >= b.len() {
            return Err("unexpected end of data".into());
        }
        if b[i] == b'?' {
            self.i = i + 1;
            return Ok(None);
        }
        let neg = b[i] == b'-';
        if neg {
            i += 1;
        }
        let st = i;
        let mut v: i64 = 0;
        while i < b.len() && b[i].is_ascii_digit() {
            v = v.wrapping_mul(10).wrapping_add((b[i] - b'0') as i64);
            i += 1;
        }
        if i == st || i >= b.len() || b[i] != b' ' {
            self.i = st;
            return Err(format!("bad integer at {}", self.ctx()));
        }
        self.i = i + 1;
        Ok(Some(if neg { -v } else { v }))
    }

    pub fn uint(&mut self) -> Res<u64> {
        match self.int()? {
            Some(v) if v >= 0 => Ok(v as u64),
            _ => Err(format!("expected count at {}", self.ctx())),
        }
    }

    /// Real followed by one space, or `?` (null -> NaN).
    #[inline]
    pub fn real(&mut self) -> Res<f64> {
        let b = self.b;
        let i = self.i;
        if i >= b.len() {
            return Err("unexpected end of data".into());
        }
        if b[i] == b'?' {
            self.i = i + 1;
            return Ok(f64::NAN);
        }
        let mut j = i;
        while j < b.len() && b[j] != b' ' {
            j += 1;
        }
        match parse_real(&b[i..j]) {
            Some(v) if j < b.len() => {
                self.i = j + 1;
                Ok(v)
            }
            _ => Err(format!("bad real at {}", self.ctx())),
        }
    }

    /// One character of character data (escape-aware).
    #[inline]
    pub fn ch(&mut self) -> Res<u8> {
        let c = *self.b.get(self.i).ok_or("unexpected end of data")?;
        self.i += 1;
        if c == b'\\' && self.escapes {
            let e = *self.b.get(self.i).ok_or("unexpected end of data")?;
            self.i += 1;
            return Ok(match e {
                b'0' => 0,
                b'n' => b'\r',
                b'r' => b'\n',
                b'\\' => b'\\',
                b'1'..=b'9' => b' ',
                _ => e,
            });
        }
        Ok(c)
    }

    /// Character data of `n` chars, appended to `out` (`\9` = nine spaces).
    pub fn chars(&mut self, n: usize, out: &mut Vec<u8>) -> Res<()> {
        let end = self.i + n;
        if end > self.b.len() {
            return Err("unexpected end of data".into());
        }
        let s = &self.b[self.i..end];
        if !self.escapes || !s.contains(&b'\\') {
            out.extend_from_slice(s);
            self.i = end;
            return Ok(());
        }
        for _ in 0..n {
            let c = *self.b.get(self.i).ok_or("unexpected end of data")?;
            self.i += 1;
            if c == b'\\' {
                let e = *self.b.get(self.i).ok_or("unexpected end of data")?;
                self.i += 1;
                match e {
                    b'0' => out.push(0),
                    b'n' => out.push(b'\r'),
                    b'r' => out.push(b'\n'),
                    b'1'..=b'9' => out.extend(std::iter::repeat_n(b' ', (e - b'0') as usize)),
                    _ => out.push(e),
                }
            } else {
                out.push(c);
            }
        }
        Ok(())
    }

    #[inline]
    pub fn logical(&mut self) -> Res<bool> {
        match self.b.get(self.i) {
            Some(b'T') => {
                self.i += 1;
                Ok(true)
            }
            Some(b'F') => {
                self.i += 1;
                Ok(false)
            }
            _ => Err(format!("bad logical at {}", self.ctx())),
        }
    }

    /// Length-prefixed string: `INT ' '` then exactly INT raw bytes.
    pub fn sstr(&mut self) -> Res<&'a [u8]> {
        let n = self.uint()? as usize;
        let end = self.i + n;
        if end > self.b.len() {
            return Err("string runs past end of data".into());
        }
        let s = &self.b[self.i..end];
        self.i = end;
        Ok(s)
    }

    fn field_desc(&mut self) -> Res<Field> {
        let name = String::from_utf8_lossy(self.sstr()?).into_owned();
        let ptr_class = self.uint()? as u32;
        let n_elts = self.uint()? as u32;
        let ty = if ptr_class != 0 {
            b'p'
        } else {
            *self.sstr()?.first().ok_or("empty field type")?
        };
        let xmt = if n_elts == 1 { self.logical()? } else { true };
        Ok(Field {
            name: name.into_boxed_str(),
            ty,
            n_elts,
            ptr_class,
            xmt,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct NodeRec {
    pub ty: u16,
    pub layout: u16,
    pub var_len: u32,
    pub v0: u32,
}

/// All nodes of a file, decoded.
pub struct Doc {
    pub layouts: Vec<Layout>,
    pub nodes: Vec<NodeRec>,
    /// File index -> position + 1 (0 = absent).
    pub by_index: Vec<u32>,
    pub index_of: Vec<u32>,
    pub vals: Vec<f64>,
    pub strings: Vec<u8>,
    pub schema_key: String,
    pub warnings: Vec<String>,
}

/// A node position in `Doc::nodes`.
pub type N = u32;

impl Doc {
    #[inline]
    pub fn node(&self, index: u32) -> Option<N> {
        match self.by_index.get(index as usize) {
            Some(&p) if p != 0 => Some(p - 1),
            _ => None,
        }
    }

    #[inline]
    pub fn ty(&self, n: N) -> u16 {
        self.nodes[n as usize].ty
    }

    #[allow(dead_code)]
    pub fn index(&self, n: N) -> u32 {
        self.index_of[n as usize]
    }

    #[inline]
    fn slot(&self, n: N, f: F) -> Option<(usize, &Field)> {
        let r = &self.nodes[n as usize];
        let l = &self.layouts[r.layout as usize];
        let i = l.find(f)?;
        let fd = &l.fields[i];
        if !fd.xmt {
            return None;
        }
        let base = r.v0 as usize;
        let off = if Some(i) == l.var {
            l.fixed_slots as usize
        } else if l.after_var[i] {
            (l.fixed_slots + l.var_slots(r.var_len) + l.offs[i]) as usize
        } else {
            l.offs[i] as usize
        };
        Some((base + off, fd))
    }

    pub fn has(&self, n: N, f: F) -> bool {
        self.slot(n, f).is_some()
    }

    /// Pointer field as a node position (dangling or null -> None).
    #[inline]
    pub fn ptr(&self, n: N, f: F) -> Option<N> {
        let (s, _) = self.slot(n, f)?;
        let v = self.vals[s];
        if v.is_finite() && v > 0.0 {
            self.node(v as u32)
        } else {
            None
        }
    }

    /// Element `k` of a pointer array field.
    pub fn ptr_at(&self, n: N, f: F, k: usize) -> Option<N> {
        let v = *self.arr(n, f).get(k)?;
        if v.is_finite() && v > 0.0 {
            self.node(v as u32)
        } else {
            None
        }
    }

    #[inline]
    pub fn real(&self, n: N, f: F) -> f64 {
        self.slot(n, f).map_or(f64::NAN, |(s, _)| self.vals[s])
    }

    #[inline]
    pub fn int(&self, n: N, f: F) -> Option<i64> {
        let v = self.real(n, f);
        v.is_finite().then_some(v as i64)
    }

    #[inline]
    pub fn chr(&self, n: N, f: F) -> u8 {
        let v = self.real(n, f);
        if v.is_finite() { v as u8 } else { 0 }
    }

    #[inline]
    pub fn sense(&self, n: N) -> bool {
        self.chr(n, F::Sense) != b'-'
    }

    pub fn v3(&self, n: N, f: F) -> Option<DVec3> {
        let (s, _) = self.slot(n, f)?;
        let v = DVec3::new(self.vals[s], self.vals[s + 1], self.vals[s + 2]);
        v.is_finite().then_some(v)
    }

    /// Slots of an array field (fixed or variable).
    pub fn arr(&self, n: N, f: F) -> &[f64] {
        let Some((s, fd)) = self.slot(n, f) else {
            return &[];
        };
        let r = &self.nodes[n as usize];
        let len = match fd.n_elts {
            0 => fd.elem_slots(),
            1 => {
                if fd.ty == b'c' {
                    2
                } else {
                    r.var_len * fd.elem_slots()
                }
            }
            k => k * fd.elem_slots(),
        } as usize;
        &self.vals[s..(s + len).min(self.vals.len())]
    }

    /// Character data of a `c[]` field.
    pub fn string(&self, n: N, f: F) -> &[u8] {
        let a = self.arr(n, f);
        if a.len() != 2 || !a[0].is_finite() {
            return &[];
        }
        let (o, l) = (a[0] as usize, a[1] as usize);
        self.strings.get(o..o + l).unwrap_or(&[])
    }

    pub fn type_name(&self, n: N) -> &'static str {
        type_name(self.ty(n))
    }
}

pub fn type_name(t: u16) -> &'static str {
    match t {
        10 => "ASSEMBLY",
        11 => "INSTANCE",
        12 => "BODY",
        14 => "FACE",
        16 => "EDGE",
        30 => "LINE",
        31 => "CIRCLE",
        32 => "ELLIPSE",
        38 => "INTERSECTION",
        50 => "PLANE",
        51 => "CYLINDER",
        52 => "CONE",
        53 => "SPHERE",
        54 => "TORUS",
        56 => "BLENDED_EDGE",
        59 => "BLEND_BOUND",
        60 => "OFFSET_SURF",
        67 => "SWEPT_SURF",
        68 => "SPUN_SURF",
        120 => "PE_SURF",
        124 => "B_SURFACE",
        130 => "PE_CURVE",
        133 => "TRIMMED_CURVE",
        134 => "B_CURVE",
        137 => "SP_CURVE",
        201 => "MESH",
        200 => "POLYLINE",
        _ => "node",
    }
}

/// Schema key such as `SCH_3201255_32001_13006` -> numeric groups.
fn key_groups(key: &str) -> Vec<u32> {
    key.trim()
        .strip_prefix("SCH_")
        .unwrap_or(key)
        .split('_')
        .filter_map(|g| g.parse().ok())
        .collect()
}

/// Decode the part data (everything after the frustrum header, joined).
pub fn parse_doc(data: &[u8]) -> Res<Doc> {
    let mut c = Cur {
        b: data,
        i: 0,
        escapes: true,
    };
    while c.peek() == b' ' {
        c.i += 1;
    }
    if c.peek() != b'T' {
        return Err("not a text transmit file (missing 'T' flag)".into());
    }
    c.i += 1;
    let _modeller = c.sstr()?;
    let key = String::from_utf8_lossy(c.sstr()?).into_owned();
    let groups = key_groups(&key);
    let embedded = groups.len() >= 3;
    if embedded {
        let _max_node_types = c.int()?;
    }
    let usfld = c.int()?.unwrap_or(0).max(0) as usize;
    let version = groups.get(1).copied().unwrap_or(13006);
    c.escapes = version >= 12000;
    if !embedded && version < 12000 {
        return Err(format!(
            "schema {key} (Parasolid V{} or older) is not supported; re-export as Parasolid V12 or newer",
            version / 1000
        ));
    }

    let owned_table;
    let table: &schema::Table = if embedded || version <= 13006 {
        schema::base()
    } else {
        owned_table = schema::for_version(version);
        &owned_table
    };
    // ATTRIB_DEF in 12006-era files: no field_names, run of logicals.
    let lenient_attrib_def = !embedded && version < 13006;

    let mut doc = Doc {
        layouts: Vec::new(),
        nodes: Vec::with_capacity(data.len() / 64),
        by_index: Vec::new(),
        index_of: Vec::with_capacity(data.len() / 64),
        vals: Vec::with_capacity(data.len() / 6),
        strings: Vec::new(),
        schema_key: key,
        warnings: Vec::new(),
    };
    let mut type_layout: Vec<u32> = vec![u32::MAX; 256];
    let trace = std::env::var_os("STEPPER_XT_TRACE").is_some();

    loop {
        if c.at_end() {
            doc.warnings
                .push("transmit file ends without terminator (truncated?)".into());
            break;
        }
        let t = c.int()?.ok_or_else(|| "null node type".to_string())?;
        if t == 1 {
            // Terminator "1 0".
            break;
        }
        if !(0..65535).contains(&t) {
            return Err(format!("bad node type {t}"));
        }
        let t = t as usize;
        if t >= type_layout.len() {
            type_layout.resize(t + 1, u32::MAX);
        }
        if type_layout[t] == u32::MAX {
            let fields =
                if embedded {
                    read_embedded(&mut c, t, table)?
                } else {
                    table.get(t).cloned().flatten().ok_or_else(|| {
                        format!("unknown node type {t} for schema {}", doc.schema_key)
                    })?
                };
            type_layout[t] = doc.layouts.len() as u32;
            doc.layouts.push(Layout::new(fields));
        }
        let lid = type_layout[t];
        let layout = &doc.layouts[lid as usize];
        let var_len = if layout.var.is_some() {
            c.uint()? as u32
        } else {
            0
        };
        let index = c
            .int()?
            .filter(|&v| v > 0)
            .ok_or_else(|| "bad node index".to_string())? as usize;
        let v0 = doc.vals.len();
        if lenient_attrib_def && t == 80 {
            read_attrib_def_12006(&mut c, var_len, &mut doc.vals)?;
        } else {
            for f in &layout.fields {
                if !f.xmt {
                    continue;
                }
                if f.n_elts == 1 && f.ty == b'c' {
                    let o = doc.strings.len();
                    c.chars(var_len as usize, &mut doc.strings)?;
                    doc.vals.push(o as f64);
                    doc.vals.push((doc.strings.len() - o) as f64);
                    continue;
                }
                let count = match f.n_elts {
                    0 => 1,
                    1 => var_len,
                    k => k,
                };
                for _ in 0..count {
                    read_value(&mut c, f.ty, &mut doc.vals)
                        .map_err(|e| format!("node {index} (type {t}) field {}: {e}", f.name))?;
                }
            }
        }
        for _ in 0..usfld {
            c.int()?;
        }
        if v0 > u32::MAX as usize {
            return Err("file too large".into());
        }
        if trace {
            eprintln!("node {index} type {t} vals {:?}", &doc.vals[v0..]);
        }
        let pos = doc.nodes.len() as u32;
        doc.nodes.push(NodeRec {
            ty: t as u16,
            layout: lid as u16,
            var_len,
            v0: v0 as u32,
        });
        doc.index_of.push(index as u32);
        if index >= doc.by_index.len() {
            if index > 64 * (doc.nodes.len() + 1_000_000) {
                return Err(format!("implausible node index {index}"));
            }
            doc.by_index
                .resize((index + 1).max(doc.by_index.len() * 2), 0);
        }
        doc.by_index[index] = pos + 1;
    }
    Ok(doc)
}

#[inline]
fn read_value(c: &mut Cur, ty: u8, out: &mut Vec<f64>) -> Res<()> {
    match ty {
        b'p' | b'd' | b'n' | b'u' | b'w' | b't' | b'q' => {
            out.push(c.int()?.map_or(f64::NAN, |v| v as f64));
        }
        b'f' => out.push(c.real()?),
        b'c' => out.push(c.ch()? as f64),
        b'l' => out.push(if c.logical()? { 1.0 } else { 0.0 }),
        b'v' | b'h' | b'i' | b'b' => {
            let n = match ty {
                b'i' => 2,
                b'b' => 6,
                _ => 3,
            };
            if c.peek() == b'?' {
                c.i += 1;
                out.extend(std::iter::repeat_n(f64::NAN, n));
            } else {
                for _ in 0..n {
                    out.push(c.real()?);
                }
            }
        }
        other => return Err(format!("unsupported field type '{}'", other as char)),
    }
    Ok(())
}

/// ATTRIB_DEF as written by 12006-era exporters: `field_names` may be
/// missing and the legal-owner logicals are a run of T/F of varying length.
/// Stored in the 13006 base layout.
fn read_attrib_def_12006(c: &mut Cur, var_len: u32, out: &mut Vec<f64>) -> Res<()> {
    out.push(c.int()?.map_or(f64::NAN, |v| v as f64)); // next
    out.push(c.int()?.map_or(f64::NAN, |v| v as f64)); // identifier
    out.push(c.int()?.map_or(f64::NAN, |v| v as f64)); // type_id
    for _ in 0..8 {
        out.push(c.int()?.map_or(f64::NAN, |v| v as f64)); // actions
    }
    if matches!(c.peek(), b'T' | b'F') {
        out.push(0.0); // no field_names
    } else {
        out.push(c.int()?.map_or(f64::NAN, |v| v as f64));
    }
    let mut owners = Vec::new();
    while matches!(c.peek(), b'T' | b'F') {
        owners.push(if c.logical()? { 1.0 } else { 0.0 });
    }
    owners.resize(14, 0.0);
    out.extend_from_slice(&owners);
    for _ in 0..var_len {
        out.push(c.int()?.map_or(f64::NAN, |v| v as f64));
    }
    Ok(())
}

/// Embedded schema information for the first node of a type (3-group keys).
fn read_embedded(c: &mut Cur, t: usize, base: &schema::Table) -> Res<Vec<Field>> {
    let n = c.uint()? as usize;
    let base_t = base.get(t).cloned().flatten();
    if n == 255 {
        return base_t.ok_or_else(|| format!("type {t} declared same-as-base but unknown"));
    }
    if matches!(c.peek(), b'C' | b'D' | b'I' | b'A' | b'Z') {
        let bt = base_t.ok_or_else(|| format!("schema edits for unknown base type {t}"))?;
        let mut bi = 0usize;
        let mut cur = Vec::with_capacity(n);
        loop {
            let op = c.ch()?;
            match op {
                b'C' => {
                    let f = bt
                        .get(bi)
                        .ok_or_else(|| format!("type {t}: copy past base fields"))?;
                    cur.push(f.clone());
                    bi += 1;
                }
                b'D' => bi += 1,
                b'I' | b'A' => cur.push(c.field_desc()?),
                b'Z' => break,
                _ => return Err(format!("type {t}: bad schema edit op '{}'", op as char)),
            }
        }
        // Unconsumed base fields are dropped implicitly.
        Ok(cur)
    } else {
        let _name = c.sstr()?;
        let _desc = c.sstr()?;
        (0..n).map(|_| c.field_desc()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reals() {
        for (s, v) in [
            (".00995", 0.00995),
            ("-.0112", -0.0112),
            ("1", 1.0),
            ("2.8369", 2.8369),
            ("-1.2345678", -1.2345678),
            ("1e-8", 1e-8),
            ("9.704694092877641e-005", 9.704694092877641e-5),
            ("-433680868994202e-33", -433680868994202e-33),
            ("1e3", 1000.0),
            ("-5e2", -500.0),
            ("0", 0.0),
            ("207895834172572e-20", 207895834172572e-20),
            ("12345678901234567890123", 12345678901234567890123.0),
        ] {
            assert_eq!(parse_real(s.as_bytes()), Some(v), "{s}");
        }
        assert_eq!(parse_real(b"."), None);
        assert_eq!(parse_real(b"1x"), None);
    }

    #[test]
    fn join_records() {
        let body = b"T51 : TRANSMIT FILE cre  \r\nated\n by\n";
        assert_eq!(join(body), b"T51 : TRANSMIT FILE created by ".to_vec());
    }

    #[test]
    fn glued_tokens() {
        // sense '+', then reals; '?' null real glued to the next int.
        let data = b"+0 .0019 ?25 TF ";
        let mut c = Cur {
            b: data,
            i: 0,
            escapes: true,
        };
        assert_eq!(c.ch().unwrap(), b'+');
        assert_eq!(c.real().unwrap(), 0.0);
        assert_eq!(c.real().unwrap(), 0.0019);
        assert!(c.real().unwrap().is_nan());
        assert_eq!(c.int().unwrap(), Some(25));
        assert!(c.logical().unwrap());
        assert!(!c.logical().unwrap());
    }

    /// Doc example (SCH_1200000_12006): attribute chain for a colour.
    #[test]
    fn nonembedded_attribute_nodes() {
        let text = b"T51 : TRANSMIT FILE created by modeller version 120000017 SCH_1200000_120060 \
81 1 13 12 14 9 0 0 0 0 15 80 1 14 0 16 8001 0 0 0 0 3 5 0 0 FFFFTFTFFFFFFF2 83 3 15 1 2 3 \
79 15 16 SDL/TYSA_COLOUR1 0 ";
        let doc = parse_doc(text).unwrap();
        let a = doc.node(13).unwrap();
        assert_eq!(doc.ty(a), 81);
        let def = doc.ptr(a, F::Definition).unwrap();
        let id = doc.ptr(def, F::Identifier).unwrap();
        assert_eq!(doc.string(id, F::String), b"SDL/TYSA_COLOUR");
        let rv = doc.ptr_at(a, F::Fields, 0).unwrap();
        assert_eq!(doc.arr(rv, F::Values), &[1.0, 2.0, 3.0]);
    }

    /// Documented real-file examples: a LIST edit list (insert, delete,
    /// implicit drop of the base tail) and a REGION append.
    #[test]
    fn embedded_edit_lists() {
        let text = b"T51 : TRANSMIT FILE created by modeller version 320125523 SCH_3201255_32001_13006229 0 \
70 11 CI9 list_type0 0 1 uI10 notransmit0 0 1 lCCCDCCDI12 finger_index0 0 1 dI12 finger_block1012 0 CZ\
3 0 4 T1 0 0 13 20 1 15 15 19 8 CCCCCCCA5 owner12 0 Z9 1 0 1 17 0 23 V0 1 0 ";
        let doc = parse_doc(text).unwrap();
        let l = doc.node(3).unwrap();
        let lay = &doc.layouts[doc.nodes[l as usize].layout as usize];
        let names: Vec<&str> = lay.fields.iter().map(|f| &*f.name).collect();
        assert_eq!(
            names,
            [
                "node_id",
                "list_type",
                "notransmit",
                "owner",
                "next",
                "previous",
                "list_length",
                "block_length",
                "finger_index",
                "finger_block",
                "list_block"
            ]
        );
        let v0 = doc.nodes[l as usize].v0 as usize;
        assert_eq!(
            &doc.vals[v0..v0 + 11],
            &[0.0, 4.0, 1.0, 1.0, 0.0, 0.0, 13.0, 20.0, 1.0, 15.0, 15.0]
        );
        let r = doc.node(9).unwrap();
        assert_eq!(doc.chr(r, F::Type), b'V');
        assert_eq!(doc.real(r, F::Owner), 0.0);
        assert_eq!(doc.real(r, F::Next), 17.0);
    }

    #[test]
    fn rejects_old_schema() {
        let text =
            b"T50 : TRANSMIT FILE created by modeller version 90129715 SCH_901297_90080 12 1 ";
        let e = parse_doc(text).err().unwrap();
        assert!(e.contains("not supported"), "{e}");
    }

    /// Embedded schema: edit list (LIMIT with an inserted char), a new type
    /// declaration (INTERSECTION_DATA), user fields and the terminator.
    #[test]
    fn embedded_schema() {
        let text = b"T51 : TRANSMIT FILE created by modeller version 320125523 SCH_3201255_32001_13006229 1 \
41 3 CI8 term_use0 0 1 cCZ1 1634 L?-.039 .052 -.094 0 \
204 2 17 INTERSECTION_DATA17 Intersection data7 uv_type0 0 1 u6 values0 1 1 fT2 1636 2 .5 .25 7 \
19 255 9 1 0 1 17 0 23 V0 1 0 ";
        let doc = parse_doc(text).unwrap();
        let l = doc.node(1634).unwrap();
        assert_eq!(doc.chr(l, F::Type), b'L');
        assert_eq!(doc.arr(l, F::Hvec), &[-0.039, 0.052, -0.094]);
        let d = doc.node(1636).unwrap();
        assert_eq!(doc.arr(d, F::Values), &[0.5, 0.25]);
        let r = doc.node(9).unwrap();
        assert_eq!(doc.chr(r, F::Type), b'V');
        assert_eq!(doc.ptr(r, F::Shell), None); // 0 -> null
    }
}
