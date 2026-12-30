//! The container: decompression, file blocks, and the "DNA", the file's own
//! description of every struct in it. Fields are looked up by name, so one
//! reader covers the layouts of all Blender versions.

use flate2::read::MultiGzDecoder;
use rayon::prelude::*;
use ruzstd::decoding::StreamingDecoder;
use rustc_hash::FxHashMap;
use std::borrow::Cow;
use std::io::Read;

const MAGIC: &[u8] = b"BLENDER";
const GZIP: &[u8] = &[0x1f, 0x8b];
const ZSTD: &[u8] = &[0x28, 0xb5, 0x2f, 0xfd];

/// Told by its content; a compressed file by the start of what it holds.
pub fn is_blend(buf: &[u8]) -> bool {
    let mut head = [0u8; 7];
    let packed = if buf.starts_with(ZSTD) {
        StreamingDecoder::new(buf).is_ok_and(|mut d| d.read_exact(&mut head).is_ok())
    } else if buf.starts_with(GZIP) {
        MultiGzDecoder::new(buf).read_exact(&mut head).is_ok()
    } else {
        return buf.starts_with(MAGIC);
    };
    packed && head == MAGIC
}

pub fn unpack(buf: &[u8]) -> Result<Cow<'_, [u8]>, String> {
    let bad = |e: String| format!("the compressed Blender file is damaged ({e})");
    if buf.starts_with(GZIP) {
        let mut out = Vec::new();
        MultiGzDecoder::new(buf)
            .read_to_end(&mut out)
            .map_err(|e| bad(e.to_string()))?;
        return Ok(out.into());
    }
    if !buf.starts_with(ZSTD) {
        return Ok(buf.into());
    }
    let frame = |f: &[u8]| -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        StreamingDecoder::new(f)
            .map_err(|e| bad(e.to_string()))?
            .read_to_end(&mut out)
            .map_err(|e| bad(e.to_string()))?;
        Ok(out)
    };
    // Blender writes independent frames of up to 1 MB and a table of them.
    if let Some(frames) = seek_table(buf) {
        let parts = frames
            .into_par_iter()
            .map(frame)
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(parts.concat().into());
    }
    let mut out = Vec::new();
    let mut rest = buf;
    while rest.starts_with(ZSTD) {
        StreamingDecoder::new(&mut rest)
            .map_err(|e| bad(e.to_string()))?
            .read_to_end(&mut out)
            .map_err(|e| bad(e.to_string()))?;
    }
    Ok(out.into())
}

/// The frames listed by a zstd seek table, if the file ends in a sound one.
fn seek_table(buf: &[u8]) -> Option<Vec<&[u8]>> {
    let u32_at = |i: usize| Some(u32::from_le_bytes(buf.get(i..i + 4)?.try_into().ok()?));
    let foot = buf.len().checked_sub(9)?;
    if u32_at(foot + 5)? != 0x8F92_EAB1 {
        return None;
    }
    let count = u32_at(foot)? as usize;
    let entry = if buf[foot + 4] & 0x80 != 0 { 12 } else { 8 };
    let table = foot.checked_sub(count.checked_mul(entry)?)?;
    let end = table.checked_sub(8)?;
    let mut at = 0usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let next = at + u32_at(table + i * entry)? as usize;
        out.push(buf.get(at..next).filter(|f| f.starts_with(ZSTD))?);
        at = next;
    }
    (at == end).then_some(out)
}

struct Block {
    /// Struct index in the DNA.
    st: u32,
    at: usize,
    len: usize,
}

struct Field {
    off: usize,
    ty: u32,
    ptr: bool,
    size: usize,
}

struct Struct {
    size: usize,
    fields: FxHashMap<String, Field>,
}

#[derive(Default)]
struct Dna {
    types: Vec<String>,
    structs: Vec<Struct>,
    by_name: FxHashMap<String, u32>,
}

pub struct File<'b> {
    buf: Cow<'b, [u8]>,
    /// Blender's version, such as 403.
    pub version: u32,
    ptr_size: usize,
    blocks: Vec<Block>,
    dna: Dna,
    /// Datablocks (objects, meshes, ...) by the address they had in memory.
    ids: FxHashMap<u64, u32>,
    /// Their data, by (datablock, address): addresses are only unique within
    /// one datablock.
    data: FxHashMap<(u32, u64), u32>,
    /// Datablocks of other files, stored as their `ID` alone.
    links: Vec<u32>,
    global: Option<u32>,
    first_scene: Option<(u32, u64)>,
    pub scenes: Vec<u64>,
}

