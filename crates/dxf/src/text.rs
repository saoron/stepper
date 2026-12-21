//! Text as filled glyph outlines: TEXT / ATTRIB / MTEXT layout and the
//! DXF control codes. One bundled TrueType font stands in for SHX and
//! TrueType styles alike.

use crate::draw::Painter;
use crate::tri;
use glam::{DMat4, DVec2, DVec3};
use rustc_hash::FxHashMap;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, MetadataProvider};

pub struct Glyph {
    /// Outline triangulation in cap-height units (cap height = 1).
    pub pts: Vec<DVec2>,
    pub tris: Vec<[u32; 3]>,
    pub advance: f64,
}

pub struct Font {
    font: FontRef<'static>,
    /// Font units per cap height.
    cap: f64,
    /// Descender depth in cap heights (positive).
    pub descent: f64,
    cache: FxHashMap<char, Option<Glyph>>,
}

impl Font {
    pub fn new() -> Font {
        let font = FontRef::new(epaint_default_fonts::UBUNTU_LIGHT).expect("bundled font");
        let m = font.metrics(Size::unscaled(), LocationRef::default());
        let upem = m.units_per_em as f64;
        let cap = m.cap_height.map(|c| c as f64).unwrap_or(0.7 * upem).max(1.0);
        Font {
            font,
            cap,
            descent: (-m.descent as f64 / cap).max(0.0),
            cache: FxHashMap::default(),
        }
    }

    pub fn glyph(&mut self, ch: char) -> Option<&Glyph> {
        if !self.cache.contains_key(&ch) {
            let g = self.build(ch).or_else(|| {
                // Unknown characters show as '?', like CAD viewers do.
                if ch.is_whitespace() || ch == '?' {
                    None
                } else {
                    self.build('?')
                }
            });
            self.cache.insert(ch, g);
        }
        self.cache.get(&ch).and_then(|g| g.as_ref())
    }

    fn build(&self, ch: char) -> Option<Glyph> {
        let gid = self.font.charmap().map(ch)?;
        let advance = self
            .font
            .glyph_metrics(Size::unscaled(), LocationRef::default())
            .advance_width(gid)
            .unwrap_or(0.0) as f64
            / self.cap;
        let mut pen = Pen {
            s: 1.0 / self.cap,
            loops: Vec::new(),
            cur: Vec::new(),
            last: DVec2::ZERO,
        };
        if let Some(g) = self.font.outline_glyphs().get(gid) {
            let _ = g.draw(
                DrawSettings::unhinted(Size::unscaled(), LocationRef::default()),
                &mut pen,
            );
        }
        pen.flush();
        let (pts, tris) = tri::fill(&pen.loops);
        Some(Glyph {
            pts,
            tris,
            advance,
        })
    }

    /// Width of a line in cap heights.
    pub fn measure(&mut self, s: &str) -> f64 {
        s.chars()
            .map(|c| self.glyph(c).map_or(0.3, |g| g.advance))
            .sum()
    }
}

impl Default for Font {
    fn default() -> Self {
        Font::new()
    }
}

struct Pen {
    s: f64,
    loops: Vec<Vec<DVec2>>,
    cur: Vec<DVec2>,
    last: DVec2,
}

impl Pen {
    fn flush(&mut self) {
        if self.cur.len() >= 3 {
            self.loops.push(std::mem::take(&mut self.cur));
        }
        self.cur.clear();
    }
    fn pt(&self, x: f32, y: f32) -> DVec2 {
        DVec2::new(x as f64, y as f64) * self.s
    }
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.flush();
        self.last = self.pt(x, y);
        self.cur.push(self.last);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.last = self.pt(x, y);
        self.cur.push(self.last);
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let (p0, c, p1) = (self.last, self.pt(cx, cy), self.pt(x, y));
        const N: usize = 4;
        for i in 1..=N {
            let t = i as f64 / N as f64;
            let u = 1.0 - t;
            self.cur.push(p0 * u * u + c * 2.0 * u * t + p1 * t * t);
        }
        self.last = p1;
    }
    fn curve_to(&mut self, c0x: f32, c0y: f32, c1x: f32, c1y: f32, x: f32, y: f32) {
        let (p0, c0, c1, p1) = (
            self.last,
            self.pt(c0x, c0y),
            self.pt(c1x, c1y),
            self.pt(x, y),
        );
        const N: usize = 6;
        for i in 1..=N {
            let t = i as f64 / N as f64;
            let u = 1.0 - t;
            self.cur
                .push(p0 * u * u * u + c0 * 3.0 * u * u * t + c1 * 3.0 * u * t * t + p1 * t * t * t);
        }
        self.last = p1;
    }
    fn close(&mut self) {
        self.flush();
    }
}

