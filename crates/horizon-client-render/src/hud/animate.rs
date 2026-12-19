//! The GUI atlas's animated sprites, frame by frame (vanilla's or a Polytone `mode`'s).

use crate::sprites::SpriteAnimation;

/// Reused CPU scratch buffers for `HudRenderer::animate` fallback uploads.
#[derive(Default)]
pub(crate) struct AnimateScratch {
    current: Vec<u8>,
    next: Vec<u8>,
    blended: Vec<u8>,
}

/// Blends `current` toward `next` by `millis` thousandths into `out`, reusing `out`'s allocation.
fn blend_into(current: &[u8], next: &[u8], millis: u32, out: &mut Vec<u8>) {
    out.clear();
    out.reserve(current.len());
    let inv = 1000 - millis;
    out.extend(
        current
            .iter()
            .zip(next)
            .map(|(&a, &b)| ((u32::from(a) * inv + u32::from(b) * millis + 500) / 1000) as u8),
    );
}

/// Uploads one changed sprite to `texture` using reused `scratch` buffers (zero steady-state
/// heap allocations).
fn upload_cpu_sprite(
    uploads: &mut crate::gfx::upload::Uploads,
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    rect: super::Rect,
    animation: &SpriteAnimation,
    blend: crate::sprites::FrameBlend,
    scratch: &mut AnimateScratch,
) {
    let (w, h) = rect.texels((texture.width(), texture.height()));
    let pixels: &[u8] = if blend.millis == 0 {
        animation.frame_pixels(blend.frame, w, h, &mut scratch.current)
    } else {
        let current = animation.frame_pixels(blend.frame, w, h, &mut scratch.current);
        let next = animation.frame_pixels(blend.next, w, h, &mut scratch.next);
        blend_into(current, next, blend.millis, &mut scratch.blended);
        &scratch.blended
    };
    uploads.texture(
        encoder,
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: (rect.u0 * texture.width() as f32).round() as u32,
                y: (rect.v0 * texture.height() as f32).round() as u32,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        w,
        h,
        pixels,
    );
}

impl super::HudRenderer {
    /// Shows each animated sprite's frame: its mcmeta's, or what its Polytone `mode` picks.
    pub(crate) fn animate(
        &mut self,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        tick: u64,
        animator: &crate::gfx::animate::SpriteAnimator,
    ) {
        let inputs = animator.mode_inputs();
        let inputs = Some(&inputs);
        let Some(texture) = &self.atlas_texture else {
            return;
        };
        for (rect, animation, previous) in &mut self.sprite_animations {
            // `SpriteContents.AnimationState`: the frame from the mcmeta's
            // list, blended into the next one by the sub-frame's thousandths
            // when the sprite interpolates; or what a Polytone `mode` picks.
            let blend = animation.blend_with(tick, inputs);
            let state = (blend.frame, blend.next, blend.millis);
            if state == *previous {
                continue;
            }
            upload_cpu_sprite(
                uploads,
                encoder,
                texture,
                *rect,
                animation,
                blend,
                &mut self.animate_scratch,
            );
            *previous = state;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_into_matches_vanilla_integer_mix_and_reuses_buffer() {
        let a = vec![0, 100, 200, 255, 17, 250, 1, 128];
        let b = vec![255, 200, 50, 0, 200, 10, 254, 128];
        let mut out = Vec::new();
        blend_into(&a, &b, 333, &mut out);
        let expected: Vec<u8> = a
            .iter()
            .zip(&b)
            .map(|(&a, &b)| ((u32::from(a) * 667 + u32::from(b) * 333 + 500) / 1000) as u8)
            .collect();
        assert_eq!(out, expected);

        let ptr = out.as_ptr();
        let cap = out.capacity();
        blend_into(&a, &b, 500, &mut out);
        assert_eq!(out.as_ptr(), ptr, "scratch buffer must not reallocate");
        assert_eq!(out.capacity(), cap);
    }

    #[test]
    fn frame_pixels_borrows_native_square_without_allocating_and_matches_resized_pixels() {
        let frame0: Vec<u8> = (0..16 * 16 * 4).map(|i| (i % 251) as u8).collect();
        let frame1: Vec<u8> = (0..16 * 16 * 4)
            .map(|i| ((i * 7 + 3) % 251) as u8)
            .collect();
        let anim = crate::sprites::test_frames(
            0,
            vec![frame0.clone(), frame1.clone()],
            r#"{"frametime":2,"interpolate":true}"#,
        );
        let mut scratch = Vec::new();
        let borrowed = anim.frame_pixels(1, 16, 16, &mut scratch);
        assert_eq!(borrowed, frame1.as_slice());
        assert_eq!(
            scratch.capacity(),
            0,
            "native-size square frame must borrow directly without allocating scratch"
        );

        // Resized case must match `resized_pixels` bit-for-bit and reuse scratch.
        let resized = anim.frame_pixels(0, 32, 32, &mut scratch).to_vec();
        assert_eq!(resized, anim.resized_pixels(0, 32, 32));
        let ptr = scratch.as_ptr();
        let cap = scratch.capacity();
        let resized2 = anim.frame_pixels(1, 32, 32, &mut scratch).to_vec();
        assert_eq!(resized2, anim.resized_pixels(1, 32, 32));
        assert_eq!(scratch.as_ptr(), ptr, "resized scratch must be reused");
        assert_eq!(scratch.capacity(), cap);
    }
}
