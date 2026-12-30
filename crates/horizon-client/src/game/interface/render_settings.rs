//! The renderer and its settings: building it for the window, applying the video settings and a
//! shader pack's translucent layers, and the far terrain (LOD) distances.
use super::*;
use horizon_client::text::{self, Text};

#[derive(Default)]
pub(super) struct FrameAttempt<K = FrameKey>(Option<K>);

/// The frame the renderer would be made with (`Renderer::requested_frame`), the pick's path,
/// its outcome.
type FrameKey = (
    Option<horizon_client::gfx::FrameConfiguration>,
    PathBuf,
    Option<bool>,
);

impl<K: PartialEq> FrameAttempt<K> {
    // Remember attempts, including failures, until the requested configuration changes.
    fn changed(&mut self, key: K) -> bool {
        let changed = self.0.as_ref() != Some(&key);
        self.0 = Some(key);
        changed
    }
}

impl Game<'_> {
    /// The window (including a hidden one) or the size of the agent's virtual framebuffer.
    pub(super) fn render_target(&self) -> Option<horizon_client::gfx::RendererWindow<'static>> {
        if self.options.agent_rendered() {
            Some(horizon_client::gfx::RendererWindow::windowless(
                self.options.window_size,
            ))
        } else {
            self.window.clone().map(Into::into)
        }
    }

    pub(super) fn renderer_for<'a>(
        &self,
        window: impl Into<horizon_client::gfx::RendererWindow<'a>>,
        pack: &PackResources,
        gui: &UiResources,
    ) -> Result<Renderer> {
        build_renderer(
            window,
            self.options.offscreen,
            pack,
            gui,
            self.renderer.as_ref(),
            None,
            self.settings.horizon.effective_api(),
            self.settings.vsync,
            &self.settings.horizon,
            shader_packs::picked_pack_shape(&self.settings),
            self.renderer
                .as_ref()
                .map(|r| r.display_reading())
                .unwrap_or_default(),
            (
                self.settings.file.int("textureFiltering"),
                self.settings.file.int("maxAnisotropyBit"),
            ),
        )
    }
    /// The frame follows what draws the picture (docs/design/hdr-linear-light.md, "When it
    /// changes"): when HDR or the pick (unless refused) call for another frame than the
    /// renderer's, it is made again before this frame draws.
    pub(super) fn follow_frame(&mut self) {
        let split = self.options.paced_by_split || self.options.split_guest;
        // Split-screen's renderer isn't made again here, so the Anti-aliasing button offers
        // 4x MSAA there only where the renderer already has its pipelines.
        if let Some(r) = self.renderer.as_mut() {
            r.set_msaa_rebuildable(!split);
        }
        if split {
            return;
        }
        // 4x MSAA's pipelines come with a renderer made while it is on: switched on in one made
        // without them, the renderer is made again once.
        if self
            .renderer
            .as_mut()
            .is_some_and(Renderer::take_msaa_rebuild)
        {
            if let Err(e) = self.rebuild_renderer() {
                log::warn!("Horizon: the renderer for 4x MSAA could not be made: {e}");
            }
            return;
        }
        // OpenGL's terrain is made without emissive overlays until there are some.
        if self
            .renderer
            .as_mut()
            .is_some_and(Renderer::take_emissive_rebuild)
        {
            if let Err(e) = self.rebuild_renderer() {
                log::warn!("Horizon: the renderer for emissive overlays could not be made: {e}");
            }
            return;
        }
        let picked = shader_packs::picked_pack(&self.settings);
        if picked.is_empty() {
            self.native_shaders.forget_selection();
        }
        let (path, outcome) = shader_packs::pick_key(picked, || {
            let path = self.native_shaders.resolve_path(
                Self::shader_packs_dir,
                picked,
                shader_packs::dev_pack().is_some(),
            );
            let available = self.native_shaders.resolved_exists()
                && !self.native_shaders.switched_off()
                && path.file_name().is_none_or(|f| {
                    !shader_packs::active_pack(&f.to_string_lossy(), &self.settings.mods).is_empty()
                });
            let outcome = if available {
                native_shaders::outcome(&path)
            } else {
                Some(false)
            };
            (path, outcome)
        });
        // The renderer's offer can change while the game runs (Vulkan's formats follow desktop
        // HDR and the window's output), and the frame with it. The pick's shape is read as often
        // as `resolve_path` looks: reading it scans every pack.
        let request = if picked.is_empty() {
            shader_packs::PickedPack::default()
        } else {
            let settings = &self.settings;
            self.native_shaders
                .shape(outcome, || shader_packs::picked_pack_shape(settings))
        }
        .frame();
        let wanted = self
            .renderer
            .as_ref()
            .map(|r| r.requested_frame(&self.settings.horizon, request));
        if !self.frame_attempted.changed((wanted, path, outcome)) {
            return;
        }
        if self
            .renderer
            .as_ref()
            .is_none_or(|r| r.frame_follows(&self.settings.horizon, request))
        {
            return;
        }
        // A pack picked before this one makes room for the new renderer.
        self.follow_pick();
        if let Err(e) = self.rebuild_renderer() {
            log::warn!("Horizon: the renderer for the new frame could not be made: {e}");
        }
    }

    /// The renderer made again on the same device from the resources loaded, keeping the
    /// pipelines that come out the same and the world the old one holds (`Renderer::take_world`):
    /// only what draws in the frame is made again, and no section is meshed again.
    fn rebuild_renderer(&mut self) -> Result<()> {
        let Some(window) = self.render_target() else {
            return Ok(());
        };
        let started = std::time::Instant::now();
        if let Some(renderer) = &mut self.renderer {
            renderer.release_surface();
        }
        let mut renderer = match self.renderer_for(window, &self.pack, &self.gui) {
            Ok(renderer) => renderer,
            Err(error) => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.recreate_surface()?;
                }
                let refused = Text::tr("horizon.graphics.frame_refused", &[&error]);
                self.system_message(refused.with_color(text::RED));
                return Err(error);
            }
        };
        let mut world_kept = false;
        if let Some(old) = &mut self.renderer {
            renderer.resize(old.config.width, old.config.height);
            renderer.adopt_screenshot_work(old);
            world_kept = renderer.take_world(old);
        }
        self.adopt(renderer, world_kept);
        log::info!(
            "Horizon: the renderer was made again for the frame the settings call for in {} ms",
            started.elapsed().as_millis()
        );
        Ok(())
    }

    pub(super) fn apply_settings(&mut self) {
        self.bind_mod_mappings();
        // LocalPlayer.refreshChatAbilities: the chat shows what the Chat option allows.
        self.refresh_chat_abilities();
        let old_radius = self.streaming.radius;
        // The streaming sweep and LOD plan resize their views around resident terrain.
        // An empty dedicated-server level keeps no circle around `(0, 0)` (vanilla has
        // no spawn ticket): opening a parked portal dimension must not start generating
        // `render_distance` around `(0, 0)`.
        self.streaming.radius = if self.is_dedicated_server() {
            self.dedicated_streaming_radius()
        } else {
            self.streaming_render_distance(self.remote.as_ref().map(|remote| remote.view_distance))
        };
        // Measured on the effective radius, not on the setting: a server's view distance can cap
        // it, and then lowering the setting changes nothing that is resident (#19332).
        let render_distance_changed = old_radius != self.streaming.radius;
        // These settings change the mesh itself, so resident sections need rebuilding.
        let leaf_culling = self.effective_leaf_culling();
        let (s, st) = (&self.settings, &self.streaming);
        let greedy_meshing = s
            .horizon
            .greedy_meshing_effective(s.smooth_lighting, s.biome_blend);
        let prev_greedy = horizon_client_render::mesher::greedy_meshing();
        let reload = (
            s.biome_blend,
            s.smooth_lighting,
            s.cutout_leaves,
            s.better_grass_mode(),
            s.horizon.opaque_ice,
            leaf_culling,
            greedy_meshing,
            s.horizon.simple_distant_chunks,
            s.horizon.simple_distant_lighting,
        ) != (
            st.biome_blend,
            st.smooth_lighting,
            st.cutout_leaves,
            st.better_grass_mode,
            st.opaque_ice,
            st.leaf_culling,
            prev_greedy,
            st.distant_detail.from,
            st.distant_light.from,
        );
        self.streaming.biome_blend = self.settings.biome_blend;
        self.streaming.smooth_lighting = self.settings.smooth_lighting;
        self.streaming.cutout_leaves = self.settings.cutout_leaves;
        self.streaming.better_grass_mode = self.settings.better_grass_mode();
        self.streaming.opaque_ice = self.settings.horizon.opaque_ice;
        self.streaming.leaf_culling = leaf_culling;
        self.streaming.distant_detail.from = self.settings.horizon.simple_distant_chunks;
        self.streaming.distant_light.from = self.settings.horizon.simple_distant_lighting;
        if greedy_meshing != prev_greedy {
            horizon_client_render::mesher::set_greedy_meshing(greedy_meshing);
        }
        horizon_client_render::mesher::set_distant_merging(
            self.streaming.distant_detail.from > 0 || self.streaming.distant_light.from > 0,
        );
        if reload {
            self.all_sections_changed();
        }
        // A render distance that went down frees the peak view's sections and
        // meshes: ask every thread's heap to give the memory back now, and
        // again once the smaller view has settled (`update_world`, #19332).
        if render_distance_changed && self.settings.render_distance < old_radius {
            self.release_when_settled = true;
            // Armed afresh: only the unloads this shrink causes count (`update_world`).
            self.release_last_unload = None;
            horizon_threads::release_everywhere();
        }
        // A LOD distance that went down frees the peak far view's tiles the
        // same way: arm the settled release (`update_world` records the tile
        // removals as its unloads, #19332).
        let far = self.far_terrain_choice().0;
        if track_far_distance_shrink(
            &mut self.applied_far_distance,
            far,
            &mut self.release_when_settled,
            &mut self.release_last_unload,
        ) {
            horizon_threads::release_everywhere();
        }
        self.audio.master = self.settings.master_volume;
        self.audio
            .set_directional_audio(self.settings.directional_audio());
        if self.settings.sound_device != self.audio.device() {
            let _ = self.audio.set_device(&self.settings.sound_device);
        }
        self.apply_ui_settings();
    }

    /// The sprite layers a shader pack draws in the translucent pass: every section is meshed
    /// again when they change.
    pub(super) fn set_translucent_layers(&mut self, layers: Vec<bool>) {
        if *layers != *self.streaming.translucent_layers {
            self.streaming.translucent_layers = layers.into();
            self.all_sections_changed();
        }
    }

    /// LOD Distance and Far Detail Reduced as the player chose them, the
    /// distance no farther than a server sampling far terrain for us allows.
    pub(super) fn far_terrain_choice(&self) -> (u32, bool) {
        let g = &self.settings.horizon;
        let reduced = g.far_detail == horizon_client::graphics::FarDetail::Reduced;
        let distance = match self.server_far_terrain() {
            Some(offer) => g.lod_distance.min(offer.distance),
            None => g.lod_distance,
        };
        (distance, reduced)
    }

    /// The far terrain another machine's server samples for us
    /// (`lod_net`): a client of a dedicated server or of a LAN world, not of
    /// its own server thread, which hands its generator over directly.
    pub(super) fn server_far_terrain(&self) -> Option<horizon_client::lod_net::Offer> {
        if self.integrated.is_some() {
            return None;
        }
        self.remote.as_ref()?.far_terrain
    }

    /// LOD Distance as far terrain uses it.
    pub(super) fn lod_distance(&self) -> u32 {
        let (distance, _) = self.far_terrain_choice();
        distance.min(horizon_client::lod::MAX_CHUNKS)
    }

    /// Only enabled LOD worlds extend the renderer's range, never simulation.
    pub(super) fn terrain_distance(&self) -> i32 {
        if self.lod.is_some() {
            self.streaming.radius.max(self.lod_distance() as i32)
        } else {
            self.streaming.radius
        }
    }

    /// The client streams to its chosen distance within the server's one-chunk margin.
    pub(super) fn streaming_render_distance(&self, server_distance: Option<i32>) -> i32 {
        let distance = self.settings.render_distance;
        server_distance.map_or(distance, |server| {
            distance.min(server.saturating_add(1)).max(2)
        })
    }

    /// `Options.getEffectiveRenderDistance`: the render distance option, capped
    /// by the server's view distance once a login has reported one
    /// (`serverRenderDistance > 0`). What the border wall and the entity view
    /// scale follow; the streaming radius keeps its own one-chunk margin.
    pub(super) fn effective_render_distance(&self) -> i32 {
        effective_render_distance(
            self.settings.render_distance,
            self.remote
                .as_ref()
                .map_or(0, |remote| remote.view_distance),
        )
    }

    /// The renderer for the window, with the current block sprites, GUI
    /// atlas and world border texture.
    /// A new renderer's atlas holds only the pack's sprites: what was drawn into it at run time
    /// (skins, maps, the themed UI's glyphs and corners) has to be drawn again.
    pub(super) fn forget_atlas_slots(&mut self) {
        self.skin_slots.forget();
        self.maps.slots.forget();
        self.trim_slots.forget();
        self.map_patches.clear();
        self.text_patches.get_mut().clear();
        self.prepared_world_texts.borrow_mut().clear();
        self.kept_block_entities.get_mut().clear();
        horizon_client::title_edition::reset_live_uploads();
        horizon_client::ui_theme::reset_atlas();
    }

    pub(super) fn new_renderer<'a>(
        &self,
        window: impl Into<horizon_client::gfx::RendererWindow<'a>>,
    ) -> Result<Renderer> {
        self.renderer_for(window, &self.pack, &self.gui)
    }

    /// A renderer made again from the resources loaded takes over: what named the old one's
    /// atlas slots is forgotten, the world is meshed again, and the shader pack and the
    /// settings are applied again.
    pub(super) fn adopt_renderer(&mut self, renderer: Renderer) {
        self.adopt(renderer, false);
    }

    /// First launch only (`options.txt` was absent at startup): pick the safe
    /// initial preset for this machine's hardware tier. Called where startup
    /// installs the first renderer, before `apply_settings`, so the preset is
    /// the settings the session starts with; never from `adopt`, where a later
    /// renderer rebuild would overwrite choices the player already made. The
    /// pending flag is consumed here every time, override or not.
    pub(super) fn apply_first_launch_preset(&mut self) {
        if !crate::game::take_first_launch() || self.options.distance_override.is_some() {
            return;
        }
        if let Some(r) = self.renderer.as_ref() {
            horizon_client::graphics::apply_first_launch_tier(
                r.hardware_tier(),
                &mut self.settings,
            );
            self.settings.save(&Self::options_path());
        }
    }

    /// Bind a replacement renderer to the current world. A renderer that
    /// took the old one's sections already has the right column layout.
    pub(super) fn install_renderer(&mut self, mut renderer: Renderer, world_kept: bool) {
        if !world_kept {
            // A new renderer starts with the vanilla column.
            renderer.clear_sections(self.world.layout());
        }
        // And has no wall for the world border.
        self.border_renderer.invalidate();
        self.dynamic_textures
            .set_max_side(renderer.max_texture_side());
        self.renderer = Some(renderer);
    }

    /// `adopt_renderer`; with `world_kept`, a renderer that took the old one's sections and far
    /// tiles (`Renderer::take_world`): they and the meshes on their way stay.
    fn adopt(&mut self, renderer: Renderer, world_kept: bool) {
        self.install_renderer(renderer, world_kept);
        self.forget_atlas_slots();
        if !world_kept {
            self.clear_lod();
            self.pending_uploads.clear();
            let context = self.worker_context();
            self.streaming.reload_resources(&mut self.world, context);
        }
        self.native_shaders = native_shaders::NativeShaders::picking(&std::mem::take(
            &mut self.native_shaders.picked,
        ));
        self.apply_ui_settings();
    }

    /// `LevelExtractor.allChanged`: displayed sections and mesh work are
    /// discarded, then every loaded section is rebuilt.
    pub(super) fn all_sections_changed(&mut self) {
        self.clear_lod();
        self.streaming.free(self.pending_uploads.take_all());
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.clear_sections(self.world.layout());
        }
        self.streaming.reload_sections(&mut self.world);
    }
}

