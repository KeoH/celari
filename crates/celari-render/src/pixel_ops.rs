//! Post-render RGBA8 pixel buffer operations (audit A-08).

use celari_model::project::ColorRgba8;

/// Converts premultiplied-alpha RGBA8 pixels (as produced by Vello) into straight-alpha RGBA8.
///
/// This prevents dark fringing/halos along semi-transparent edges when exporting PNG sequences.
/// Pixels with `alpha == 0` are zeroed to `[0, 0, 0, 0]`, and opaque pixels (`alpha == 255`) are
/// left untouched.
pub fn unpremultiply_rgba8(buf: &mut [u8]) {
    for pixel in buf.chunks_exact_mut(4) {
        let a = pixel[3];
        if a == 0 {
            pixel[0] = 0;
            pixel[1] = 0;
            pixel[2] = 0;
        } else if a < 255 {
            let a32 = u32::from(a);
            let half = a32 / 2;
            pixel[0] = ((u32::from(pixel[0]) * 255 + half) / a32).min(255) as u8;
            pixel[1] = ((u32::from(pixel[1]) * 255 + half) / a32).min(255) as u8;
            pixel[2] = ((u32::from(pixel[2]) * 255 + half) / a32).min(255) as u8;
        }
    }
}

/// Composites premultiplied-alpha RGBA8 pixels over an opaque stage background color (`SrcOver`).
///
/// Used when exporting closed video formats (MP4/WebM) where alpha must be flattened onto the
/// stage background without dark halos. Output alpha is always `255`.
pub fn composite_over_opaque(buf: &mut [u8], bg: ColorRgba8) {
    // If `bg` has non-255 alpha, premultiply it against black so its color weight stays accurate.
    let (bg_r, bg_g, bg_b) = if bg.a == 255 {
        (u16::from(bg.r), u16::from(bg.g), u16::from(bg.b))
    } else {
        let ba = u16::from(bg.a);
        (
            (u16::from(bg.r) * ba + 127) / 255,
            (u16::from(bg.g) * ba + 127) / 255,
            (u16::from(bg.b) * ba + 127) / 255,
        )
    };

    for pixel in buf.chunks_exact_mut(4) {
        let a = u16::from(pixel[3]);
        if a == 255 {
            continue;
        }
        if a == 0 {
            pixel[0] = bg_r as u8;
            pixel[1] = bg_g as u8;
            pixel[2] = bg_b as u8;
            pixel[3] = 255;
        } else {
            let inv_a = 255 - a;
            pixel[0] = (u16::from(pixel[0]) + (bg_r * inv_a + 127) / 255).min(255) as u8;
            pixel[1] = (u16::from(pixel[1]) + (bg_g * inv_a + 127) / 255).min(255) as u8;
            pixel[2] = (u16::from(pixel[2]) + (bg_b * inv_a + 127) / 255).min(255) as u8;
            pixel[3] = 255;
        }
    }
}