impl<'b> File<'b> {
    pub fn open(packed: &'b [u8]) -> Result<File<'b>, String> {
        let buf = unpack(packed)?;
        if !buf.starts_with(MAGIC) {
            return Err("not a Blender file".into());
        }
        const SHORT: &str = "the Blender file is cut short";
        let digits = |r: std::ops::Range<usize>| -> Option<u32> {
            std::str::from_utf8(buf.get(r)?).ok()?.parse().ok()
        };
        // "BLENDER-v403", or since 5.0 "BLENDER17-01v0500".
        let large = buf.get(7).ok_or(SHORT)?.is_ascii_digit();
        let (head, ptr_size, endian, version) = if large {
            let format = digits(10..12);
            if format != Some(1) {
                return Err("this Blender file is in a newer format than Stepper knows".into());
            }
            (digits(7..9).ok_or(SHORT)? as usize, 8, buf.get(12), digits(13..17))
        } else {
            (12, if buf[7] == b'_' { 4 } else { 8 }, buf.get(8), digits(9..12))
        };
        if endian != Some(&b'v') {
            return Err("big-endian Blender files are not supported".into());
        }
        let version = version.ok_or("the Blender file's header is damaged")?;

        let mut f = File {
            version,
            ptr_size,
            blocks: Vec::new(),
            dna: Dna::default(),
            ids: FxHashMap::default(),
            data: FxHashMap::default(),
            links: Vec::new(),
            global: None,
            first_scene: None,
            scenes: Vec::new(),
            buf,
        };
        let b = &f.buf[..];
        let int = |i: usize| i32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        let long = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        let head_len = if large { 32 } else { 16 + ptr_size };
        let mut at = head;
        let mut owner = 0u32;
        let mut dna = None;
        loop {
            if at + head_len > b.len() {
                return Err(SHORT.into());
            }
            let code = &b[at..at + 4];
            if code == b"ENDB" {
                break;
            }
            let (st, addr, len) = if large {
                (int(at + 4), long(at + 8), long(at + 16) as usize)
            } else if ptr_size == 8 {
                (int(at + 16), long(at + 8), int(at + 4) as u32 as usize)
            } else {
                (int(at + 12), int(at + 8) as u32 as u64, int(at + 4) as u32 as usize)
            };
            let start = at + head_len;
            let end = start.checked_add(len).filter(|&e| e <= b.len()).ok_or(SHORT)?;
            let i = f.blocks.len() as u32;
            f.blocks.push(Block { st: st.max(0) as u32, at: start, len });
            match code {
                b"DATA" => {
                    f.data.insert((owner, addr), i);
                }
                b"DNA1" => dna = Some(start..end),
                _ => {
                    owner = i;
                    f.ids.insert(addr, i);
                    if code == b"ID\0\0" {
                        f.links.push(i);
                    } else if code == b"GLOB" {
                        f.global = Some(i);
                    } else if code == b"SC\0\0" {
                        f.first_scene.get_or_insert((i, addr));
                        f.scenes.push(addr);
                    }
                }
            }
            at = end;
        }
        let dna = &b[dna.ok_or("the Blender file does not describe its data (no DNA)")?];
        f.dna = Dna::read(dna, ptr_size).ok_or("the Blender file's DNA is damaged")?;
        Ok(f)
    }

    pub fn global(&self) -> Option<Rec<'_>> {
        self.rec(self.global?, self.global?, "FileGlobal", 0)
    }

    pub fn first_scene(&self) -> Option<Rec<'_>> {
        let (i, addr) = self.first_scene?;
        self.rec(i, i, "Scene", addr)
    }

    /// The datablock at `addr`.
    pub fn id(&self, addr: u64, st: &str) -> Option<Rec<'_>> {
        let &i = self.ids.get(&addr)?;
        self.rec(i, i, st, addr)
    }

    /// Names of the objects, meshes and collections that are only named
    /// here: another file holds them.
    pub fn linked(&self) -> Vec<String> {
        let names = self.links.iter().filter_map(|&i| Some(self.rec(i, i, "ID", 0)?.text("name")));
        names
            .filter(|n| ["OB", "ME", "GR"].iter().any(|c| n.starts_with(c)))
            .map(|n| n[2..].to_string())
            .collect()
    }

    fn rec(&self, block: u32, owner: u32, st: &str, addr: u64) -> Option<Rec<'_>> {
        let &st = self.dna.by_name.get(st)?;
        let at = self.blocks[block as usize].at;
        Some(Rec { file: self, owner, at, st, addr })
    }

    /// The block `addr` points to, seen from datablock `owner`; and the
    /// datablock that block belongs to.
    fn find(&self, owner: u32, addr: u64) -> Option<(u32, u32)> {
        if addr == 0 {
            return None;
        }
        match self.data.get(&(owner, addr)) {
            Some(&i) => Some((i, owner)),
            None => self.ids.get(&addr).map(|&i| (i, i)),
        }
    }
}