/// `Options.getEffectiveRenderDistance`: a reported server view distance caps
/// the option; until one arrives, the option stands.
fn effective_render_distance(option: i32, server: i32) -> i32 {
    if server > 0 {
        option.min(server)
    } else {
        option
    }
}

/// Tracks `applied_far_distance` across `apply_settings` calls and arms the
/// settled memory release when far distance decreases (#19332). Returns
/// `true` when the decrease armed a fresh release.
fn track_far_distance_shrink(
    applied_far_distance: &mut u32,
    far: u32,
    release_when_settled: &mut bool,
    release_last_unload: &mut Option<std::time::Instant>,
) -> bool {
    let shrank = far < *applied_far_distance;
    if shrank {
        *release_when_settled = true;
        // Armed afresh, as a render distance shrink is: a timestamp left from an
        // unfinished cycle would let the release run before the tile removals.
        *release_last_unload = None;
    }
    *applied_far_distance = far;
    shrank
}

#[cfg(test)]
mod tests {
    use super::{FrameAttempt, track_far_distance_shrink};
    use std::time::Instant;

    /// The server's view distance caps the option, and only a reported one
    /// does (`Options.getEffectiveRenderDistance`).
    #[test]
    fn the_effective_render_distance_is_vanillas() {
        assert_eq!(super::effective_render_distance(32, 8), 8);
        assert_eq!(super::effective_render_distance(8, 32), 8);
        assert_eq!(super::effective_render_distance(16, 0), 16);
        assert_eq!(super::effective_render_distance(16, -1), 16);
    }

