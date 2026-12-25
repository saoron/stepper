//! Stepper's loaders for the browser. `scripts/web.sh` builds this as a WASI
//! module; the page's worker supplies the few system calls it makes (clock,
//! stderr). Calls: `alloc` a buffer and fill it with the file, `load` it,
//! then read `out_len` bytes at `out_ptr`.
//!
//! The output is a little-endian u32 with the length of a JSON header, the
//! header (padded to 4 bytes), then the buffers it describes, back to back.
//! A failed load leaves the message instead.

use std::cell::RefCell;
use std::fmt::Write;
use std::path::Path;
use stepper_loader::stepper_kernel::TessOptions;
use stepper_loader::{Scene, load_bytes};

thread_local! {
    static OUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// A buffer of `len` bytes for the caller to fill; `load` takes it back.
#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    Box::into_raw(vec![0u8; len].into_boxed_slice()) as *mut u8
}

/// Load the file at `buf`, called `name` (UTF-8). Both come from `alloc` and
/// are freed here. Returns 1 when the scene is ready, 0 for an error.
///
/// # Safety
/// The pointers must come from `alloc` with these lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn load(buf: *mut u8, len: usize, name: *mut u8, name_len: usize) -> u32 {
    let take = |p, n| unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, n)) };
    let (buf, name) = (take(buf, len), take(name, name_len));
    let name = String::from_utf8_lossy(&name).into_owned();
    let scene = load_bytes(&buf, Some(Path::new(&name)), &TessOptions::default());
    drop(buf);
    let (ok, bytes) = match scene {
        Ok(s) => (1, pack(s)),
        Err(e) => (0, e.into_bytes()),
    };
    OUT.with(|o| *o.borrow_mut() = bytes);
    ok
}

