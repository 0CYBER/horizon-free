//! Graphics device-loss recovery and backend fallback retries.

use super::*;

pub(super) const REPEATED_DEVICE_LOSS: &str = "the graphics device was lost again after recovery";

/// Retry the current API on the first loss. If the replacement loses it again
/// within a minute, let Linux Auto try the next API once, as at startup.
pub(super) fn alternate_after_loss(
    last: &mut Option<Instant>,
    retried: &mut Option<GraphicsApi>,
    now: Instant,
    lost: Option<GraphicsApi>,
    auto: bool,
    os: &str,
) -> Result<Option<GraphicsApi>> {
    use horizon_client::gfx::safe_start;
    if last
        .replace(now)
        .is_none_or(|at| now.duration_since(at) >= safe_start::HEALTHY_AFTER_RECOVERY)
    {
        *retried = lost.filter(|_| auto);
        return Ok(None);
    }
    if os == "linux"
        && auto
        && retried.take() == lost
        && let Some(next) = lost.and_then(|api| safe_start::fallback_api_for_hang(api, os))
    {
        return Ok(Some(next));
    }
    Err(REPEATED_DEVICE_LOSS.into())
}

/// Backoff delays between retries on the session's previous graphics backend
/// after a device loss (about 3.25 s total before falling back).
pub(super) const DEVICE_RECOVERY_RETRY_DELAYS: [Duration; 4] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_millis(1000),
    Duration::from_millis(1500),
];

/// Retry building a renderer on `preferred` (or `fallback` when `preferred` is
/// `None`) with `delays` between failures before falling back to `fallback`.
///
/// When `preferred` is `Some(p)`, `build_renderer`'s `device_search` can still
/// return a different backend (e.g. OpenGL) inside the same call; those
/// fallback renderers are dropped while retries remain so `p` gets its full
/// backoff window before accepting another backend.
pub(super) fn recover_renderer_with_retry<T, E, F, S, A>(
    preferred: Option<horizon_client::graphics::GraphicsApi>,
    fallback: horizon_client::graphics::GraphicsApi,
    delays: &[Duration],
    mut sleep: S,
    actual_api: A,
    mut try_build: F,
) -> std::result::Result<T, E>
where
    F: FnMut(horizon_client::graphics::GraphicsApi) -> std::result::Result<T, E>,
    S: FnMut(Duration),
    A: Fn(&T) -> Option<horizon_client::graphics::GraphicsApi>,
{
    let primary = preferred.unwrap_or(fallback);
    let total = delays.len() + 1;
    let mut last_err = None;
    for attempt in 0..total {
        if attempt > 0 {
            log::warn!(
                "Horizon: retrying {} after graphics device loss (attempt {}/{})",
                primary.name(),
                attempt + 1,
                total
            );
        }
        match try_build(primary) {
            Ok(renderer) => {
                let matches_preferred = preferred.is_none_or(|p| actual_api(&renderer) == Some(p));
                if matches_preferred {
                    return Ok(renderer);
                }
                if attempt + 1 == total && fallback == primary {
                    return Ok(renderer);
                }
                drop(renderer);
                if let Some(&delay) = delays.get(attempt) {
                    sleep(delay);
                }
            }
            Err(err) => {
                last_err = Some(err);
                if let Some(&delay) = delays.get(attempt) {
                    sleep(delay);
                }
            }
        }
    }
    if fallback != primary {
        log::warn!(
            "Horizon: {} did not recover; falling back to {}",
            primary.name(),
            fallback.name()
        );
        return try_build(fallback);
    }
    Err(last_err.expect("at least one attempt"))
}

impl Game<'_> {
    /// Rebuild GPU-owned state after the backend reports device loss.
    pub(super) fn recover_device(&mut self) -> Result<()> {
        if !self.renderer.as_ref().is_some_and(Renderer::device_lost) {
            return Ok(());
        }
        self.abort_export(Some("the graphics device was lost".into()));
        // Split-screen compositors and guests share the device; rebuilding one
        // renderer alone would leave the other windows using invalid resources.
        if self.options.paced_by_split {
            return Err("the graphics device was lost during split-screen play".into());
        }
        // Before anything that can fail or panic on the lost device: the next start finds it
        // unless this run proves healthy (`gfx::safe_start`).
        if owns_device_loss_marker(&self.options)
            && let Some(renderer) = &self.renderer
        {
            renderer.mark_device_lost(
                &Self::options_path().with_file_name(horizon_client::gfx::safe_start::MARKER),
                &mut self.safe_start_proof,
            );
        }
        let env_api = GraphicsApi::from_env();
        let fallback_api = self.settings.horizon.effective_api();
        let lost = self.renderer.as_ref().and_then(Renderer::graphics_api);
        let auto = fallback_api == GraphicsApi::Auto
            && env_api.is_none()
            && std::env::var_os("WGPU_BACKEND").is_none();
        let alternate = alternate_after_loss(
            &mut self.last_device_recovery,
            &mut self.retried_device_api,
            Instant::now(),
            lost,
            auto,
            std::env::consts::OS,
        )?;
        log::warn!("Horizon: rebuilding the renderer after graphics device loss");
        // Drop the old surface and device before opening another on this window.
        let mut old = self
            .renderer
            .take()
            .ok_or("no renderer for graphics recovery")?;
        // A GPU-culled frame may be what lost it: the renderers after this one don't
        // offer GPU culling, until Horizon restarts (`graphics::lose_gpu_culling`).
        if old.gpu_frame() {
            log::warn!(
                "Horizon: GPU culling off until the next start: the graphics device was lost in one of its frames"
            );
            horizon_client::graphics::lose_gpu_culling();
        }
        let (screenshot, screenshot_result) = (old.screenshot.take(), old.screenshot_result.take());
        let display = old.display_reading();
        drop(old);
        let texture_filtering = self.settings.file.int("textureFiltering");
        let max_anisotropy_bit = self.settings.file.int("maxAnisotropyBit");
        let picked_pack = shader_packs::picked_pack_shape(&self.settings);
        let build = |api| {
            build_renderer(
                self.render_target()
                    .ok_or("no target for graphics recovery")?,
                self.options.offscreen,
                &self.pack,
                &self.gui,
                None,
                None,
                api,
                self.settings.vsync,
                &self.settings.horizon,
                picked_pack,
                display,
                (texture_filtering, max_anisotropy_bit),
            )
        };
        let mut renderer = if let Some(api) = alternate {
            log::warn!(
                "Horizon: repeated graphics device loss on Auto, trying {}",
                api.label()
            );
            let renderer = build(api)?;
            // Without an OpenGL GPU, device search can offer Vulkan again or software.
            if renderer.graphics_api() != Some(api) {
                return Err(REPEATED_DEVICE_LOSS.into());
            }
            renderer
        } else {
            let env_api = env_api.filter(|&api| api != GraphicsApi::Auto);
            let preferred = lost.filter(|&prev| env_api.is_none_or(|env| env == prev));
            recover_renderer_with_retry(
                preferred,
                fallback_api,
                &DEVICE_RECOVERY_RETRY_DELAYS,
                std::thread::sleep,
                Renderer::graphics_api,
                build,
            )?
        };
        (renderer.screenshot, renderer.screenshot_result) = (screenshot, screenshot_result);
        self.dynamic_textures.on_device_lost();
        self.gui.atlas.dynamic_sprites.clear();
        self.adopt_renderer(renderer);
        self.safe_start_proof.recovered(Instant::now());
        log::info!("Horizon: graphics device recovered; rebuilding world meshes");
        Ok(())
    }
}
