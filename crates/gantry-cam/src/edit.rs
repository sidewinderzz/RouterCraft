//! Shape editing for the CAM page: offset an outline (cavalier_contours, like the toolpath
//! offsets), and weld / subtract / overlap closed shapes, holes and all (i_overlay).

use crate::geom::{as_region, offset_region, Poly, P};
use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::float::single::SingleFloatOverlay;

/// Offset closed outlines by `d` mm: positive grows the shape, negative shrinks it.
/// Open lines can't be offset (they have no inside), so they are skipped.
pub fn offset(polys: &[Poly], d: f64) -> Result<Vec<Poly>, String> {
    let region = as_region(polys);
    if region.is_empty() {
        return Err("Only closed shapes can be offset.".into());
    }
    let out = offset_region(&region, -d);
    if out.is_empty() {
        return Err("Nothing is left after that offset (the shape is too thin for it).".into());
    }
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    /// Join overlapping shapes into one outline.
    Weld,
    /// Cut the other shapes out of the first one.
    Subtract,
    /// Keep only where all the shapes overlap.
    Overlap,
}

/// Apply `op` to shapes (each a list of loops), in order. The result is one shape's loops:
/// outer edges counter-clockwise, holes clockwise.
pub fn boolean(shapes: &[Vec<Poly>], op: Op) -> Result<Vec<Poly>, String> {
    let regions: Vec<Vec<Poly>> = shapes.iter().map(|s| as_region(s)).filter(|r| !r.is_empty()).collect();
    if regions.len() < 2 {
        return Err("Pick at least two closed shapes.".into());
    }
    let rule = match op {
        Op::Weld => OverlayRule::Union,
        Op::Subtract => OverlayRule::Difference,
        Op::Overlap => OverlayRule::Intersect,
    };
    let loops = |r: &[Poly]| -> Vec<Vec<P>> { r.iter().map(|p| p.pts.clone()).collect() };
    let mut now = regions[0].clone();
    for r in &regions[1..] {
        // Outer loops wind +1 and holes -1, so "positive" is the material of each shape.
        let found = loops(&now).overlay_as::<i64>(&loops(r), rule, FillRule::Positive);
        now = found
            .into_iter()
            .flat_map(|shape| shape.into_iter().enumerate())
            .filter_map(|(k, pts)| {
                let mut p = Poly { pts, closed: true };
                p.dedupe();
                if p.pts.len() < 3 || p.area().abs() < 1e-6 {
                    return None;
                }
                // The first loop of each piece is its outer edge, the rest are its holes.
                Some(if (p.area() > 0.0) == (k == 0) { p } else { p.reversed() })
            })
            .collect();
    }
    if now.is_empty() {
        return Err(match op {
            Op::Overlap => "Those shapes don't overlap.".into(),
            _ => "Nothing is left.".into(),
        });
    }
    Ok(now)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sq(x: f64, y: f64, s: f64) -> Poly {
        Poly { pts: vec![[x, y], [x + s, y], [x + s, y + s], [x, y + s]], closed: true }
    }
    fn area(v: &[Poly]) -> f64 {
        as_region(v).iter().map(|p| p.area()).sum()
    }

    #[test]
    fn weld_two_squares() {
        let r = boolean(&[vec![sq(0.0, 0.0, 10.0)], vec![sq(5.0, 0.0, 10.0)]], Op::Weld).unwrap();
        assert_eq!(r.len(), 1);
        assert!((area(&r) - 150.0).abs() < 1e-6, "{}", area(&r));
    }

    #[test]
    fn subtract_makes_a_notch_and_a_hole() {
        let notch = boolean(&[vec![sq(0.0, 0.0, 10.0)], vec![sq(5.0, 5.0, 10.0)]], Op::Subtract).unwrap();
        assert!((area(&notch) - 75.0).abs() < 1e-6);
        let hole = boolean(&[vec![sq(0.0, 0.0, 10.0)], vec![sq(3.0, 3.0, 4.0)]], Op::Subtract).unwrap();
        assert_eq!(hole.len(), 2);
        assert!((area(&hole) - 84.0).abs() < 1e-6, "{}", area(&hole));
    }

    #[test]
    fn overlap_and_offset() {
        let r = boolean(&[vec![sq(0.0, 0.0, 10.0)], vec![sq(5.0, 5.0, 10.0)]], Op::Overlap).unwrap();
        assert!((area(&r) - 25.0).abs() < 1e-6);
        let grown = offset(&[sq(0.0, 0.0, 10.0)], 1.0).unwrap();
        // 12 x 12 with rounded corners: 144 - (4 - pi)
        assert!((area(&grown) - (144.0 - (4.0 - std::f64::consts::PI))).abs() < 0.05, "{}", area(&grown));
        let shrunk = offset(&[sq(0.0, 0.0, 10.0)], -1.0).unwrap();
        assert!((area(&shrunk) - 64.0).abs() < 1e-6);
    }
}
