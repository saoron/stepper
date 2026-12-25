//! Decoders for meshopt-compressed buffer views (`EXT_meshopt_compression`
//! and `KHR_meshopt_compression`): the attribute codec (versions 0 and 1),
//! the triangle and index-sequence codecs, and the octahedral, quaternion,
//! exponential and colour filters.
//!
//! Written from the bitstream appendix of the two extension specifications.
//! It follows the scalar reference decoder in meshoptimizer (MIT licence,
//! copyright Arseny Kapoulkine) step for step, so it accepts the same
//! streams and produces the same bytes. Its licence is in
//! THIRD-PARTY-NOTICES.md.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Attributes,
    Triangles,
    Indices,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    None,
    Octahedral,
    Quaternion,
    Exponential,
    Color,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        Some(match s {
            "ATTRIBUTES" => Mode::Attributes,
            "TRIANGLES" => Mode::Triangles,
            "INDICES" => Mode::Indices,
            _ => return None,
        })
    }
}

impl Filter {
    pub fn parse(s: &str) -> Option<Filter> {
        Some(match s {
            "NONE" => Filter::None,
            "OCTAHEDRAL" => Filter::Octahedral,
            "QUATERNION" => Filter::Quaternion,
            "EXPONENTIAL" => Filter::Exponential,
            "COLOR" => Filter::Color,
            _ => return None,
        })
    }
}

/// Largest view we decode; a bound against absurd counts in a damaged file.
const MAX_BYTES: usize = 1 << 31;

/// Decode `count` elements of `stride` bytes from `src`.
pub fn decode(
    src: &[u8],
    count: usize,
    stride: usize,
    mode: Mode,
    filter: Filter,
) -> Result<Vec<u8>, String> {
    let len = count
        .checked_mul(stride)
        .filter(|&n| n <= MAX_BYTES)
        .ok_or("compressed view too large")?;
    // No stream expands more than about 1024:1 (an all-zero attribute
    // stream costs a control byte per 4 x 256 bytes); a larger claim is a
    // damaged file, not something to allocate for.
    if len > src.len().saturating_mul(1024) + (1 << 16) {
        return Err("compressed view is shorter than its element count needs".into());
    }
    let mut out = vec![0u8; len];
    match mode {
        Mode::Attributes => {
            decode_vertices(&mut out, count, stride, src)?;
            apply_filter(&mut out, stride, filter)?;
        }
        Mode::Triangles | Mode::Indices => {
            if filter != Filter::None {
                return Err("index data cannot be filtered".into());
            }
            if stride != 2 && stride != 4 {
                return Err(format!("index stride {stride} (must be 2 or 4)"));
            }
            if mode == Mode::Triangles {
                decode_triangles(&mut out, count, stride, src)?;
            } else {
                decode_sequence(&mut out, count, stride, src)?;
            }
        }
    }
    Ok(out)
}

fn truncated() -> String {
    "compressed data ends early".into()
}

struct Reader<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.i.checked_add(n).filter(|&e| e <= self.s.len());
        let end = end.ok_or_else(truncated)?;
        let out = &self.s[self.i..end];
        self.i = end;
        Ok(out)
    }

    fn byte(&mut self) -> Result<u8, String> {
        let b = *self.s.get(self.i).ok_or_else(truncated)?;
        self.i += 1;
        Ok(b)
    }

    /// Unsigned LEB128, at most five bytes.
    fn vbyte(&mut self) -> Result<u32, String> {
        let lead = self.byte()?;
        if lead < 128 {
            return Ok(lead as u32);
        }
        let mut v = (lead & 127) as u32;
        let mut shift = 7;
        for _ in 0..4 {
            let g = self.byte()?;
            v |= ((g & 127) as u32) << shift;
            shift += 7;
            if g < 128 {
                break;
            }
        }
        Ok(v)
    }
}

fn unzigzag8(v: u8) -> u8 {
    (0u8.wrapping_sub(v & 1)) ^ (v >> 1)
}

