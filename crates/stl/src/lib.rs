//! STL reader, ASCII and binary, built straight into render meshes.
//!
//! - An ASCII file can hold several solids; each becomes one [`Solid`]. A
//!   binary file is a single solid.
//! - Triangles are shaded flat. Their normals come from the vertices: the
//!   normals stored in STL files are often zero or wrong.
//! - Facet colours in a binary file's attribute bytes are read in both
//!   common layouts, Materialise Magics and VisCAM / SolidView.
//! - STL has no units or axes: the numbers are taken as millimetres, Z-up.
//! - Feature edges (borders and creases) stand in for the B-rep edges.

use rayon::prelude::*;
use std::time::{Duration, Instant};
use stepper_kernel::edges::feature_edges;
use stepper_kernel::mesh::pack_rgba;
use stepper_kernel::{Mesh, TessOptions};

type Tri = [[f32; 3]; 3];

#[derive(Debug, Default)]
pub struct Solid {
    /// Its name in the file; empty if it has none.
    pub name: String,
    pub mesh: Mesh,
}

#[derive(Debug, Default)]
pub struct Stl {
    /// The solids that have something to draw.
    pub solids: Vec<Solid>,
    /// Triangles read, including those too thin to draw.
    pub triangles: usize,
    pub warnings: Vec<String>,
    pub parse: Duration,
    /// Normals and edges.
    pub build: Duration,
}

/// Header, then the triangle count.
const HEADER: usize = 80;
const DATA: usize = HEADER + 4;
/// Normal, three vertices and the attribute bytes.
const RECORD: usize = 50;
/// Neighbouring triangles must differ by about 30° to make a crease edge.
const CREASE: f32 = 0.866;
/// ASCII text parsed as one task.
const CHUNK: usize = 1 << 20;

/// An STL file, told by its content: text that opens with `solid` and goes
/// on to a facet, or a binary file exactly as long as its count says.
pub fn is_stl(buf: &[u8]) -> bool {
    is_ascii(buf)
        || (buf.len() > DATA
            && buf.len() as u64 == DATA as u64 + RECORD as u64 * stored_count(buf) as u64)
}

fn stored_count(buf: &[u8]) -> u32 {
    u32::from_le_bytes([buf[80], buf[81], buf[82], buf[83]])
}

/// Many binary files open with `solid` too, so that alone does not decide.
fn is_ascii(buf: &[u8]) -> bool {
    let head = &buf[..buf.len().min(4096)];
    let text = trim_start(head);
    if !starts_with(text, b"solid") || head.contains(&0) {
        return false;
    }
    let has = |w: &[u8]| text.windows(w.len()).any(|x| x.eq_ignore_ascii_case(w));
    has(b"facet") || has(b"endsolid")
}

fn trim_start(buf: &[u8]) -> &[u8] {
    buf.strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(buf)
        .trim_ascii_start()
}

fn starts_with(s: &[u8], word: &[u8]) -> bool {
    s.len() >= word.len() && s[..word.len()].eq_ignore_ascii_case(word)
}

/// Triangles of one solid, as read.
#[derive(Default)]
struct Raw {
    name: String,
    tris: Vec<Tri>,
    /// One per triangle, or empty.
    colors: Vec<u32>,
}

pub fn read(buf: &[u8]) -> Result<Stl, String> {
    let t = Instant::now();
    let mut out = Stl::default();
    let raw = if is_ascii(buf) {
        read_ascii(buf, &mut out.warnings)
    } else {
        vec![read_binary(buf, &mut out.warnings)?]
    };
    out.triangles = raw.iter().map(|r| r.tris.len()).sum();
    out.parse = t.elapsed();
    if out.triangles > u32::MAX as usize / 6 {
        return Err("too many triangles".into());
    }

    let t = Instant::now();
    let built: Vec<(Solid, usize)> = raw.into_par_iter().map(build).collect();
    let bad: usize = built.iter().map(|b| b.1).sum();
    if bad > 0 {
        out.warnings.push(format!(
            "{bad} triangle(s) with coordinates that are not finite numbers were skipped"
        ));
    }
    out.solids = built
        .into_iter()
        .map(|b| b.0)
        .filter(|s| !s.mesh.is_empty())
        .collect();
    if out.solids.is_empty() {
        return Err(match out.warnings.first() {
            Some(w) => format!("nothing to draw ({w})"),
            None => "the STL file has no triangles to draw".into(),
        });
    }
    out.build = t.elapsed();
    Ok(out)
}