impl Dna {
    fn read(b: &[u8], ptr_size: usize) -> Option<Dna> {
        struct Cur<'a>(&'a [u8], usize);
        impl<'a> Cur<'a> {
            fn tag(&mut self, t: &[u8]) -> Option<()> {
                // Sections start on 4 bytes, counted from the block's start.
                self.1 = (self.1 + 3) & !3;
                let ok = self.0.get(self.1..self.1 + 4)? == t;
                self.1 += 4;
                ok.then_some(())
            }
            fn int(&mut self) -> Option<usize> {
                let v = self.0.get(self.1..self.1 + 4)?;
                self.1 += 4;
                Some(u32::from_le_bytes(v.try_into().ok()?) as usize)
            }
            fn short(&mut self) -> Option<usize> {
                let v = self.0.get(self.1..self.1 + 2)?;
                self.1 += 2;
                Some(u16::from_le_bytes([v[0], v[1]]) as usize)
            }
            fn strings(&mut self) -> Option<Vec<&'a str>> {
                let n = self.int()?;
                let mut out = Vec::new();
                for _ in 0..n {
                    let rest = self.0.get(self.1..)?;
                    let len = rest.iter().position(|&c| c == 0)?;
                    out.push(std::str::from_utf8(&rest[..len]).ok()?);
                    self.1 += len + 1;
                }
                Some(out)
            }
        }
        let mut c = Cur(b, 0);
        c.tag(b"SDNA")?;
        c.tag(b"NAME")?;
        let names = c.strings()?;
        c.tag(b"TYPE")?;
        let types = c.strings()?;
        c.tag(b"TLEN")?;
        let sizes = types.iter().map(|_| c.short()).collect::<Option<Vec<_>>>()?;
        c.tag(b"STRC")?;
        let mut dna = Dna::default();
        for i in 0..c.int()? {
            let ty = c.short()?;
            let mut off = 0;
            let mut fields = FxHashMap::default();
            for _ in 0..c.short()? {
                let (t, n) = (c.short()?, *names.get(c.short()?)?);
                let ptr = n.starts_with(['*', '(']);
                let mut parts = n.trim_start_matches(['*', '(']).split(['[', ')']);
                let name = parts.next()?;
                let count: usize = parts
                    .filter_map(|p| p.strip_suffix(']')?.parse::<usize>().ok())
                    .product();
                let size = if ptr { ptr_size } else { *sizes.get(t)? } * count;
                fields.insert(name.to_string(), Field { off, ty: t as u32, ptr, size });
                off += size;
            }
            dna.by_name.insert(types.get(ty)?.to_string(), i as u32);
            dna.structs.push(Struct { size: sizes[ty], fields });
        }
        dna.types = types.iter().map(|t| t.to_string()).collect();
        Some(dna)
    }
}

/// One struct in the file. Reading a field it does not have gives `None`.
#[derive(Clone, Copy)]
pub struct Rec<'a> {
    file: &'a File<'a>,
    owner: u32,
    at: usize,
    st: u32,
    /// Where it was in memory: its identity. 0 for a nested struct.
    pub addr: u64,
}

impl<'a> Rec<'a> {
    fn field(&self, name: &str) -> Option<(&'a Field, &'a [u8])> {
        let f = self.file.dna.structs[self.st as usize].fields.get(name)?;
        let at = self.at + f.off;
        Some((f, self.file.buf.get(at..at + f.size)?))
    }

