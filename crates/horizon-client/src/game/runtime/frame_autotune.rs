//! Re-exported from `horizon_client_gameplay::frame_autotune`.
use super::options::FrameLimit;
use horizon_client::autotune::GpuCullingAuto;
use horizon_client::gfx::Renderer;
use horizon_client::graphics::Graphics;
use horizon_client::window::FrameContext;
pub(super) use horizon_client_gameplay::frame_autotune::{
    apply_world_post, observe, synced_refresh, world_scale,
};

pub(super) fn frame_activity(
    context: Option<FrameContext>,
    screen: super::Screen,
    terrain_loading: impl FnOnce() -> bool,
    loading_or_overlay: bool,
) -> (bool, bool) {
    horizon_client_gameplay::frame_autotune::frame_activity(
        context,
        screen == super::Screen::Playing,
        terrain_loading,
        loading_or_overlay,
    )
}

#[derive(Default)]
pub(super) struct SlowdownWatch(horizon_client_gameplay::frame_autotune::SlowdownWatch);

impl SlowdownWatch {
    pub(super) fn times_passes(&self) -> bool {
        self.0.times_passes()
    }

    pub(super) fn leave_world(&mut self) {
        self.0.leave_world();
    }

    pub(super) fn frame(
        &mut self,
        setup: (&Graphics, i32, &'static str, bool),
        r: &Renderer,
        auto: &GpuCullingAuto,
        limit: FrameLimit,
        refresh: Option<u32>,
        times: Option<(f32, f32)>,
    ) {
        self.0
            .frame(setup, r, auto, limit.value, &limit, refresh, times);
    }

    pub(super) fn mod_skipped(&mut self) {
        self.0.mod_skipped();
    }
}
