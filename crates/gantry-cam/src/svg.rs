//! SVG drawings, read with usvg (it resolves transforms, `<use>`, shapes and styles into plain
//! paths). Sizes follow the file's own units: `width="100mm"` is 100 mm; plain numbers are CSS
//! pixels (96 per inch), which is what Inkscape and most web tools mean. Illustrator means 72,
//! so a drawing sized in pixels gets a note.
//!
//! Pictures named in a drawing are never opened: they can't be cut, and a path to another
//! computer (`\\server\share`) would make Windows sign in there.

use crate::geom::{bezier, dist, P};
use crate::job::{Shape, ShapePoly};

const TOL: f64 = 0.01;
/// The most an SVG may unpack to (a compressed one can hide gigabytes in a small file).
const MAX_BYTES: u64 = 64 << 20;
/// Shapes that reach further than this (pixels, about 2.6 km) can't be meant. Drawn out finely
/// they would fill the memory.
const FAR: f32 = 1e7;

/// What was found in a drawing, besides its shapes.
#[derive(Default)]
struct Seen {
    clipped: usize,
    far: usize,
}

fn walk(g: &usvg::Group, k: f64, h: f64, out: &mut Vec<Shape>, seen: &mut Seen) {
    for n in g.children() {
        match n {
            usvg::Node::Group(c) => {
                seen.clipped += (c.clip_path().is_some() || c.mask().is_some()) as usize;
                walk(c, k, h, out, seen)
            }
            usvg::Node::Path(p) => {
                if !p.is_visible() {
                    continue;
                }
                let b = p.abs_bounding_box();
                if ![b.left(), b.right(), b.top(), b.bottom()].iter().all(|v| v.abs() < FAR) {
                    seen.far += 1;
                    continue;
                }
                let t = p.abs_transform();
                let map = |pt: usvg::tiny_skia_path::Point| -> P {
                    let mut q = pt;
                    t.map_point(&mut q);
                    // mm, Y up.
                    [q.x as f64 * k, h - q.y as f64 * k]
                };
                let mut polys: Vec<ShapePoly> = vec![];
                let mut cur: Vec<P> = vec![];
                let mut start: Option<P> = None;
                let flush = |cur: &mut Vec<P>, closed: bool, polys: &mut Vec<ShapePoly>| {
                    let mut pts = std::mem::take(cur);
                    pts.dedup_by(|a, b| dist(*a, *b) < 1e-6);
                    let mut closed = closed;
                    if pts.len() > 2 && dist(pts[0], *pts.last().unwrap()) < 1e-3 {
                        pts.pop();
                        closed = true;
                    }
                    if pts.len() >= 2 {
                        polys.push(ShapePoly { closed: closed && pts.len() > 2, pts });
                    }
                };
                for seg in p.data().segments() {
                    use usvg::tiny_skia_path::PathSegment as S;
                    match seg {
                        S::MoveTo(a) => {
                            flush(&mut cur, false, &mut polys);
                            let a = map(a);
                            cur.push(a);
                            start = Some(a);
                        }
                        S::LineTo(a) => cur.push(map(a)),
                        S::QuadTo(c, b) => {
                            let a = *cur.last().unwrap_or(&map(c));
                            let (c, b) = (map(c), map(b));
                            let c1 = [a[0] + 2.0 / 3.0 * (c[0] - a[0]), a[1] + 2.0 / 3.0 * (c[1] - a[1])];
                            let c2 = [b[0] + 2.0 / 3.0 * (c[0] - b[0]), b[1] + 2.0 / 3.0 * (c[1] - b[1])];
                            bezier(a, c1, c2, b, TOL, &mut cur);
                        }
                        S::CubicTo(c1, c2, b) => {
                            let a = *cur.last().unwrap_or(&map(c1));
                            bezier(a, map(c1), map(c2), map(b), TOL, &mut cur);
                        }
                        S::Close => {
                            if let Some(s) = start {
                                if cur.last().map(|l| dist(*l, s) > 1e-6).unwrap_or(false) {
                                    cur.push(s);
                                }
                            }
                            flush(&mut cur, true, &mut polys);
                        }
                    }
                }
                flush(&mut cur, false, &mut polys);
                if !polys.is_empty() {
                    let id = if p.id().is_empty() { String::from("path") } else { p.id().to_string() };
                    out.push(Shape { id: String::new(), name: id, layer: String::new(), polys, tabs: vec![], extra: Default::default() });
                }
            }
            _ => {}
        }
    }
}

/// How many `<name …>` items the file has.
fn count(src: &str, name: &str) -> usize {
    let open = format!("<{name}");
    src.match_indices(&open).filter(|(i, _)| src[i + open.len()..].starts_with([' ', '\t', '\r', '\n', '>', '/'])).count()
}

