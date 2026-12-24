//! Text for the CAM page: the computer's installed fonts, and words turned into outlines
//! (mm, Y up) that pockets and V-carves can use.

use crate::geom::{Poly, P};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use ttf_parser::{name_id, Face, OutlineBuilder};

#[derive(Debug, Clone, Serialize)]
pub struct FontInfo {
    /// What the font list shows, such as "Arial Bold".
    pub name: String,
    pub family: String,
    pub path: String,
    /// Face number inside a .ttc collection.
    pub index: u32,
}

fn font_dirs() -> Vec<PathBuf> {
    let mut d = vec![];
    if cfg!(windows) {
        let win = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        d.push(PathBuf::from(win).join("Fonts"));
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            d.push(PathBuf::from(local).join("Microsoft").join("Windows").join("Fonts"));
        }
    } else if cfg!(target_os = "macos") {
        d.push("/System/Library/Fonts".into());
        d.push("/Library/Fonts".into());
    } else {
        d.push("/usr/share/fonts".into());
        d.push("/usr/local/share/fonts".into());
    }
    if let Ok(home) = std::env::var("HOME") {
        d.push(PathBuf::from(&home).join(".local/share/fonts"));
        d.push(PathBuf::from(&home).join("Library/Fonts"));
    }
    d
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if depth < 4 {
                walk(&p, depth + 1, out);
            }
        } else if let Some(ext) = p.extension().and_then(|x| x.to_str()) {
            if ["ttf", "otf", "ttc"].contains(&ext.to_ascii_lowercase().as_str()) {
                out.push(p);
            }
        }
    }
}

fn name_of(face: &Face, id: u16) -> Option<String> {
    face.names().into_iter().filter(|n| n.name_id == id).find_map(|n| n.to_string())
}

/// Installed fonts, sorted by name. Read once, then remembered.
pub fn fonts() -> &'static [FontInfo] {
    static LIST: OnceLock<Vec<FontInfo>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut files = vec![];
        for d in font_dirs() {
            walk(&d, 0, &mut files);
        }
        let mut out = vec![];
        for f in files {
            let Ok(data) = std::fs::read(&f) else { continue };
            let n = ttf_parser::fonts_in_collection(&data).unwrap_or(1);
            for index in 0..n.min(8) {
                let Ok(face) = Face::parse(&data, index) else { continue };
                let family = name_of(&face, name_id::TYPOGRAPHIC_FAMILY).or_else(|| name_of(&face, name_id::FAMILY)).unwrap_or_default();
                let full = name_of(&face, name_id::FULL_NAME).unwrap_or_else(|| family.clone());
                if family.is_empty() || family.starts_with('.') {
                    continue;
                }
                out.push(FontInfo { name: full, family, path: f.to_string_lossy().into(), index });
            }
        }
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        out.dedup_by(|a, b| a.name == b.name);
        out
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub struct TextSpec<'a> {
    pub text: &'a str,
    pub font_path: &'a str,
    pub font_index: u32,
    /// Height of a capital letter, mm.
    pub height: f64,
    /// Extra space between letters, mm.
    pub spacing: f64,
    /// Line pitch as a share of the letter height.
    pub line_gap: f64,
    pub align: Align,
    /// Lower-left of the first line's baseline start (left align), centre or right end.
    pub at: P,
}

struct Builder {
    loops: Vec<Poly>,
    cur: Vec<P>,
    scale: f64,
    off: P,
    last: P,
    tol: f64,
}

impl Builder {
    fn map(&self, x: f32, y: f32) -> P {
        [self.off[0] + x as f64 * self.scale, self.off[1] + y as f64 * self.scale]
    }
    fn flush(&mut self) {
        let mut pts = std::mem::take(&mut self.cur);
        if pts.len() > 1 && crate::geom::dist(pts[0], *pts.last().unwrap()) < 1e-6 {
            pts.pop();
        }
        if pts.len() > 2 {
            self.loops.push(Poly { pts, closed: true });
        }
    }
    fn steps(&self, len: f64) -> usize {
        ((len / self.tol).sqrt().ceil() as usize).clamp(2, 64)
    }
}

impl OutlineBuilder for Builder {
    fn move_to(&mut self, x: f32, y: f32) {
        self.flush();
        let p = self.map(x, y);
        self.cur.push(p);
        self.last = p;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.map(x, y);
        self.cur.push(p);
        self.last = p;
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (a, c, b) = (self.last, self.map(x1, y1), self.map(x, y));
        let n = self.steps(crate::geom::dist(a, c) + crate::geom::dist(c, b));
        for k in 1..=n {
            let t = k as f64 / n as f64;
            let m = 1.0 - t;
            self.cur.push([m * m * a[0] + 2.0 * m * t * c[0] + t * t * b[0], m * m * a[1] + 2.0 * m * t * c[1] + t * t * b[1]]);
        }
        self.last = b;
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (a, c1, c2, b) = (self.last, self.map(x1, y1), self.map(x2, y2), self.map(x, y));
        let n = self.steps(crate::geom::dist(a, c1) + crate::geom::dist(c1, c2) + crate::geom::dist(c2, b));
        for k in 1..=n {
            let t = k as f64 / n as f64;
            let m = 1.0 - t;
            let w = [m * m * m, 3.0 * m * m * t, 3.0 * m * t * t, t * t * t];
            self.cur.push([
                w[0] * a[0] + w[1] * c1[0] + w[2] * c2[0] + w[3] * b[0],
                w[0] * a[1] + w[1] * c1[1] + w[2] * c2[1] + w[3] * b[1],
            ]);
        }
        self.last = b;
    }
    fn close(&mut self) {
        self.flush();
    }
}