fn unzigzag16(v: u16) -> u16 {
    (0u16.wrapping_sub(v & 1)) ^ (v >> 1)
}

// ---------------------------------------------------------------------------
// Attributes

fn decode_vertices(out: &mut [u8], count: usize, size: usize, src: &[u8]) -> Result<(), String> {
    if size == 0 || size > 256 || !size.is_multiple_of(4) {
        return Err(format!(
            "attribute stride {size} (must be a multiple of 4, at most 256)"
        ));
    }
    let (&header, data) = src.split_first().ok_or_else(truncated)?;
    if header & 0xf0 != 0xa0 {
        return Err("not a meshopt attribute stream".into());
    }
    let version = header & 0x0f;
    if version > 1 {
        return Err(format!(
            "meshopt attribute codec version {version} is not supported"
        ));
    }
    // The tail: padding, the baseline element and (version 1) channel modes.
    let tail_size = size + if version == 0 { 0 } else { size / 4 };
    let tail_pad = tail_size.max(if version == 0 { 32 } else { 24 });
    if data.len() < tail_pad {
        return Err(truncated());
    }
    let tail = &data[data.len() - tail_size..];
    let mut last = [0u8; 256];
    last[..size].copy_from_slice(&tail[..size]);
    let channels = &tail[size..];
    // Blocks never read into the tail: a valid stream ends exactly there.
    let body = &data[..data.len() - tail_pad];
    let mut r = Reader { s: body, i: 0 };

    const BITS_V0: [u8; 4] = [0, 2, 4, 8];
    const BITS_V1: [u8; 5] = [0, 1, 2, 4, 8];
    let block = ((8192 / size) & !15).min(256);
    let mut bytes = [[0u8; 256]; 4];
    let mut v0 = 0;
    while v0 < count {
        let n = block.min(count - v0);
        let aligned = (n + 15) & !15;
        let control = if version == 0 {
            &[][..]
        } else {
            r.take(size / 4)?
        };
        for k in (0..size).step_by(4) {
            let ctrl_byte = if version == 0 { 0 } else { control[k / 4] };
            for (j, b) in bytes.iter_mut().enumerate() {
                match (ctrl_byte >> (j * 2)) & 3 {
                    3 => b[..n].copy_from_slice(r.take(n)?),
                    2 => b[..n].fill(0),
                    ctrl => {
                        let bits = if version == 0 {
                            &BITS_V0[..]
                        } else {
                            &BITS_V1[ctrl as usize..ctrl as usize + 4]
                        };
                        decode_bytes(&mut r, &mut b[..aligned], bits)?;
                    }
                }
            }
            let channel = if version == 0 { 0 } else { channels[k / 4] };
            let base = v0 * size + k;
            match channel & 3 {
                0 => {
                    for (j, b) in bytes.iter().enumerate() {
                        let mut p = last[k + j];
                        for (i, &d) in b[..n].iter().enumerate() {
                            p = p.wrapping_add(unzigzag8(d));
                            out[base + i * size + j] = p;
                        }
                    }
                }
                1 => {
                    for h in [0, 2] {
                        let mut p = u16::from_le_bytes([last[k + h], last[k + h + 1]]);
                        for i in 0..n {
                            let d = u16::from_le_bytes([bytes[h][i], bytes[h + 1][i]]);
                            p = p.wrapping_add(unzigzag16(d));
                            let o = base + i * size + h;
                            out[o..o + 2].copy_from_slice(&p.to_le_bytes());
                        }
                    }
                }
                2 => {
                    let rot = (32 - (channel >> 4) as u32) & 31;
                    let mut p =
                        u32::from_le_bytes([last[k], last[k + 1], last[k + 2], last[k + 3]]);
                    for i in 0..n {
                        let d = u32::from_le_bytes([
                            bytes[0][i],
                            bytes[1][i],
                            bytes[2][i],
                            bytes[3][i],
                        ]);
                        p ^= d.rotate_left(rot);
                        let o = base + i * size;
                        out[o..o + 4].copy_from_slice(&p.to_le_bytes());
                    }
                }
                _ => return Err("bad meshopt channel mode".into()),
            }
        }
        let end = (v0 + n) * size;
        last[..size].copy_from_slice(&out[end - size..end]);
        v0 += n;
    }
    if r.i != body.len() {
        return Err("meshopt attribute stream has extra data".into());
    }
    Ok(())
}