/// Does the drawing say how big it is in real units (mm, cm, in, pt, pc), not in pixels?
fn has_real_size(src: &str) -> bool {
    let Some(at) = src.find("<svg") else { return true };
    let tag = &src[at..];
    let tag = &tag[..tag.find('>').unwrap_or(tag.len())];
    ["width", "height"].iter().any(|a| {
        tag.match_indices(a).any(|(i, _)| {
            // The attribute itself, not "stroke-width" or part of a style.
            let value = tag[i + a.len()..].trim_start().strip_prefix('=').map(|v| v.trim_start().trim_start_matches(['"', '\'']));
            let Some(value) = value.filter(|_| tag[..i].ends_with(char::is_whitespace)) else { return false };
            let v = value.split(['"', '\'']).next().unwrap_or("").trim();
            ["mm", "cm", "in", "pt", "pc"].iter().any(|u| v.ends_with(u))
        })
    })
}

pub fn read(bytes: &[u8]) -> Result<(Vec<Shape>, Vec<String>), String> {
    let mut unpacked = vec![];
    let bytes = if bytes.starts_with(&[0x1f, 0x8b]) {
        use std::io::Read;
        flate2::read::GzDecoder::new(bytes).take(MAX_BYTES + 1).read_to_end(&mut unpacked).map_err(|e| format!("Couldn't unpack the SVG: {e}"))?;
        if unpacked.len() as u64 > MAX_BYTES {
            return Err("That SVG is too big to open (over 64 MB unpacked).".into());
        }
        &unpacked
    } else {
        bytes
    };
    let opt = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver { resolve_data: Box::new(|_, _, _| None), resolve_string: Box::new(|_, _| None) },
        ..Default::default()
    };
    let tree = usvg::Tree::from_data(bytes, &opt).map_err(|e| format!("Couldn't read the SVG: {e}"))?;
    let k = 25.4 / 96.0;
    let h = tree.size().height() as f64 * k;
    let mut shapes = vec![];
    let mut seen = Seen::default();
    walk(tree.root(), k, h, &mut shapes, &mut seen);
    let src = String::from_utf8_lossy(bytes);
    let mut notes = vec![];
    if !has_real_size(&src) {
        notes.push("The drawing gives its size in pixels, read as 96 to the inch. Check one length: Adobe Illustrator uses 72, and its files come in a quarter too small.".into());
    }
    let text = count(&src, "text");
    if text > 0 {
        notes.push(format!("{text} text item(s) left out. Convert text to paths (Inkscape: Path > Object to Path) first."));
    }
    let pictures = count(&src, "image");
    if pictures > 0 {
        notes.push(format!("{pictures} picture(s) left out: only lines and shapes can be cut."));
    }
    if seen.clipped > 0 {
        notes.push(format!("{} group(s) are clipped or masked in the drawing. Their shapes came in whole.", seen.clipped));
    }
    if seen.far > 0 {
        notes.push(format!("{} shape(s) are kilometers wide or far away and were left out.", seen.far));
    }
    let open = shapes.iter().flat_map(|s| &s.polys).filter(|p| !p.closed).count();
    if open > 0 {
        notes.push(format!("{open} line(s) don't close into a loop. They can only be cut along the line (contour \"on\")."));
    }
    for (i, s) in shapes.iter_mut().enumerate() {
        s.id = format!("s{}", i + 1);
        if s.name == "path" || s.name.is_empty() {
            s.name = format!("Shape {}", i + 1);
        }
    }
    Ok((shapes, notes))
}

#[cfg(test)]
mod tests {
    #[test]
    fn mm_rect_and_circle_with_hole() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="50mm" viewBox="0 0 100 50">
            <rect x="10" y="10" width="30" height="20"/>
            <path d="M60 10 h30 v30 h-30 z M70 20 h10 v10 h-10 z"/>
            <circle cx="50" cy="40" r="5" fill="none" stroke="black"/>
        </svg>"#;
        let (s, notes) = super::read(svg).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(s.len(), 3);
        let r = &s[0].polys[0];
        assert!(r.closed);
        let xs: Vec<f64> = r.pts.iter().map(|p| p[0]).collect();
        let ys: Vec<f64> = r.pts.iter().map(|p| p[1]).collect();
        let (x0, x1) = (xs.iter().cloned().fold(f64::MAX, f64::min), xs.iter().cloned().fold(f64::MIN, f64::max));
        assert!((x0 - 10.0).abs() < 1e-3 && (x1 - 40.0).abs() < 1e-3, "{x0} {x1}");
        // Y flipped: rect top at y=10 from the top of a 50 mm sheet = 40 mm up.
        let y1 = ys.iter().cloned().fold(f64::MIN, f64::max);
        assert!((y1 - 40.0).abs() < 1e-3, "{y1}");
        assert_eq!(s[1].polys.len(), 2);
        assert!(s[2].polys[0].closed);
    }
}
