//! Frame points for a shader pack loaded from shaders/ (#14679).

use super::super::external::{ExternalPipeline, FrameState, ShadowView};
use super::super::tune::Key;
use super::{PackPost, pack_uniforms};

impl ExternalPipeline for PackPost {
    /// What the shadow camera draws of the terrain this frame, when the pack draws it.
    fn shadow_request(&self, state: &FrameState<'_>) -> Option<ShadowView> {
        if !self.has_shadow() {
            return None;
        }
        let shadow = &self.uniforms.shadow;
        Some(ShadowView {
            cull: pack_uniforms::shadow_culling(state.frame, shadow),
            light: pack_uniforms::shadow_light(state.frame, shadow),
            distance: (shadow.render_mul > 0.0).then_some(shadow.distance * shadow.render_mul),
            unculled: match self.shadow_culling {
                horizon_shaders::ShadowCulling::On => None,
                horizon_shaders::ShadowCulling::Off => Some(f32::INFINITY),
                horizon_shaders::ShadowCulling::Reversed => Some(shadow.voxel_distance),
            },
            every_face: true,
            view_casters: true,
            depth_planes: false,
        })
    }

    fn tune_prepass(&mut self, key: Key, now: std::time::Instant) -> Option<u32> {
        let ready = [&self.terrain, &self.terrain_cutout]
            .into_iter()
            .flatten()
            .any(|pass| pass.depth_prepass_pipelines().is_some());
        let tune = self.prepass_tune.as_mut().filter(|_| ready)?;
        tune.frame(key, now)
    }

    fn prepass_sample(&mut self, mark: u32, ms: f32) {
        if let Some(tune) = &mut self.prepass_tune {
            tune.sample(mark, ms);
        }
    }

    /// The key is set as the shadow passes are recorded: a frame given up never ran them.
    fn forget_kept_shadow(&mut self) {
        self.shadow_cache.key = None;
        self.shadow_cleared = false;
    }
}
