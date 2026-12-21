//! Parasolid XT reader (text transmit files: `.x_t`, `.xmt_txt`).
//!
//! Pipeline: join the 80-column records (parallel), decode the node stream
//! with a schema-driven lexer (bundled 13006 base layouts plus the file's
//! embedded schema edits), then convert bodies to the kernel B-rep in
//! parallel. Coordinates stay in metres; `Model::unit_to_mm` is 1000.

mod build;
mod parse;
mod schema;

use stepper_kernel::Model;

pub fn is_xt(buf: &[u8]) -> bool {
    let head = &buf[..buf.len().min(4096)];
    head.starts_with(b"**ABCDEFGHIJKLMNOPQRSTUVWXYZ")
        || head
            .windows(9)
            .any(|w| w == b"**PART1;\n" || w == b"**PART1;\r")
        || head.windows(8).any(|w| w == b"**PART1;")
        || (head.starts_with(b"T") && head.windows(16).take(8).any(|w| w == b" : TRANSMIT FILE"))
}

/// Bytes after the `**END_OF_HEADER` line (or the whole buffer if headerless).
fn part_data(buf: &[u8]) -> &[u8] {
    const KEY: &[u8] = b"**END_OF_HEADER";
    let lim = buf.len().min(1 << 20);
    match buf[..lim].windows(KEY.len()).position(|w| w == KEY) {
        Some(p) => {
            let rest = &buf[p..];
            match rest.iter().position(|&b| b == b'\n') {
                Some(nl) => &rest[nl + 1..],
                None => &[],
            }
        }
        None => buf,
    }
}

pub fn read(buf: &[u8]) -> Result<Model, String> {
    let data = part_data(buf);
    let lead = data
        .iter()
        .position(|&b| !matches!(b, b' ' | b'\r' | b'\n'))
        .unwrap_or(data.len());
    let d = &data[lead..];
    if d.starts_with(b"PS\0") || d.starts_with(b"PS") && d.get(2).is_some_and(|b| *b < 32) {
        return Err("binary Parasolid (.x_b) files are not supported; export as text .x_t".into());
    }
    if d.first().is_some_and(|&b| b == b'B')
        || buf[..buf.len().min(4096)]
            .windows(13)
            .any(|w| w == b"FORMAT=binary")
    {
        return Err("binary Parasolid (.x_b) files are not supported; export as text .x_t".into());
    }
    let joined = parse::join(d);
    let doc = parse::parse_doc(&joined).map_err(|e| format!("Parasolid: {e}"))?;
    build::convert(&doc).map_err(|e| format!("Parasolid: {e}"))
}