/// One byte position of a block: 2 header bits per group of 16, then the
/// groups. `bits` maps the header value to the group's bit width.
fn decode_bytes(r: &mut Reader, out: &mut [u8], bits: &[u8]) -> Result<(), String> {
    let groups = out.len() / 16;
    let header = r.take(groups.div_ceil(4))?;
    for (g, chunk) in out.chunks_exact_mut(16).enumerate() {
        let sel = (header[g / 4] >> ((g % 4) * 2)) & 3;
        decode_group(r, chunk, bits[sel as usize])?;
    }
    Ok(())
}

/// Sixteen deltas at a bit width; a value of all ones means the delta
/// follows as a whole byte after the packed bits.
fn decode_group(r: &mut Reader, out: &mut [u8], bits: u8) -> Result<(), String> {
    match bits {
        0 => out.fill(0),
        8 => out.copy_from_slice(r.take(16)?),
        1 => {
            // Least significant bit first (unlike the wider widths).
            let p = r.take(2)?;
            for (i, o) in out.iter_mut().enumerate() {
                let e = (p[i >> 3] >> (i & 7)) & 1;
                *o = if e == 1 { r.byte()? } else { e };
            }
        }
        2 => {
            let p = r.take(4)?;
            for (i, o) in out.iter_mut().enumerate() {
                let e = (p[i >> 2] >> (6 - 2 * (i & 3))) & 3;
                *o = if e == 3 { r.byte()? } else { e };
            }
        }
        4 => {
            let p = r.take(8)?;
            for (i, o) in out.iter_mut().enumerate() {
                let e = (p[i >> 1] >> (4 - 4 * (i & 1))) & 15;
                *o = if e == 15 { r.byte()? } else { e };
            }
        }
        _ => unreachable!("bit widths come from fixed tables"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Triangles and index sequences

fn put_index(out: &mut [u8], i: usize, size: usize, v: u32) {
    if size == 2 {
        out[i * 2..i * 2 + 2].copy_from_slice(&(v as u16).to_le_bytes());
    } else {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
}

fn decode_triangles(out: &mut [u8], count: usize, size: usize, src: &[u8]) -> Result<(), String> {
    if !count.is_multiple_of(3) {
        return Err("triangle index count is not a multiple of 3".into());
    }
    let tris = count / 3;
    if src.len() < 1 + tris + 16 {
        return Err(truncated());
    }
    if src[0] & 0xf0 != 0xe0 {
        return Err("not a meshopt triangle stream".into());
    }
    let version = src[0] & 0x0f;
    if version > 1 {
        return Err(format!(
            "meshopt triangle codec version {version} is not supported"
        ));
    }
    let fecmax = if version >= 1 { 13 } else { 15 };
    let codes = &src[1..1 + tris];
    // The last 16 bytes are the codeaux table; extra data stops before it.
    let table_at = src.len() - 16;
    let aux = &src[table_at..];
    let mut r = Reader {
        s: &src[..table_at],
        i: 1 + tris,
    };

    let mut edges = [[u32::MAX; 2]; 16];
    let mut eo = 0usize;
    let mut verts = [u32::MAX; 16];
    let mut vo = 0usize;
    let mut next = 0u32;
    let mut last = 0u32;
    fn push_edge(edges: &mut [[u32; 2]; 16], eo: &mut usize, a: u32, b: u32) {
        edges[*eo] = [a, b];
        *eo = (*eo + 1) & 15;
    }
    fn push_vert(verts: &mut [u32; 16], vo: &mut usize, v: u32, cond: bool) {
        verts[*vo] = v;
        *vo = (*vo + cond as usize) & 15;
    }
    fn index(r: &mut Reader, last: u32) -> Result<u32, String> {
        let v = r.vbyte()?;
        Ok(last.wrapping_add((v >> 1) ^ 0u32.wrapping_sub(v & 1)))
    }

    for (t, &code) in codes.iter().enumerate() {
        let (a, b, c);
        if code < 0xf0 {
            // A recent edge, plus a new, recent or explicit third vertex.
            let fe = (code >> 4) as usize;
            [a, b] = edges[eo.wrapping_sub(1 + fe) & 15];
            let fec = (code & 15) as usize;
            if fec < fecmax {
                let cf = verts[vo.wrapping_sub(1 + fec) & 15];
                c = if fec == 0 { next } else { cf };
                next = next.wrapping_add((fec == 0) as u32);
                push_vert(&mut verts, &mut vo, c, fec == 0);
            } else {
                // 13 and 14 are last - 1 and last + 1 (version 1).
                c = if fec != 15 {
                    last.wrapping_add((fec as u32 * 2).wrapping_sub(27))
                } else {
                    index(&mut r, last)?
                };
                last = c;
                push_vert(&mut verts, &mut vo, c, true);
            }
            push_edge(&mut edges, &mut eo, c, b);
            push_edge(&mut edges, &mut eo, a, c);
        } else {
            let (feb, fec);
            if code < 0xfe {
                // Three vertices described by an entry of the codeaux table.
                let codeaux = aux[(code & 15) as usize];
                (feb, fec) = ((codeaux >> 4) as usize, (codeaux & 15) as usize);
                a = next;
                next = next.wrapping_add(1);
                let bf = verts[vo.wrapping_sub(feb) & 15];
                b = if feb == 0 { next } else { bf };
                next = next.wrapping_add((feb == 0) as u32);
                let cf = verts[vo.wrapping_sub(fec) & 15];
                c = if fec == 0 { next } else { cf };
                next = next.wrapping_add((fec == 0) as u32);
            } else {
                // The same spelled out in a data byte, with explicit indices.
                let codeaux = r.byte()?;
                (feb, fec) = ((codeaux >> 4) as usize, (codeaux & 15) as usize);
                if codeaux == 0 {
                    next = 0;
                }
                let mut take = |fe: usize| {
                    if fe == 0 {
                        next = next.wrapping_add(1);
                        next.wrapping_sub(1)
                    } else {
                        verts[vo.wrapping_sub(fe) & 15]
                    }
                };
                let explicit_a = code == 0xff;
                let mut aa = if explicit_a { 0 } else { take(0) };
                let mut bb = take(feb);
                let mut cc = take(fec);
                if explicit_a {
                    aa = index(&mut r, last)?;
                    last = aa;
                }
                if feb == 15 {
                    bb = index(&mut r, last)?;
                    last = bb;
                }
                if fec == 15 {
                    cc = index(&mut r, last)?;
                    last = cc;
                }
                (a, b, c) = (aa, bb, cc);
            }
            push_vert(&mut verts, &mut vo, a, true);
            push_vert(&mut verts, &mut vo, b, feb == 0 || feb == 15);
            push_vert(&mut verts, &mut vo, c, fec == 0 || fec == 15);
            push_edge(&mut edges, &mut eo, b, a);
            push_edge(&mut edges, &mut eo, c, b);
            push_edge(&mut edges, &mut eo, a, c);
        }
        put_index(out, t * 3, size, a);
        put_index(out, t * 3 + 1, size, b);
        put_index(out, t * 3 + 2, size, c);
    }
    if r.i != table_at {
        return Err("meshopt triangle stream has extra data".into());
    }
    Ok(())
}

fn decode_sequence(out: &mut [u8], count: usize, size: usize, src: &[u8]) -> Result<(), String> {
    if src.len() < 1 + count + 4 {
        return Err(truncated());
    }
    if src[0] & 0xf0 != 0xd0 {
        return Err("not a meshopt index stream".into());
    }
    let version = src[0] & 0x0f;
    if version > 1 {
        return Err(format!(
            "meshopt index codec version {version} is not supported"
        ));
    }
    // A 4-byte tail follows the data.
    let end = src.len() - 4;
    let mut r = Reader {
        s: &src[..end],
        i: 1,
    };
    let mut last = [0u32; 2];
    for i in 0..count {
        let v = r.vbyte()?;
        let base = (v & 1) as usize;
        let v = v >> 1;
        let d = (v >> 1) ^ 0u32.wrapping_sub(v & 1);
        last[base] = last[base].wrapping_add(d);
        put_index(out, i, size, last[base]);
    }
    if r.i != end {
        return Err("meshopt index stream has extra data".into());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Filters

fn apply_filter(out: &mut [u8], stride: usize, filter: Filter) -> Result<(), String> {
    let bad = |what: &str| Err(format!("{what} filter with stride {stride}"));
    match filter {
        Filter::None => {}
        Filter::Octahedral => match stride {
            4 => out.chunks_exact_mut(4).for_each(|e| {
                let v = [e[0] as i8 as f32, e[1] as i8 as f32, e[2] as i8 as f32];
                let [x, y, z] = octahedral(v, 127.0);
                e[0] = x as i8 as u8;
                e[1] = y as i8 as u8;
                e[2] = z as i8 as u8;
            }),
            8 => out.chunks_exact_mut(8).for_each(|e| {
                let v = [
                    i16_at(e, 0) as f32,
                    i16_at(e, 2) as f32,
                    i16_at(e, 4) as f32,
                ];
                let [x, y, z] = octahedral(v, 32767.0);
                e[0..2].copy_from_slice(&(x as i16).to_le_bytes());
                e[2..4].copy_from_slice(&(y as i16).to_le_bytes());
                e[4..6].copy_from_slice(&(z as i16).to_le_bytes());
            }),
            _ => return bad("octahedral"),
        },
        Filter::Quaternion => {
            if stride != 8 {
                return bad("quaternion");
            }
            for e in out.chunks_exact_mut(8) {
                let q = quaternion([i16_at(e, 0), i16_at(e, 2), i16_at(e, 4), i16_at(e, 6)]);
                for (k, v) in q.iter().enumerate() {
                    e[k * 2..k * 2 + 2].copy_from_slice(&v.to_le_bytes());
                }
            }
        }
        Filter::Exponential => {
            if !stride.is_multiple_of(4) {
                return bad("exponential");
            }
            for e in out.chunks_exact_mut(4) {
                let v = u32::from_le_bytes([e[0], e[1], e[2], e[3]]);
                // 2^e * m, exactly: the mantissa has at most 24 bits.
                let m = ((v << 8) as i32) >> 8;
                let x = (v as i32) >> 24;
                let f = f32::from_bits(((x + 127) as u32) << 23) * m as f32;
                e.copy_from_slice(&f.to_bits().to_le_bytes());
            }
        }
        Filter::Color => match stride {
            4 => out.chunks_exact_mut(4).for_each(|e| {
                let c = color(
                    [
                        e[0] as i32,
                        e[1] as i8 as i32,
                        e[2] as i8 as i32,
                        e[3] as i32,
                    ],
                    255.0,
                );
                for (o, v) in e.iter_mut().zip(c) {
                    *o = v as u8;
                }
            }),
            8 => out.chunks_exact_mut(8).for_each(|e| {
                let u = |k: usize| u16::from_le_bytes([e[k], e[k + 1]]);
                let c = color(
                    [
                        u(0) as i32,
                        u(2) as i16 as i32,
                        u(4) as i16 as i32,
                        u(6) as i32,
                    ],
                    65535.0,
                );
                for (k, v) in c.iter().enumerate() {
                    e[k * 2..k * 2 + 2].copy_from_slice(&(*v as u16).to_le_bytes());
                }
            }),
            _ => return bad("colour"),
        },
    }
    Ok(())
}

fn i16_at(e: &[u8], k: usize) -> i16 {
    i16::from_le_bytes([e[k], e[k + 1]])
}

/// Round half away from zero, to an integer.
fn round(v: f32) -> i32 {
    (v + if v >= 0.0 { 0.5 } else { -0.5 }) as i32
}

/// x, y in octahedral coordinates and z = 1.0, all at the same bit count,
/// to a unit vector scaled to `max`.
fn octahedral([x, y, one]: [f32; 3], max: f32) -> [i32; 3] {
    let z = one - x.abs() - y.abs();
    let t = z.min(0.0);
    let x = x + if x >= 0.0 { t } else { -t };
    let y = y + if y >= 0.0 { t } else { -t };
    let s = max / (x * x + y * y + z * z).sqrt();
    [round(x * s), round(y * s), round(z * s)]
}

/// Three components scaled by sqrt(2), and 1.0 with the index of the
/// dropped largest component in its two low bits.
fn quaternion(q: [i16; 4]) -> [i16; 4] {
    let scale = 32767.0 / 2f32.sqrt();
    let s = (q[3] | 3) as f32;
    let (x, y, z) = (q[0] as f32, q[1] as f32, q[2] as f32);
    let ww = s * s * 2.0 - x * x - y * y - z * z;
    let w = ww.max(0.0).sqrt();
    let ss = scale / s;
    let qc = (q[3] & 3) as usize;
    let mut out = [0i16; 4];
    out[(qc + 1) & 3] = round(x * ss) as i16;
    out[(qc + 2) & 3] = round(y * ss) as i16;
    out[(qc + 3) & 3] = round(z * ss) as i16;
    out[qc] = round(w * ss) as i16;
    out
}

/// YCoCg with alpha, at a bit count set by alpha's top bit, to RGBA at
/// full range `max`.
fn color([y, co, cg, a]: [i32; 4], max: f32) -> [i32; 4] {
    let mut s = a;
    s |= s >> 1;
    s |= s >> 2;
    s |= s >> 4;
    s |= s >> 8;
    let r = y + co - cg;
    let g = y + cg;
    let b = y - co - cg;
    let a = ((a << 1) & s) | (a & 1);
    let ss = max / s.max(1) as f32;
    [r, g, b, a].map(|v| (v as f32 * ss + 0.5) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_bit_group_from_the_spec() {
        // The worked example in the extension's bitstream appendix.
        let src = [0x17, 0x5f, 0xf0, 0xbc, 0x77, 0xa9, 0x21, 0x00, 0x34, 0xb5];
        let mut r = Reader { s: &src, i: 0 };
        let mut out = [0u8; 16];
        decode_group(&mut r, &mut out, 4).unwrap();
        assert_eq!(r.i, src.len());
        let deltas: Vec<i8> = out.iter().map(|&v| unzigzag8(v) as i8).collect();
        assert_eq!(
            deltas,
            [-1, -4, -3, 26, -91, 0, -6, 6, -4, -4, 5, -5, 1, -1, 0, 0]
        );
    }

    #[test]
    fn vbyte_examples() {
        // The specification's third example prints 0x1fd005, but its own
        // LEB128 rule (and the reference decoder) give 0x1507f.
        for (bytes, v) in [
            (&[0x7f][..], 0x7f),
            (&[0x81, 0x04], 0x201),
            (&[0xff, 0xa0, 0x05], 0x1507f),
        ] {
            let mut r = Reader { s: bytes, i: 0 };
            assert_eq!(r.vbyte().unwrap(), v);
            assert_eq!(r.i, bytes.len());
        }
    }

    /// The smallest attribute stream: one 4-byte element whose delta from
    /// the baseline is zero.
    #[test]
    fn attributes_baseline_only() {
        let mut src = vec![0xa0, 0b0000_0000, 0b0000_0000, 0b0000_0000, 0b0000_0000];
        // Tail: 32 bytes, ending with the baseline element.
        src.extend_from_slice(&[0; 28]);
        src.extend_from_slice(&[1, 2, 3, 4]);
        let out = decode(&src, 1, 4, Mode::Attributes, Filter::None).unwrap();
        assert_eq!(out, [1, 2, 3, 4]);
        // One byte short, or one byte too many, is rejected.
        let mut short = src.clone();
        short.remove(1);
        assert!(decode(&short, 1, 4, Mode::Attributes, Filter::None).is_err());
        let mut long = src.clone();
        long.insert(5, 0);
        assert!(decode(&long, 1, 4, Mode::Attributes, Filter::None).is_err());
    }

    #[test]
    fn index_sequence() {
        // Deltas +5, +1, -2 on baseline 0, then +7 on baseline 1.
        let enc = |base: u32, d: i32| ((((d << 1) ^ (d >> 31)) as u32) << 1) | base;
        let mut src = vec![0xd1];
        for (b, d) in [(0, 5), (0, 1), (0, -2), (1, 7)] {
            src.push(enc(b, d) as u8);
        }
        src.extend_from_slice(&[0; 4]);
        let out = decode(&src, 4, 4, Mode::Indices, Filter::None).unwrap();
        let v: Vec<u32> = out
            .chunks(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        assert_eq!(v, [5, 6, 4, 7]);
    }

    #[test]
    fn triangles_explicit() {
        // Two triangles, both spelled out: 0xfe (a = next), codeaux 0x00
        // (b, c = next) gives 0 1 2; then 0xff with codeaux 0xff gives
        // three explicit indices 7, 5, 9 as zigzag deltas from `last`.
        let zz = |d: i32| ((d << 1) ^ (d >> 31)) as u8;
        let mut src = vec![0xe1, 0xfe, 0xff, 0x00, 0xff, zz(7), zz(-2), zz(4)];
        src.extend_from_slice(&[0; 16]);
        let out = decode(&src, 6, 2, Mode::Triangles, Filter::None).unwrap();
        let v: Vec<u16> = out
            .chunks(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(v, [0, 1, 2, 7, 5, 9]);
    }

    #[test]
    fn filters() {
        // Octahedral: (0, 0, 1) at 8 bits is +Z.
        let mut e = [0u8, 0, 127, 9];
        apply_filter(&mut e, 4, Filter::Octahedral).unwrap();
        assert_eq!(e, [0, 0, 127, 9]);
        // Quaternion: all three small components zero, largest is w (3).
        let one = (32767i16 & !3) | 3;
        let mut q = [0u8; 8];
        q[6..8].copy_from_slice(&one.to_le_bytes());
        apply_filter(&mut q, 8, Filter::Quaternion).unwrap();
        assert_eq!(i16_at(&q, 6), 32767);
        assert_eq!((i16_at(&q, 0), i16_at(&q, 2), i16_at(&q, 4)), (0, 0, 0));
        // Exponential: 3 * 2^-2.
        let v = ((-2i32 as u32) << 24) | 3;
        let mut x = v.to_le_bytes();
        apply_filter(&mut x, 4, Filter::Exponential).unwrap();
        assert_eq!(f32::from_le_bytes(x), 0.75);
        // Colour: grey Y = 100 at 8 bits (alpha 0x80 | 0x7f = opaque).
        let mut c = [100u8, 0, 0, 0xff];
        apply_filter(&mut c, 4, Filter::Color).unwrap();
        assert_eq!(c, [100, 100, 100, 255]);
    }
}