// ---------------------------------------------------------------------------
// Binary

fn read_binary(buf: &[u8], warnings: &mut Vec<String>) -> Result<Raw, String> {
    if buf.len() < DATA {
        return Err("not an STL file, or cut short".into());
    }
    // Some writers leave the count at zero, or lose the end of the file.
    let stored = stored_count(buf) as usize;
    let present = (buf.len() - DATA) / RECORD;
    let n = if stored == 0 {
        present
    } else {
        stored.min(present)
    };
    if n != stored {
        warnings.push(format!(
            "the file says it has {stored} triangles, but holds {present}"
        ));
    }
    let records = &buf[DATA..DATA + n * RECORD];
    let f = |r: &[u8], i: usize| f32::from_le_bytes([r[i], r[i + 1], r[i + 2], r[i + 3]]);
    let tris = records
        .par_chunks_exact(RECORD)
        .map(|r| [12, 24, 36].map(|v| [f(r, v), f(r, v + 4), f(r, v + 8)]))
        .collect();
    Ok(Raw {
        name: String::new(),
        tris,
        colors: facet_colors(&buf[..HEADER], records),
    })
}

/// Colours from the attribute bytes; empty if the file has none.
///
/// Magics puts `COLOR=` and the part's RGBA in the header. A facet then has
/// its own colour (red in the low bits) when bit 15 is clear. VisCAM and
/// SolidView have no header mark, set bit 15 on a coloured facet and keep
/// blue in the low bits.
fn facet_colors(header: &[u8], records: &[u8]) -> Vec<u32> {
    let attr = |r: &[u8]| u16::from_le_bytes([r[48], r[49]]);
    let level = |a: u16, shift: u32| ((a >> shift) & 31) as f32 / 31.0;
    let records = records.par_chunks_exact(RECORD);
    let part = memchr::memmem::find(header, b"COLOR=")
        .and_then(|i| header.get(i + 6..i + 9))
        .map(|c| pack_rgba([c[0], c[1], c[2], 255].map(|x| x as f32 / 255.0)));
    if let Some(part) = part {
        // All zero means attributes left unused, not a black part.
        let used = records.clone().any(|r| attr(r) != 0);
        return records
            .map(|r| match attr(r) {
                a if used && a & 0x8000 == 0 => {
                    pack_rgba([level(a, 0), level(a, 5), level(a, 10), 1.0])
                }
                _ => part,
            })
            .collect();
    }
    if !records.clone().any(|r| attr(r) & 0x8000 != 0) {
        return Vec::new();
    }
    let plain = pack_rgba(TessOptions::default().default_color);
    records
        .map(|r| match attr(r) {
            a if a & 0x8000 != 0 => pack_rgba([level(a, 10), level(a, 5), level(a, 0), 1.0]),
            _ => plain,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// ASCII

/// What one chunk of text holds. `solids[0]` continues the solid that was
/// open where the chunk starts.
struct Chunk {
    solids: Vec<Raw>,
    bad: usize,
}

fn read_ascii(buf: &[u8], warnings: &mut Vec<String>) -> Vec<Raw> {
    let chunks: Vec<Chunk> = split(trim_start(buf), CHUNK)
        .into_par_iter()
        .map(parse_chunk)
        .collect();
    let mut solids: Vec<Raw> = Vec::new();
    let mut bad = 0;
    for c in chunks {
        bad += c.bad;
        let mut parts = c.solids.into_iter();
        let first = parts.next().unwrap_or_default();
        match solids.last_mut() {
            Some(open) => open.tris.extend(first.tris),
            None => solids.push(first),
        }
        solids.extend(parts);
    }
    if bad > 0 {
        warnings.push(format!("{bad} facet(s) could not be read and were skipped"));
    }
    solids
}

/// Cut the text just after `endfacet` lines, into pieces of about `size`.
fn split(mut text: &[u8], size: usize) -> Vec<&[u8]> {
    let mut out = Vec::new();
    while text.len() > size {
        let mut at = size;
        let cut = loop {
            // The next whole line.
            let Some(i) = memchr::memchr(b'\n', &text[at..]) else {
                break text.len();
            };
            let line = at + i + 1;
            if starts_with(text[line..].trim_ascii_start(), b"endfacet") {
                let word = text.len() - text[line..].trim_ascii_start().len();
                break word + b"endfacet".len();
            }
            at = line;
        };
        let (a, b) = text.split_at(cut);
        out.push(a);
        text = b;
    }
    out.push(text);
    out
}

fn parse_chunk(text: &[u8]) -> Chunk {
    let mut solids = vec![Raw::default()];
    let mut bad = 0;
    let mut corners: Vec<[f32; 3]> = Vec::with_capacity(4);
    let mut ok = true;
    let mut at = 0;
    while let Some(word) = token(text, &mut at) {
        let is = |w: &[u8]| word.eq_ignore_ascii_case(w);
        if is(b"vertex") {
            let mut p = [0.0f32; 3];
            for c in &mut p {
                // Read ahead without stepping over a keyword.
                let mut next = at;
                match token(text, &mut next).and_then(number) {
                    Some(x) => {
                        *c = x;
                        at = next;
                    }
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            corners.push(p);
        } else if is(b"endloop") {
            if ok && corners.len() >= 3 {
                // Some writers put whole polygons in a loop.
                let tris = &mut solids.last_mut().unwrap().tris;
                for i in 1..corners.len() - 1 {
                    tris.push([corners[0], corners[i], corners[i + 1]]);
                }
            } else {
                bad += 1;
            }
            corners.clear();
            ok = true;
        } else if is(b"solid") {
            let name = String::from_utf8_lossy(rest_of_line(text, &mut at)).into_owned();
            solids.push(Raw {
                name,
                ..Default::default()
            });
        } else if is(b"endsolid") {
            rest_of_line(text, &mut at);
        }
    }
    // The text stops inside a facet.
    if !corners.is_empty() {
        bad += 1;
    }
    Chunk { solids, bad }
}

fn token<'a>(text: &'a [u8], at: &mut usize) -> Option<&'a [u8]> {
    let start = *at + text[*at..].iter().position(|c| !c.is_ascii_whitespace())?;
    let len = text[start..]
        .iter()
        .position(|c| c.is_ascii_whitespace())
        .unwrap_or(text.len() - start);
    *at = start + len;
    Some(&text[start..*at])
}

fn rest_of_line<'a>(text: &'a [u8], at: &mut usize) -> &'a [u8] {
    let rest = &text[*at..];
    let end = memchr::memchr2(b'\n', b'\r', rest).unwrap_or(rest.len());
    *at += end;
    rest[..end].trim_ascii()
}

fn number(word: &[u8]) -> Option<f32> {
    std::str::from_utf8(word).ok()?.parse().ok()
}

// ---------------------------------------------------------------------------
// Meshes

/// The render mesh of a solid, and how many triangles were not finite.
fn build(raw: Raw) -> (Solid, usize) {
    let plain = pack_rgba(TessOptions::default().default_color);
    let finite = |t: &Tri| t.iter().flatten().all(|c| c.is_finite());
    let bad = raw.tris.par_iter().filter(|t| !finite(t)).count();
    // Triangles without an area have no normal, and nothing to show.
    let tris: Vec<(Tri, [f32; 3], u32)> = raw
        .tris
        .par_iter()
        .enumerate()
        .filter(|(_, t)| finite(t))
        .filter_map(|(i, t)| {
            Some((*t, normal(t)?, raw.colors.get(i).copied().unwrap_or(plain)))
        })
        .collect();
    let n = tris.len() * 3;
    let mut mesh = Mesh {
        positions: vec![[0.0; 3]; n],
        normals: vec![[0.0; 3]; n],
        colors: vec![0; n],
        indices: (0..n as u32).collect(),
        ..Default::default()
    };
    mesh.positions
        .par_chunks_exact_mut(3)
        .zip(mesh.normals.par_chunks_exact_mut(3))
        .zip(mesh.colors.par_chunks_exact_mut(3))
        .zip(&tris)
        .for_each(|(((p, m), c), (t, normal, color))| {
            p.copy_from_slice(t);
            m.fill(*normal);
            c.fill(*color);
        });
    let computed = vec![true; n];
    mesh.lines = feature_edges(
        &mesh.positions,
        &mesh.normals,
        &mesh.indices,
        &computed,
        CREASE,
        CREASE,
    );
    let solid = Solid {
        name: raw.name,
        mesh,
    };
    (solid, bad)
}

/// In f64, so that tiny and huge triangles keep a normal.
fn normal(t: &Tri) -> Option<[f32; 3]> {
    let [a, b, c] = t.map(|p| p.map(f64::from));
    let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    (l > 0.0).then(|| n.map(|x| (x / l) as f32))
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Tri = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    const B: Tri = [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]];

    fn facet(t: &Tri) -> String {
        let v: String = t
            .iter()
            .map(|p| format!("vertex {} {:e} {}\n", p[0], p[1], p[2]))
            .collect();
        format!("facet normal nan 0 0\n outer loop\n{v} endloop\n endfacet\n")
    }

    fn binary(header: &[u8], count: u32, tris: &[(Tri, u16)]) -> Vec<u8> {
        let mut b = header.to_vec();
        b.resize(HEADER, 0);
        b.extend(count.to_le_bytes());
        for (t, attr) in tris {
            b.extend([0; 12]);
            b.extend(t.iter().flatten().flat_map(|c| c.to_le_bytes()));
            b.extend(attr.to_le_bytes());
        }
        b
    }

    #[test]
    fn ascii_solids_in_any_case_and_line_ending() {
        let text = format!(
            "\u{feff}SOLID my part\n{}{}ENDSOLID my part\nsolid\n{}endsolid\n",
            facet(&A).to_uppercase(),
            facet(&B),
            facet(&A)
        );
        for text in [text.clone(), text.replace('\n', "\r\n"), text.replace('\n', "\r")] {
            assert!(is_stl(text.as_bytes()));
            let s = read(text.as_bytes()).unwrap();
            assert!(s.warnings.is_empty(), "{:?}", s.warnings);
            let got: Vec<_> = s
                .solids
                .iter()
                .map(|s| (s.name.as_str(), s.mesh.triangle_count()))
                .collect();
            assert_eq!(got, [("my part", 2), ("", 1)]);
            // Normals come from the vertices, not the file.
            assert_eq!(s.solids[0].mesh.normals, [[0.0, 0.0, 1.0]; 6]);
            // The shared diagonal is flat: only the square's border shows.
            assert_eq!(s.solids[0].mesh.lines.len() / 2, 4);
        }
    }

    #[test]
    fn ascii_chunks_join_up() {
        let mut text = String::from("solid one\n");
        for i in 0..50 {
            if i == 30 {
                text += "endsolid one\nsolid two\n";
            }
            text += &facet(&A.map(|p| [p[0] + i as f32, p[1], p[2]]));
        }
        let whole = parse_chunk(text.as_bytes());
        for size in [1, 100, 333, 1000] {
            let pieces = split(text.as_bytes(), size);
            assert!(pieces.len() > 3);
            assert_eq!(pieces.concat(), text.as_bytes());
            let mut at = 0;
            let tris: Vec<Tri> = whole.solids.iter().flat_map(|s| s.tris.clone()).collect();
            for c in pieces.into_iter().map(parse_chunk) {
                assert_eq!(c.bad, 0);
                for t in c.solids.iter().flat_map(|s| &s.tris) {
                    assert_eq!(*t, tris[at]);
                    at += 1;
                }
            }
            assert_eq!(at, 50);
        }
    }

    #[test]
    fn long_ascii_file_keeps_its_solids() {
        let n = 2 * CHUNK / facet(&A).len();
        let text = format!(
            "solid one\n{}endsolid one\nsolid two\n{}endsolid two\n",
            facet(&A).repeat(n),
            facet(&B).repeat(n + 7)
        );
        let raw = read_ascii(text.as_bytes(), &mut Vec::new());
        let got: Vec<_> = raw
            .iter()
            .filter(|r| !r.tris.is_empty())
            .map(|r| (r.name.as_str(), r.tris.len()))
            .collect();
        assert_eq!(got, [("one", n), ("two", n + 7)]);
    }

    #[test]
    fn damaged_ascii_facets_are_skipped_and_reported() {
        let cut = facet(&B);
        let text = format!(
            "solid x\n{}{}{}",
            facet(&A),
            facet(&A).replacen("vertex 1", "vertex oops", 1),
            &cut[..cut.find("endloop").unwrap()]
        );
        let s = read(text.as_bytes()).unwrap();
        assert_eq!(s.triangles, 1);
        assert_eq!(s.warnings, ["2 facet(s) could not be read and were skipped"]);
    }

    #[test]
    fn binary_that_opens_with_solid() {
        let b = binary(b"solid exported facet", 2, &[(A, 0), (B, 0)]);
        assert!(is_stl(&b));
        let s = read(&b).unwrap();
        assert!(s.warnings.is_empty());
        assert_eq!(s.solids[0].mesh.triangle_count(), 2);
        assert_eq!(s.solids[0].mesh.positions[..3], A);
    }

    #[test]
    fn binary_with_a_wrong_count() {
        for (count, tris) in [(0, 2), (9, 2), (u32::MAX, 2)] {
            let b = binary(b"", count, &[(A, 0), (B, 0)]);
            assert!(!is_stl(&b));
            let s = read(&b).unwrap();
            assert_eq!(s.triangles, tris);
            assert_eq!(s.warnings.len(), 1);
        }
    }

    #[test]
    fn colours_in_both_layouts() {
        let red = pack_rgba([1.0, 0.0, 0.0, 1.0]);
        let green = pack_rgba([0.0, 1.0, 0.0, 1.0]);
        let plain = pack_rgba(TessOptions::default().default_color);
        let colors = |b: &[u8]| {
            let m = &read(b).unwrap().solids[0].mesh;
            [m.colors[0], m.colors[3]]
        };
        // VisCAM: red is high, bit 15 marks a coloured facet.
        let b = binary(b"", 2, &[(A, 0x8000 | 31 << 10), (B, 31)]);
        assert_eq!(colors(&b), [red, plain]);
        // Magics: red is low, bit 15 marks the part's colour.
        let magics = b"COLOR=\x00\xff\x00\xff";
        let b = binary(magics, 2, &[(A, 31), (B, 0x8000)]);
        assert_eq!(colors(&b), [red, green]);
        let b = binary(magics, 2, &[(A, 0), (B, 0)]);
        assert_eq!(colors(&b), [green, green]);
        let b = binary(b"", 2, &[(A, 0), (B, 7)]);
        assert_eq!(colors(&b), [plain, plain]);
    }

    #[test]
    fn unusable_triangles() {
        let thin = [A[0], A[1], A[1]];
        let nan = [A[0], A[1], [f32::NAN, 0.0, 0.0]];
        let s = read(&binary(b"", 3, &[(A, 0), (thin, 0), (nan, 0)])).unwrap();
        assert_eq!(s.solids[0].mesh.triangle_count(), 1);
        assert_eq!(s.warnings.len(), 1);
        let tiny = A.map(|p| p.map(|c| c * 1e-20));
        assert!(read(&binary(b"", 1, &[(tiny, 0)])).is_ok());

        assert!(read(&binary(b"", 1, &[(thin, 0)])).is_err());
        assert!(read(b"solid empty\nendsolid empty\n").is_err());
        assert!(read(b"").is_err());
        assert!(!is_stl(b""));
        assert!(!is_stl(&binary(b"", 0, &[])));
        assert!(!is_stl(b"solid ground for an argument"));
    }
}
