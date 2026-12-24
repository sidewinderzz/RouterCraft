//! A sign the way Carbide Create writes it (inches, V-carve, Windows line ends) through the
//! analyzer. The sign itself is made up.

use gantry_tools::{analyze, clean_line};

fn sign() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sign.nc")).unwrap()
}

#[test]
fn sign_analysis() {
    let text = sign();
    let a = analyze("sign.nc", &text, 5000.0);
    eprintln!("{:?} {:?} {} {:?} {:?}", a.bounds, a.feeds, a.est_ms, a.tools, a.warnings);
    assert_eq!(a.lines, 1444);
    assert_eq!(a.units, "in");
    assert_eq!(a.tools, vec![301]);
    assert_eq!(a.tool_changes.len(), 1);
    let b = a.bounds.unwrap();
    // Inside the 15.75 x 5.75 in stock, cutting no deeper than its 0.5 in thickness.
    assert!(b.min[0] >= 0.0 && b.max[0] <= 15.75 * 25.4);
    assert!(b.min[1] >= 0.0 && b.max[1] <= 5.75 * 25.4);
    assert!(b.min[2] < 0.0 && b.min[2] > -12.7);
    assert!((b.max[2] - 0.3 * 25.4).abs() < 1e-6, "plunges start at the 0.3 in safe height");
    assert_eq!(a.feeds, [12.0 * 25.4, 45.0 * 25.4]);
    // Its G53 moves only lift Z to the top.
    assert!(a.warnings.is_empty(), "{:?}", a.warnings);
    // Every segment maps to a real line, in order.
    assert!(a.line_of_seg.windows(2).all(|w| w[0] <= w[1]));
    assert!(a.line_of_seg.iter().all(|&l| l >= 1 && l as usize <= a.lines));
    assert_eq!(a.segs.len(), a.kinds.len() * 6);
    // Time: a few minutes to tens of minutes, not zero or hours.
    assert!(a.est_ms > 60_000 && a.est_ms < 3_600_000, "{}", a.est_ms);
    // Every line is short enough for GRBL after cleaning.
    assert!(text.lines().filter_map(clean_line).all(|l| l.len() <= 80));
}