#[unsafe(no_mangle)]
pub extern "C" fn out_ptr() -> *const u8 {
    OUT.with(|o| o.borrow().as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn out_len() -> usize {
    OUT.with(|o| o.borrow().len())
}

fn quote(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn put_f32s(out: &mut Vec<u8>, v: &[[f32; 3]]) {
    out.extend(v.iter().flatten().flat_map(|f| f.to_le_bytes()));
}

fn put_u32s(out: &mut Vec<u8>, v: impl Iterator<Item = u32>) {
    out.extend(v.flat_map(|u| u.to_le_bytes()));
}

/// All meshes share one set of buffers. Instances are grouped by mesh, so each
/// mesh is one instanced draw; `order` maps the new places to the scene's ids.
fn pack(s: Scene) -> Vec<u8> {
    let mut order: Vec<u32> = (0..s.instances.len() as u32).collect();
    order.sort_by_key(|&i| s.instances[i as usize].mesh);
    let mut place = vec![0u32; order.len()];
    for (k, &i) in order.iter().enumerate() {
        place[i as usize] = k as u32;
    }

    let mut j = String::from("{");
    let st = &s.stats;
    let _ = write!(
        j,
        "\"format\":\"{}\",\"ms\":{:.1},",
        st.format,
        st.total.as_secs_f64() * 1e3
    );
    // The figures of the app's status bar, times in ms.
    let _ = write!(
        j,
        "\"parse\":{:.1},\"tessellate\":{:.1},\"parts\":{},\"faces\":{},",
        (st.parse + st.build).as_secs_f64() * 1e3,
        st.tessellate.as_secs_f64() * 1e3,
        st.parts,
        st.tess.faces
    );
    for (name, list) in [
        ("warnings", &st.warnings),
        ("errors", &st.tess.first_errors),
    ] {
        let _ = write!(j, "\"{name}\":[");
        for (k, text) in list.iter().enumerate() {
            if k > 0 {
                j.push(',');
            }
            quote(&mut j, text);
        }
        j.push_str("],");
    }
    let _ = write!(
        j,
        "\"skipped\":{},\"plan\":{},\"bounds\":",
        st.tess.failed_faces, s.plan
    );
    match s.bounds {
        Some((a, b)) => {
            let _ = write!(j, "[{},{},{},{},{},{}]", a[0], a[1], a[2], b[0], b[1], b[2]);
        }
        None => j.push_str("null"),
    }
    let _ = write!(j, ",\"roots\":{:?},\"nodes\":[", s.roots);
    for (k, n) in s.nodes.iter().enumerate() {
        j.push_str(if k > 0 { ",[" } else { "[" });
        quote(&mut j, &n.name);
        let own: Vec<u32> = n.instances.iter().map(|&i| place[i as usize]).collect();
        let _ = write!(j, ",{:?},{:?},{}]", n.children, own, n.hidden as u8);
    }
    // Per mesh: first index, indices, first line vertex, line vertices, first
    // instance, instances.
    j.push_str("],\"meshes\":[");
    let (mut fi, mut fl, mut fk) = (0usize, 0usize, 0usize);
    for (m, mesh) in s.meshes.iter().enumerate() {
        let n = order[fk..]
            .iter()
            .take_while(|&&i| s.instances[i as usize].mesh == m as u32)
            .count();
        let lines = mesh.lines.len() + mesh.wires.len();
        let sep = if m > 0 { "," } else { "" };
        let _ = write!(
            j,
            "{sep}[{fi},{},{fl},{lines},{fk},{n}]",
            mesh.indices.len()
        );
        fi += mesh.indices.len();
        fl += lines;
        fk += n;
    }
    let verts: usize = s.meshes.iter().map(|m| m.positions.len()).sum();
    let see_through = s
        .meshes
        .iter()
        .any(|m| m.colors.iter().any(|c| c >> 24 < 250));
    let _ = write!(
        j,
        "],\"vertices\":{verts},\"indices\":{fi},\"lines\":{fl},\"instances\":{},\"clear\":{see_through}}}",
        order.len()
    );
    while j.len() % 4 != 0 {
        j.push(' ');
    }

    let mut out =
        Vec::with_capacity(8 + j.len() + verts * 24 + fi * 4 + fl * 16 + order.len() * 72);
    out.extend((j.len() as u32).to_le_bytes());
    out.extend(j.as_bytes());
    for m in &s.meshes {
        put_f32s(&mut out, &m.positions);
    }
    // Normals as signed 16-bit; a flat fill has none, and its draw order in w.
    for m in &s.meshes {
        for (k, n) in m.normals.iter().enumerate() {
            let flat = m.flat_order.get(k).copied().filter(|f| *f >= 0.0);
            let q = match flat {
                Some(f) => [0.0, 0.0, 0.0, f],
                None => [n[0], n[1], n[2], 0.0],
            };
            out.extend(
                q.iter()
                    .flat_map(|c| ((c.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()),
            );
        }
    }
    for m in &s.meshes {
        put_u32s(&mut out, m.colors.iter().copied());
    }
    let mut base = 0;
    for m in &s.meshes {
        put_u32s(&mut out, m.indices.iter().map(|i| i + base));
        base += m.positions.len() as u32;
    }
    for m in &s.meshes {
        put_f32s(&mut out, &m.lines);
        put_f32s(&mut out, &m.wires);
    }
    // Line colours: alpha 0 marks a B-rep edge.
    for m in &s.meshes {
        put_u32s(&mut out, m.lines.iter().map(|_| 0));
        put_u32s(&mut out, m.wire_colors.iter().map(|c| c | 0xff00_0000));
    }
    // Per instance: the three rows of its transform, then its bounds.
    for &i in &order {
        let t = s.instances[i as usize].transform.to_cols_array_2d();
        let rows = (0..3).flat_map(|r| [t[0][r], t[1][r], t[2][r], t[3][r]]);
        out.extend(rows.flat_map(|f| f.to_le_bytes()));
        let (a, b) = s.instance_bounds[i as usize];
        out.extend(a.iter().chain(&b).flat_map(|f| f.to_le_bytes()));
    }
    out
}
