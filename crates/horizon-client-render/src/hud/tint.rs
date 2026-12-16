//! Straight-alpha ARGB tinting for HUD batches.
use super::{Blend, HudBatch};

pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> u32 {
    (a as u32) << 24 | (b as u32) << 16 | (g as u32) << 8 | r as u32
}

/// Multiply two packed ABGR (`rgba`) colours channel-by-channel, rounding each
/// channel to the nearest byte (`0xFFFFFFFF` is neutral).
pub const fn multiply_abgr(color: u32, tint: u32) -> u32 {
    if tint == u32::MAX {
        return color;
    }
    let [r, g, b, a] = color.to_le_bytes();
    let [tr, tg, tb, ta] = tint.to_le_bytes();
    rgba(
        ((r as u32 * tr as u32 + 127) / 255) as u8,
        ((g as u32 * tg as u32 + 127) / 255) as u8,
        ((b as u32 * tb as u32 + 127) / 255) as u8,
        ((a as u32 * ta as u32 + 127) / 255) as u8,
    )
}

impl HudBatch {
    /// Multiply the colour of every vertex added since `start` by straight-alpha
    /// ARGB `argb`. `0xFFFFFFFF` is a no-op. `Blend::CitGlint` runs keep their
    /// texture slot in the red channel: the tint alpha folds into their alpha
    /// intensity and the tint RGB rides in `cit_tint`, which `fs_cit_glint`
    /// multiplies by, so a layer's own colour is tinted like every other vertex.
    pub fn tint_since(&mut self, start: usize, argb: u32) {
        if argb == u32::MAX || start >= self.vertices.len() {
            return;
        }
        let [a, r, g, b] = argb.to_be_bytes();
        let tint_abgr = rgba(r, g, b, a);
        let alpha_only = rgba(255, 255, 255, a);
        let end = self.vertices.len();
        let mut cursor = start;
        for (range, blend) in &self.blends {
            if !matches!(blend, Blend::CitGlint(_)) {
                continue;
            }
            let r_start = (range.start as usize).max(cursor);
            let r_end = (range.end as usize).min(end);
            if r_start >= r_end {
                continue;
            }
            for v in &mut self.vertices[cursor..r_start] {
                v.color = multiply_abgr(v.color, tint_abgr);
            }
            for v in &mut self.vertices[r_start..r_end] {
                v.color = multiply_abgr(v.color, alpha_only);
                v.cit_tint = tint_abgr;
            }
            cursor = r_end;
        }
        for v in &mut self.vertices[cursor..end] {
            v.color = multiply_abgr(v.color, tint_abgr);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud::cit_glint;

    #[test]
    fn multiply_abgr_rounds_each_channel_and_white_is_neutral() {
        for a in 0u8..=255 {
            assert_eq!(
                multiply_abgr(rgba(a, 255 - a, a / 2, a), u32::MAX),
                rgba(a, 255 - a, a / 2, a),
            );
            for b in 0u8..=255 {
                let expected = ((f64::from(a) * f64::from(b)) / 255.0).round() as u8;
                let got = multiply_abgr(rgba(a, a, a, a), rgba(b, b, b, b));
                assert_eq!(got, rgba(expected, expected, expected, expected));
            }
        }
    }

    #[test]
    fn tint_since_multiplies_item_and_glint_and_preserves_cit_glint_slot() {
        let mut batch = HudBatch::scratch([320, 240]);
        let quad = [[0.0, 0.0], [16.0, 0.0], [16.0, 16.0], [0.0, 16.0]];
        let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];

        // Vertex before `start` must stay untouched.
        let before_color = rgba(200, 150, 100, 255);
        batch.quad(quad, uv, before_color);
        let start = batch.vertices.len();

        // Base item quad.
        let item_color = rgba(200, 120, 80, 255);
        batch.quad(quad, uv, item_color);
        let glint_start = batch.vertices.len();

        // Vanilla enchantment glint quad (white, additive).
        batch.quad_glint(quad, uv, uv, u32::MAX);
        batch.blend_since(glint_start, Blend::Additive);
        let cit_start = batch.vertices.len();

        // CIT glint quad (slot 7 in red, intensity in alpha).
        let cit_color = cit_glint::vertex_color(7, 0.8);
        batch.quad_glint(quad, uv, uv, cit_color);
        batch.blend_since(cit_start, Blend::CitGlint(0));

        // Opaque white is a no-op.
        let before_white: Vec<u32> = batch.vertices.iter().map(|v| v.color).collect();
        batch.tint_since(start, 0xFFFF_FFFF);
        let after_white: Vec<u32> = batch.vertices.iter().map(|v| v.color).collect();
        assert_eq!(before_white, after_white);

        // Half-alpha orange tint: ARGB = 0x80FF_8040.
        let argb = 0x80FF_8040;
        batch.tint_since(start, argb);
        let tint_abgr = rgba(0xFF, 0x80, 0x40, 0x80);

        for v in &batch.vertices[..start] {
            assert_eq!(v.color, before_color);
        }
        for v in &batch.vertices[start..glint_start] {
            assert_eq!(v.color, multiply_abgr(item_color, tint_abgr));
        }
        for v in &batch.vertices[glint_start..cit_start] {
            assert_eq!(v.color, tint_abgr);
        }
        for v in &batch.vertices[cit_start..] {
            let [slot, g, b, alpha] = v.color.to_le_bytes();
            assert_eq!(slot, 7, "CIT glint texture slot in red must be preserved");
            assert_eq!((g, b), (0, 0));
            assert_eq!(
                alpha,
                multiply_abgr(cit_color, rgba(255, 255, 255, 0x80)).to_le_bytes()[3]
            );
            assert_eq!(
                v.cit_tint, tint_abgr,
                "the RGB tint rides in cit_tint, separate from the slot in color"
            );
        }
        // Untinted vertices keep the neutral white cit_tint.
        for v in &batch.vertices[..cit_start] {
            assert_eq!(v.cit_tint, u32::MAX);
        }
    }

    #[test]
    fn hud_shader_with_cit_tint_varying_validates() {
        let module = naga::front::wgsl::parse_str(include_str!("../hud.wgsl")).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }

    /// `fs_cit_glint`'s decode of `cit_tint`, mirrored so the encoding the
    /// shader consumes is pinned here: packed ABGR bytes over 255.
    fn shader_tint(cit_tint: u32) -> [f32; 3] {
        let [r, g, b, _a] = cit_tint.to_le_bytes();
        [
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
        ]
    }

    #[test]
    fn cit_glint_layer_colour_is_tinted_in_the_shader() {
        let mut batch = HudBatch::scratch([320, 240]);
        let quad = [[0.0, 0.0], [16.0, 0.0], [16.0, 16.0], [0.0, 16.0]];
        let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let start = batch.vertices.len();
        batch.quad_glint(quad, uv, uv, cit_glint::vertex_color(3, 1.0));
        batch.blend_since(start, Blend::CitGlint(0));

        // A blue CIT layer sample, untinted, stays blue.
        let blue = [0.1, 0.2, 1.0];
        let untinted = shader_tint(batch.vertices[start].cit_tint);
        assert_eq!(untinted, [1.0, 1.0, 1.0]);
        assert_eq!(
            std::array::from_fn(|i| blue[i] * untinted[i]),
            blue,
            "opaque white must preserve the layer colour"
        );

        // Opaque red tint: the blue layer renders black (blue * red), not blue.
        batch.tint_since(start, 0xFFFF_0000);
        let v = &batch.vertices[start];
        assert_eq!(v.color.to_le_bytes()[0], 3, "slot preserved");
        let tint = shader_tint(v.cit_tint);
        assert_eq!(tint, [1.0, 0.0, 0.0]);
        assert_eq!(
            std::array::from_fn(|i| blue[i] * tint[i]),
            [blue[0], 0.0, 0.0],
            "a blue CIT layer tinted opaque red must not stay blue"
        );
    }
}
