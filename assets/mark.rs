//! OxiginDB mark in a 32 × 32 design grid. Each face is one concave polygon.
type Facet = ([(u8, u8); 6], [u8; 3]);
pub const FACETS: [Facet; 3] = [
    (
        [(16, 0), (30, 8), (23, 12), (16, 8), (9, 12), (2, 8)],
        [0x8c, 0xfa, 0xdb],
    ),
    (
        [(2, 10), (9, 14), (9, 20), (16, 24), (16, 32), (2, 24)],
        [0x25, 0xbd, 0xa1],
    ),
    (
        [(30, 10), (30, 24), (16, 32), (16, 24), (23, 20), (23, 14)],
        [0x51, 0xe4, 0xbd],
    ),
];

/// Render straight-alpha RGBA with 8 × 8 coverage samples per pixel.
/// Fill each horizontal interval once so shared edges never get a seam.
pub fn raster(size: u32) -> Vec<u8> {
    const S: u32 = 8;
    let scale = (size * S) as f32 / 32.0;
    let mut coverage = vec![[0u32; 4]; (size * size) as usize];
    for (points, [r, g, b]) in FACETS {
        for sy in 0..size * S {
            let y = (sy as f32 + 0.5) / scale;
            let mut crossings = [0; 6];
            let mut n = 0;
            let (mut ax, mut ay) = points[5];
            for (bx, by) in points {
                if (ay as f32 > y) != (by as f32 > y) {
                    let t = (y - ay as f32) / (by as f32 - ay as f32);
                    let x = ax as f32 + t * (bx as f32 - ax as f32);
                    crossings[n] = (x * scale - 0.5).ceil() as u32;
                    n += 1;
                }
                (ax, ay) = (bx, by);
            }
            crossings[..n].sort_unstable();
            for &[start, end] in crossings[..n].as_chunks::<2>().0 {
                for x in start / S..end.div_ceil(S) {
                    let samples = end.min((x + 1) * S) - start.max(x * S);
                    let pixel = &mut coverage[((sy / S) * size + x) as usize];
                    pixel[0] += r as u32 * samples;
                    pixel[1] += g as u32 * samples;
                    pixel[2] += b as u32 * samples;
                    pixel[3] += samples;
                }
            }
        }
    }
    let mut rgba = Vec::with_capacity(coverage.len() * 4);
    for [r, g, b, count] in coverage {
        let channel = |sum| ((sum + count / 2) / count.max(1)) as u8;
        let alpha = ((255 * count + S * S / 2) / (S * S)) as u8;
        rgba.extend_from_slice(&[channel(r), channel(g), channel(b), alpha]);
    }
    rgba
}
