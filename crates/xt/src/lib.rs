//! Parasolid XT reader (work in progress).
use stepper_kernel::Model;

pub fn is_xt(buf: &[u8]) -> bool {
    buf.starts_with(b"**ABCDEFGHIJKLMNOPQRSTUVWXYZ")
        || buf
            .windows(9)
            .take(4096)
            .any(|w| w == b"**PART1;\n" || w == b"**PART1;\r")
}

pub fn read(_buf: &[u8]) -> Result<Model, String> {
    Err("Parasolid support is not implemented yet".into())
}
