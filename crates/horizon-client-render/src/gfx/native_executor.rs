//! Horizon's own shader packs as the renderer's external pipeline (#14680): each frame point
//! and lifecycle callback of `ExternalPipeline` is the pack's method of the same name.

use super::external::{
    Capabilities, DisplacementPrepare, EntityLayers, ExternalPipeline, FrameStart, FrameState,
    Near, OpaqueCopy, Refused, ShadowDraws, ShadowView, SkyPass, TerrainLayers, TimingSetup,
    WorldOutput, WorldPost, WorldTargets,
};
use super::native_pack::{NativePack, install_kept};
use super::pack_timing::PassTiming;
use super::rt::scene::{RayScene, Traced};
use super::tune::Key;

impl ExternalPipeline for NativePack {
    fn capabilities(&self) -> Option<Capabilities> {
        Some(NativePack::capabilities(self))
    }

    fn sun_path_rotation(&self) -> f32 {
        self.sun_path_rotation
    }

    fn moon_angle(&self, frame: &super::Frame) -> f32 {
        self.frame.moon_angle(frame)
    }

    /// A rebuild of the pack that ran keeps its kept resources (`NativePack::carry`); else
    /// they go before this pack's are made (`install_kept`), which may find no room for them.
    fn take_over(
        &mut self,
        device: &wgpu::Device,
        old: Option<&mut dyn ExternalPipeline>,
        size: [u32; 2],
    ) -> Result<(), Refused> {
        let mut old = old.and_then(|o| (o as &mut dyn std::any::Any).downcast_mut::<NativePack>());
        if let Some(old) = old.as_deref_mut() {
            self.carry(old);
        }
        install_kept(device, Some(self), old, size)
            .map_err(|(why, old_runs)| Refused { why, old_runs })
    }

    fn retire(&mut self, device: &wgpu::Device) {
        // Nothing is made, so nothing is refused, whatever the size.
        let freed = install_kept(device, None, Some(self), [1, 1]);
        debug_assert!(freed.is_ok(), "{freed:?}");
    }

    /// The kept resources start over, the light sources with the new world's sections, and the
    /// next frame follows no last frame.
    fn world_cleared(&mut self) {
        self.frame.forget_last_frame();
        if let Some(epochs) = &mut self.frame.epochs {
            epochs.note(horizon_shader_api::kept::REASON_WORLD);
        }
        if let Some(lights) = &mut self.frame.ray_lights {
            lights.clear();
        }
        self.frame.block_light.clear();
        if let Some(grid) = &mut self.frame.block_grid {
            grid.clear();
        }
    }

    fn set_block_words(&mut self, words: super::block_grid::Words) {
        if let Some(grid) = &mut self.frame.block_grid {
            grid.set_words(words);
        }
    }

    fn reads_blocks(&self) -> bool {
        self.frame.block_grid.is_some()
    }

    fn feed_blocks(
        &mut self,
        queue: &wgpu::Queue,
        camera: glam::DVec3,
        chunks: &crate::chunk_map::ChunkMap,
        revision: (u64, u64),
    ) {
        if let Some(grid) = &mut self.frame.block_grid {
            grid.update(queue, camera, chunks, revision);
        }
    }

    fn reset_history(&mut self) {
        self.frame.reset_history();
        self.post.reset_history();
    }

    fn set_up_timing(&mut self, setup: TimingSetup<'_>) {
        NativePack::set_up_timing(self, setup);
    }

    fn timing_submitted(&mut self, queue: &wgpu::Queue) {
        NativePack::timing_submitted(self, queue);
    }

    fn timer(&mut self) -> Option<&mut Option<PassTiming>> {
        Some(&mut self.timing)
    }

    fn timing(&self) -> Option<&PassTiming> {
        self.timing.as_ref()
    }

    fn shadow_request(&self, state: &FrameState<'_>) -> Option<ShadowView> {
        NativePack::shadow_request(self, state.frame)
    }

    fn prepare_displacement(
        &mut self,
        prepare: DisplacementPrepare<'_, &mut dyn Iterator<Item = Near<'_>>>,
    ) {
        NativePack::prepare_displacement(self, prepare);
    }

    fn start_frame(&mut self, start: FrameStart<'_>) -> bool {
        NativePack::start_frame(self, start)
    }

    fn draw_shadow(&mut self, draws: ShadowDraws<'_>) {
        NativePack::draw_shadow(self, draws);
    }

    fn forget_kept_shadow(&mut self) {
        self.frame.shadow_map.forget();
    }

    fn before_world(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        scene: Option<&Traced<'_>>,
    ) {
        NativePack::before_world(self, device, encoder, scene);
    }

    fn draw_sky_pass(&mut self, sky: SkyPass<'_>) {
        NativePack::draw_sky_pass(self, sky);
    }

    fn prepare_world_targets(&mut self, world: WorldTargets<'_>) {
        NativePack::prepare_world_targets(self, world);
    }

    fn bind_scene(&mut self, device: &wgpu::Device, scene: Option<&RayScene>, camera: glam::DVec3) {
        NativePack::bind_scene(self, device, scene, camera);
    }

    fn tune_prepass(&mut self, key: Key, now: std::time::Instant) -> Option<u32> {
        let optional = (self.material.as_ref()).is_some_and(|m| m.pipelines.plain.is_some());
        optional.then(|| self.prepass.frame(key, now)).flatten()
    }

    fn prepass_sample(&mut self, mark: u32, ms: f32) {
        self.prepass.sample(mark, ms);
    }

    fn terrain_layers(&self) -> Option<TerrainLayers<'_>> {
        NativePack::terrain_layers(self)
    }

    fn entity_layers(&self) -> Option<EntityLayers<'_>> {
        NativePack::entity_layers(self)
    }

    fn replaces_end_sky(&self) -> bool {
        self.end_sky
    }

    fn draw_sky(&self, pass: &mut wgpu::RenderPass<'_>) -> bool {
        NativePack::draw_sky(self, pass)
    }

    fn draw_displaced(&self, pass: &mut wgpu::RenderPass<'_>, layers: TerrainLayers<'_>) {
        if let Some(grid) = self.displaced_grid(layers) {
            grid.draw(pass);
        }
    }

    fn reads_opaque(&self) -> bool {
        self.frame.reads_opaque
    }

    fn copy_opaque(&self, copy: OpaqueCopy<'_>) {
        self.frame.copy_world_opaque(copy);
    }

    fn draw_weather(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        weather: &super::weather::Weather,
        entities: &wgpu::BindGroup,
    ) -> bool {
        NativePack::draw_weather(self, pass, weather, entities)
    }

    fn run_post(&mut self, post: WorldPost<'_>) {
        NativePack::run_post(self, post);
    }

    fn taa_source(&self) -> Option<(wgpu::TextureView, wgpu::TextureView)> {
        NativePack::taa_source(self)
    }

    fn run_output(&mut self, output: WorldOutput<'_>) {
        NativePack::run_output(self, output);
    }
}