    #[test]
    fn failed_frame_attempt_waits_for_a_policy_or_setting_change() {
        let mut attempts = FrameAttempt::default();
        let mut rebuilds = 0;
        // The requested frame stands for itself here: the 8-bit one, then the float one.
        for key in [
            ("8-bit", "p", None),
            ("8-bit", "p", None),
            // HDR output offered later, with HDR On: the frame is looked at again.
            ("float", "p", None),
            ("float", "p", Some(true)),
            ("float", "p", Some(true)),
            ("float", "p", Some(false)),
            ("float", "p", Some(false)),
            ("float", "q", None),
            ("8-bit", "q", None),
        ] {
            if attempts.changed(key) {
                // A replacement fails: no success is recorded, just the attempted key.
                rebuilds += 1;
            }
        }
        assert_eq!(rebuilds, 6);
    }

    /// A far-distance decrease arms the settled release and clears any stale
    /// unload timestamp from an unfinished cycle; increasing or keeping the
    /// same distance only updates `applied_far_distance` (#19332).
    #[test]
    fn far_distance_decrease_arms_settled_release_and_clears_stale_timestamp() {
        let stale = Instant::now();
        let mut applied_far = 0;
        let mut release_when_settled = false;
        let mut release_last_unload = Some(stale);

        // Growing from 0 -> 128 does not arm or touch an existing timestamp.
        assert!(!track_far_distance_shrink(
            &mut applied_far,
            128,
            &mut release_when_settled,
            &mut release_last_unload,
        ));
        assert_eq!(applied_far, 128);
        assert!(!release_when_settled);
        assert_eq!(release_last_unload, Some(stale));

        // Same distance is a no-op.
        assert!(!track_far_distance_shrink(
            &mut applied_far,
            128,
            &mut release_when_settled,
            &mut release_last_unload,
        ));
        assert!(!release_when_settled);
        assert_eq!(release_last_unload, Some(stale));

        // Shrinking 128 -> 32 arms afresh and clears the stale timestamp.
        assert!(track_far_distance_shrink(
            &mut applied_far,
            32,
            &mut release_when_settled,
            &mut release_last_unload,
        ));
        assert_eq!(applied_far, 32);
        assert!(release_when_settled);
        assert_eq!(release_last_unload, None);

        // Turning far terrain off (32 -> 0) also arms afresh and clears a timestamp.
        release_last_unload = Some(stale);
        assert!(track_far_distance_shrink(
            &mut applied_far,
            0,
            &mut release_when_settled,
            &mut release_last_unload,
        ));
        assert_eq!(applied_far, 0);
        assert!(release_when_settled);
        assert_eq!(release_last_unload, None);
    }
}