/// The most letters one text can have.
const MAX_LETTERS: usize = 5000;

/// Outlines of the text: one list of loops per letter (letters with holes, like "o", have two).
pub fn outline(spec: &TextSpec) -> Result<Vec<Vec<Poly>>, String> {
    if !(spec.height > 0.0 && spec.height <= 10_000.0) {
        return Err("Give the letters a height above 0.".into());
    }
    if spec.text.len() > MAX_LETTERS {
        return Err(format!("That text is too long ({MAX_LETTERS} letters is the most)."));
    }
    // Only fonts from the list: a job file (or a web page) must not get to name any file it likes.
    if !fonts().iter().any(|f| f.path == spec.font_path) {
        return Err("That font isn't installed on this computer. Pick another one from the list.".into());
    }
    let data = std::fs::read(spec.font_path).map_err(|e| format!("Couldn't read the font {}: {e}", spec.font_path))?;
    let face = Face::parse(&data, spec.font_index).map_err(|e| format!("Couldn't read the font: {e}"))?;
    // Capital height: measured on "H" (some fonts' own figure is missing or off).
    let cap = face
        .glyph_index('H')
        .and_then(|g| face.glyph_bounding_box(g))
        .map(|b| b.y_max as f64)
        .filter(|h| *h > 0.0)
        .or_else(|| face.capital_height().filter(|h| *h > 0).map(|h| h as f64))
        .unwrap_or(face.ascender() as f64 * 0.7);
    if cap <= 0.0 {
        return Err("That font doesn't say how tall its letters are. Pick another one.".into());
    }
    let scale = spec.height / cap;
    let pitch = spec.height * spec.line_gap.max(0.5);
    let mut letters = vec![];
    for (li, line) in spec.text.split('\n').enumerate() {
        let line = line.trim_end_matches('\r');
        // Width first, for centre / right alignment.
        let mut adv = vec![];
        let mut prev = None;
        for ch in line.chars() {
            let g = face.glyph_index(ch).or_else(|| face.glyph_index('?'));
            let mut a = g.and_then(|g| face.glyph_hor_advance(g)).unwrap_or(0) as f64 * scale + spec.spacing;
            if let (Some(p), Some(g)) = (prev, g) {
                a += kern(&face, p, g) * scale;
            }
            adv.push((g, a));
            prev = g;
        }
        let width: f64 = adv.iter().map(|x| x.1).sum::<f64>() - if adv.is_empty() { 0.0 } else { spec.spacing };
        let x0 = match spec.align {
            Align::Left => spec.at[0],
            Align::Center => spec.at[0] - width / 2.0,
            Align::Right => spec.at[0] - width,
        };
        let y = spec.at[1] - li as f64 * pitch;
        let mut x = x0;
        for (g, a) in adv {
            if let Some(g) = g {
                let mut b = Builder { loops: vec![], cur: vec![], scale, off: [x, y], last: [x, y], tol: 0.01 };
                face.outline_glyph(g, &mut b);
                b.flush();
                if !b.loops.is_empty() {
                    letters.push(b.loops);
                }
            }
            x += a;
        }
    }
    if letters.is_empty() {
        return Err("No letters to draw (is the text empty, or missing from this font?).".into());
    }
    Ok(letters)
}

fn kern(face: &Face, a: ttf_parser::GlyphId, b: ttf_parser::GlyphId) -> f64 {
    let Some(k) = face.tables().kern else { return 0.0 };
    k.subtables.into_iter().filter(|s| s.horizontal && !s.variable).find_map(|s| s.glyphs_kerning(a, b)).unwrap_or(0) as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn letters_have_the_asked_height() {
        let Some(f) = fonts().iter().find(|f| f.family.contains("DejaVu Sans") || f.family.contains("Liberation Sans") || f.family == "Arial") else {
            eprintln!("no test font installed");
            return;
        };
        let spec = TextSpec { text: "HO", font_path: &f.path, font_index: f.index, height: 25.0, spacing: 0.0, line_gap: 1.4, align: Align::Left, at: [0.0, 0.0] };
        let l = outline(&spec).unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!(l[1].len(), 2, "O has an inside");
        let top = l[0].iter().flat_map(|p| p.pts.iter()).map(|p| p[1]).fold(f64::MIN, f64::max);
        assert!((top - 25.0).abs() < 0.3, "H top at {top}");
    }
}