/// `%%d`, `%%p`, `%%c`, `%%nnn`, `\U+XXXX`; underline / overline toggles dropped.
pub fn decode_specials(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < b.len() {
        if b[i] == '%' && b.get(i + 1) == Some(&'%') && i + 2 < b.len() {
            let c = b[i + 2];
            i += 3;
            match c.to_ascii_lowercase() {
                'd' => out.push('°'),
                'p' => out.push('±'),
                'c' => out.push('Ø'),
                '%' => out.push('%'),
                'u' | 'o' | 'k' => {}
                d if d.is_ascii_digit() => {
                    let mut n = d.to_digit(10).unwrap();
                    for _ in 0..2 {
                        if let Some(x) = b.get(i).and_then(|c| c.to_digit(10)) {
                            n = n * 10 + x;
                            i += 1;
                        }
                    }
                    out.extend(char::from_u32(n));
                }
                _ => {
                    out.push('%');
                    out.push('%');
                    out.push(c);
                }
            }
            continue;
        }
        if b[i] == '\\' && matches!(b.get(i + 1), Some('U') | Some('u')) && b.get(i + 2) == Some(&'+')
        {
            let hex: String = b[i + 3..].iter().take(4).collect();
            if hex.len() == 4
                && let Some(c) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
            {
                out.push(c);
                i += 7;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// MTEXT content as plain paragraphs: formatting codes removed, stacked
/// fractions written as `a/b`.
pub fn mtext_paragraphs(s: &str) -> Vec<String> {
    let mut paras = vec![String::new()];
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    let skip_to_semicolon = |i: &mut usize| {
        while *i < b.len() && b[*i] != ';' {
            *i += 1;
        }
        *i += 1;
    };
    while i < b.len() {
        let c = b[i];
        match c {
            '\\' if i + 1 < b.len() => {
                let k = b[i + 1];
                i += 2;
                match k {
                    'P' => paras.push(String::new()),
                    '~' => paras.last_mut().unwrap().push(' '),
                    '\\' | '{' | '}' => paras.last_mut().unwrap().push(k),
                    'U' | 'u' if b.get(i) == Some(&'+') => {
                        let hex: String = b[i + 1..].iter().take(4).collect();
                        if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
                        {
                            paras.last_mut().unwrap().push(ch);
                        }
                        i += 5;
                    }
                    'S' => {
                        let start = i;
                        while i < b.len() && b[i] != ';' {
                            i += 1;
                        }
                        let stack: String = b[start..i.min(b.len())]
                            .iter()
                            .map(|&c| if c == '^' || c == '#' { '/' } else { c })
                            .collect();
                        paras.last_mut().unwrap().push_str(stack.trim());
                        i += 1;
                    }
                    'A' | 'C' | 'c' | 'F' | 'f' | 'H' | 'h' | 'Q' | 'q' | 'T' | 't' | 'W' | 'w'
                    | 'p' => skip_to_semicolon(&mut i),
                    _ => {}
                }
            }
            '{' | '}' => i += 1,
            '^' if i + 1 < b.len() => {
                match b[i + 1] {
                    'J' | 'M' => paras.push(String::new()),
                    'I' => paras.last_mut().unwrap().push_str("    "),
                    ' ' => paras.last_mut().unwrap().push('^'),
                    _ => {}
                }
                i += 2;
            }
            _ => {
                paras.last_mut().unwrap().push(c);
                i += 1;
            }
        }
    }
    paras.into_iter().map(|p| decode_specials(&p)).collect()
}

/// Greedy word wrap to `width` (cap heights); `width <= 0` keeps lines whole.
pub fn wrap(font: &mut Font, para: &str, width: f64) -> Vec<String> {
    if width <= 0.0 || font.measure(para) <= width {
        return vec![para.to_string()];
    }
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in para.split(' ') {
        let candidate = if line.is_empty() {
            word.to_string()
        } else {
            format!("{line} {word}")
        };
        if !line.is_empty() && font.measure(&candidate) > width {
            lines.push(std::mem::take(&mut line));
            line = word.to_string();
        } else {
            line = candidate;
        }
    }
    lines.push(line);
    lines
}

/// Draw one line of text. `frame` maps text space (x along the baseline,
/// y up, in cap heights scaled by `sx`, `sy`) into entity space.
pub fn draw_line(
    font: &mut Font,
    pt: &mut Painter,
    s: &str,
    frame: &DMat4,
    origin: DVec2,
    oblique: f64,
) {
    let shear = oblique.tan();
    let mut x = origin.x;
    let mut pts: Vec<DVec2> = Vec::new();
    for ch in s.chars() {
        let Some(g) = font.glyph(ch) else {
            x += 0.3;
            continue;
        };
        if !g.tris.is_empty() {
            pts.clear();
            pts.extend(
                g.pts
                    .iter()
                    .map(|p| DVec2::new(x + p.x + p.y * shear, origin.y + p.y)),
            );
            pt.fill2d(&pts, &g.tris, frame);
        }
        x += g.advance;
    }
}

/// Origin of a text line in text space for a horizontal and vertical
/// alignment, given its width (all in cap heights).
pub fn align(width: f64, h: i64, v: i64, descent: f64) -> DVec2 {
    let x = match h {
        1 | 4 => -width / 2.0,
        2 => -width,
        _ => 0.0,
    };
    let y = match (h, v) {
        (4, _) => -0.5,
        (_, 1) => descent,
        (_, 2) => -0.5,
        (_, 3) => -1.0,
        _ => 0.0,
    };
    DVec2::new(x, y)
}

/// Text frame: rotate in the plane, scale, and place at `p`.
pub fn frame(p: DVec3, x_dir: DVec2, sx: f64, sy: f64) -> DMat4 {
    let a = x_dir.y.atan2(x_dir.x);
    DMat4::from_translation(p)
        * DMat4::from_rotation_z(a)
        * DMat4::from_scale(DVec3::new(sx, sy, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specials() {
        assert_eq!(decode_specials("%%c5 %%p0.1 90%%d %%%"), "Ø5 ±0.1 90° %");
        assert_eq!(decode_specials("\\U+00B1x"), "±x");
        assert_eq!(decode_specials("%%uUnder%%u"), "Under");
    }

    #[test]
    fn mtext_codes() {
        let p = mtext_paragraphs("{\\fArial|b1;Title}\\PLine \\H2.5x;two\\~end \\S1^2;");
        assert_eq!(p, vec!["Title", "Line two end 1/2"]);
    }

    #[test]
    fn glyphs_have_area() {
        let mut f = Font::new();
        let g = f.glyph('H').unwrap();
        assert!(!g.tris.is_empty());
        let top = g.pts.iter().map(|p| p.y).fold(f64::MIN, f64::max);
        assert!((top - 1.0).abs() < 0.05, "cap height {top}");
        // 'o' has a hole: the inner counter stays empty.
        let g = f.glyph('o').unwrap();
        let area: f64 = g
            .tris
            .iter()
            .map(|t| {
                let (a, b, c) = (g.pts[t[0] as usize], g.pts[t[1] as usize], g.pts[t[2] as usize]);
                ((b - a).perp_dot(c - a) / 2.0).abs()
            })
            .sum();
        let (lo, hi) = g.pts.iter().fold((DVec2::MAX, DVec2::MIN), |(l, h), p| {
            (l.min(*p), h.max(*p))
        });
        let bbox = (hi - lo).x * (hi - lo).y;
        assert!(area < bbox * 0.6, "area {area} bbox {bbox}");
        assert!(f.measure("HH") > f.measure("H"));
    }
}