    /// The numbers of a field, whatever their type.
    fn numbers(&self, name: &str) -> Option<impl Iterator<Item = f64> + 'a> {
        let (f, b) = self.field(name)?;
        let (width, read): (usize, fn(&[u8]) -> f64) = match self.file.dna.types[f.ty as usize].as_str() {
            _ if f.ptr => return None,
            "float" => (4, |b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64),
            "int" => (4, |b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64),
            "short" => (2, |b| i16::from_le_bytes([b[0], b[1]]) as f64),
            "ushort" => (2, |b| u16::from_le_bytes([b[0], b[1]]) as f64),
            "char" | "uchar" => (1, |b| b[0] as f64),
            "int8_t" => (1, |b| b[0] as i8 as f64),
            _ => return None,
        };
        Some(b.chunks_exact(width).map(read))
    }

    pub fn int(&self, name: &str) -> Option<i32> {
        Some(self.numbers(name)?.next()? as i32)
    }

    pub fn flags(&self, name: &str) -> i32 {
        self.int(name).unwrap_or(0)
    }

    pub fn count(&self, name: &str) -> usize {
        self.int(name).unwrap_or(0).max(0) as usize
    }

    pub fn float(&self, name: &str) -> Option<f64> {
        self.numbers(name)?.next()
    }

    pub fn floats<const N: usize>(&self, name: &str) -> Option<[f64; N]> {
        let mut out = [0.0; N];
        let mut it = self.numbers(name)?;
        for o in &mut out {
            *o = it.next().filter(|v| v.is_finite())?;
        }
        Some(out)
    }

    pub fn text(&self, name: &str) -> String {
        let b = self.field(name).filter(|(f, _)| !f.ptr).map_or(&[][..], |(_, b)| b);
        text(b)
    }

    /// A datablock's name, without its two-letter type code.
    pub fn id_name(&self) -> String {
        let name = self.sub("id").unwrap_or(*self).text("name");
        name.get(2..).unwrap_or_default().to_string()
    }

    /// A nested struct.
    pub fn sub(&self, name: &str) -> Option<Rec<'a>> {
        let (f, _) = self.field(name)?;
        let &st = self.file.dna.by_name.get(&self.file.dna.types[f.ty as usize])?;
        (!f.ptr).then_some(Rec { at: self.at + f.off, st, addr: 0, ..*self })
    }

    pub fn ptr(&self, name: &str) -> Option<u64> {
        let (f, b) = self.field(name)?;
        if f.ptr { address(b) } else { None }
    }

    /// What a pointer points to, read as a struct of type `st`.
    pub fn follow(&self, name: &str, st: &str) -> Option<Rec<'a>> {
        self.at_addr(self.ptr(name)?, st)
    }

    pub fn at_addr(&self, addr: u64, st: &str) -> Option<Rec<'a>> {
        let (i, owner) = self.file.find(self.owner, addr)?;
        if st != "ID" && self.file.links.binary_search(&i).is_ok() {
            return None;
        }
        self.file.rec(i, owner, st, addr)
    }

    /// The same data as the struct its block says it is: a list of modifiers
    /// is walked by their common head.
    pub fn actual(&self) -> Rec<'a> {
        let st = self.file.find(self.owner, self.addr).map(|(i, _)| self.file.blocks[i as usize].st);
        let known = |s: &u32| (*s as usize) < self.file.dna.structs.len();
        Rec { st: st.filter(known).unwrap_or(self.st), ..*self }
    }

    /// The elements of a linked list.
    pub fn list(&self, name: &str, st: &str) -> Vec<Rec<'a>> {
        let mut out = Vec::new();
        let mut next = self.sub(name).and_then(|l| l.follow("first", st));
        while let Some(r) = next {
            out.push(r);
            if out.len() > self.file.blocks.len() {
                break; // a loop
            }
            next = r.follow("next", st);
        }
        out
    }

    /// The bytes a pointer points to.
    pub fn bytes(&self, name: &str) -> Option<&'a [u8]> {
        let (i, _) = self.file.find(self.owner, self.ptr(name)?)?;
        let b = &self.file.blocks[i as usize];
        Some(&self.file.buf[b.at..b.at + b.len])
    }

    /// The structs of an array that is part of this one.
    pub fn items(&self, name: &str, st: &str) -> Vec<Rec<'a>> {
        let (Some((_, b)), Some(first)) = (self.field(name), self.sub(name)) else {
            return Vec::new();
        };
        let size = self.struct_size(st).unwrap_or(0).max(1);
        (0..b.len() / size).map(|i| Rec { at: first.at + i * size, ..first }).collect()
    }

    /// The structs of an array a pointer points to.
    pub fn array(&self, name: &str, st: &str, count: usize) -> Vec<Rec<'a>> {
        let (Some(first), Some(b)) = (self.follow(name, st), self.bytes(name)) else {
            return Vec::new();
        };
        let size = self.file.dna.structs[first.st as usize].size.max(1);
        (0..count.min(b.len() / size))
            .map(|i| Rec { at: first.at + i * size, addr: 0, ..first })
            .collect()
    }

    /// Unpacked, in bytes.
    pub fn file_size(&self) -> usize {
        self.file.buf.len()
    }

    pub fn struct_size(&self, st: &str) -> Option<usize> {
        let &i = self.file.dna.by_name.get(st)?;
        Some(self.file.dna.structs[i as usize].size)
    }

    /// The addresses in an array of pointers.
    pub fn pointers(&self, name: &str) -> Vec<u64> {
        let b = self.bytes(name).unwrap_or_default();
        b.chunks_exact(self.file.ptr_size).filter_map(address).collect()
    }
}

fn address(b: &[u8]) -> Option<u64> {
    match b.len() {
        8 => Some(u64::from_le_bytes(b.try_into().ok()?)),
        4 => Some(u32::from_le_bytes(b.try_into().ok()?) as u64),
        _ => None,
    }
}

pub fn text(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}
