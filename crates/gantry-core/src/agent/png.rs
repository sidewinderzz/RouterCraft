//! Small PNG writer for the pictures the agent looks at (the cut preview, top-down).

use serde_json::Value;

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xffff_ffffu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut body = Vec::with_capacity(4 + data.len());
    body.extend_from_slice(kind);
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32(&body).to_be_bytes());
}

/// RGB pixels, row 0 at the top.
pub fn encode_rgb(w: usize, h: usize, rgb: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((w * 3 + 1) * h);
    for row in rgb.chunks(w * 3).take(h) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let z = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// The simulated part from `cam_simulate`'s `data`: white = stock top, darker = deeper,
/// red = cut through. Scaled so the long side is about 1000 px; X right, Y up.
pub fn depth_picture(data: &Value) -> Result<Vec<u8>, String> {
    let nx = data.get("nx").and_then(Value::as_u64).ok_or("no grid")? as usize;
    let ny = data.get("ny").and_then(Value::as_u64).ok_or("no grid")? as usize;
    if nx == 0 || ny == 0 {
        return Err("empty simulation".into());
    }
    // Depth below the stock top per node, from the tile wire format (untouched tiles stay 0).
    let mut depth = vec![0.0f64; nx * ny];
    crate::cutsim::unpack_tiles(data, data, &mut depth).ok_or("no heights")?;
    let top = data.get("top").and_then(Value::as_f64).unwrap_or(0.0);
    let bottom = data.get("bottom").and_then(Value::as_f64).unwrap_or(top - 1.0);
    let thick = (top - bottom).max(1e-6);
    let scale = (1000.0 / nx.max(ny) as f64).clamp(0.25, 8.0);
    let (w, h) = (((nx as f64) * scale).round().max(1.0) as usize, ((ny as f64) * scale).round().max(1.0) as usize);
    let mut rgb = vec![0u8; w * h * 3];
    for py in 0..h {
        let j = (((h - 1 - py) as f64 + 0.5) / scale).floor().min((ny - 1) as f64) as usize;
        for px in 0..w {
            let i = ((px as f64 + 0.5) / scale).floor().min((nx - 1) as f64) as usize;
            let d = (depth[j * nx + i] / thick).clamp(0.0, 1.0);
            let o = (py * w + px) * 3;
            if d > 1.0 - 40.0 / 65535.0 {
                rgb[o..o + 3].copy_from_slice(&[200, 40, 40]);
            } else {
                // Shallow cuts must still show: a square-root ramp keeps a 0.5 mm engraving
                // visible next to a full-depth pocket.
                let g = (235.0 - 215.0 * d.sqrt()).clamp(0.0, 255.0) as u8;
                rgb[o..o + 3].copy_from_slice(&[g, g, (g as u16 + 10).min(255) as u8]);
            }
        }
    }
    Ok(encode_rgb(w, h, &rgb))
}
