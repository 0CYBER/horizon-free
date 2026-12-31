//! Resource pack selection bound to the game: the pack screen lists, and a
//! full resource reload after a change, while playing.
use super::{
    Game, PackResources, Resources, Screen, UiResources, build_renderer, prepare_renderer_textures,
};
use horizon_client::{
    assets::Assets,
    creative::Creative,
    datapack::DataPack,
    gfx::PreparedTextures,
    hud::HudAtlas,
    lang, pack_browser,
    pack_screen::{self, Compat, PackInfo, Source as PackSource},
    packs::{self, Pack, Position},
    streaming::WorkerContext,
    text::{Style, Text},
};
use mod_api::__private::game::*;
use mod_api::{__private::reload::ReloadFiles, FileToIdConverter, Identifier};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

/// Where overlay roots are built (beside options.txt).
pub fn cache_dir() -> PathBuf {
    std::env::current_dir()
        .unwrap_or_default()
        .join(".horizon-cache/resourcepacks")
}
pub fn packs_dir() -> PathBuf {
    std::env::current_dir()
        .unwrap_or_default()
        .join("resourcepacks")
}
/// `Blaze3D.openPath`: the desktop's handler on the folder (the default file manager).
pub fn open_folder(dir: &Path) {
    if let Err(e) = horizon_client::desktop::open_path(dir) {
        log::warn!("Horizon: could not open {}: {e}", dir.display());
    }
}
/// `Blaze3D.openUri`: the system browser on the link.
pub fn open_uri(uri: &str) {
    if let Err(error) = horizon_client::desktop::open_uri(uri) {
        log::warn!("Horizon: could not open URI {uri}: {error}");
    }
}
/// The resource root to load from: the selection and a server's packs, which go on top
/// (`Pack.Position.TOP`, fixed), laid over `base`. `base` is the mods' content root
/// ([`super::mods::content_root`] of `vanilla`), so mod resources sit below the player's packs
/// as in vanilla, and a pack change leaves the content root's cache alone (#12403). Built-in
/// packs are found in `vanilla`.
pub fn startup_root(
    vanilla: &Path,
    selected: &[String],
    server: &[Pack],
    mod_sources: &super::mods::ModsState,
) -> horizon_client::Result<horizon_assets::resource_source::ResourceRoot> {
    let mut all = packs::discover(vanilla, &packs_dir());
    all.extend(super::pack_finders::discover(
        mod_api::PackType::ClientResources,
        mod_sources,
    ));
    let mut enabled = packs::enabled(&all, selected);
    enabled.extend_from_slice(server);
    let base = super::mods::content_root(vanilla, mod_sources)?;
    compose_root(base, &enabled)
}

fn compose_root(
    base: horizon_assets::resource_source::ResourceRoot,
    enabled: &[Pack],
) -> horizon_client::Result<horizon_assets::resource_source::ResourceRoot> {
    let (source, support) = packs::resources_with_leaf_overrides(base.source().clone(), enabled)?;
    Ok(horizon_assets::resource_source::ResourceRoot::new(
        base.prepared().to_path_buf(),
        cache_dir(),
        source,
    )
    .with_data(base.data().clone(), base.data_changes().clone())
    .with_leaf_culling(support))
}
fn info(p: &Pack) -> PackInfo {
    if let Some(info) = &p.selection {
        return info.clone();
    }
    let built_in = !p.id.starts_with("file/");
    PackInfo {
        id: p.id.clone(),
        title: p.title.clone(),
        description: p.raw_description.clone(),
        description_style: p.description_style.clone(),
        source: if built_in {
            PackSource::BuiltIn
        } else {
            PackSource::Default
        },
        compat: p.compatibility,
        icon: p.icon_png().as_deref().and_then(pack_screen::load_icon),
        required: false,
        position: Position::Top,
        fixed: false,
        hidden: false,
    }
}
/// A pack from `DownloadedPackSource.loadRequestedPacks`: fixed at the top of
/// the selected list (`DOWNLOADED_PACK_SELECTION`), labelled as a server pack
/// (or a world's own pack when its id is the local-world uuid).
fn downloaded_info(p: &Pack) -> PackInfo {
    // `WorldOpenFlows.WORLD_PACK_ID` as hex in `server/{uuid}/…`.
    const WORLD: &str = "server/640a6a92b6cb48a0b391831586500359/";
    let world = p.id.starts_with(WORLD);
    PackInfo {
        id: p.id.clone(),
        title: p.title.clone(),
        description: p.raw_description.clone(),
        description_style: p.description_style.clone(),
        source: if world {
            PackSource::World
        } else {
            PackSource::Server
        },
        compat: p.compatibility,
        icon: p.icon_png().as_deref().and_then(pack_screen::load_icon),
        required: true,
        position: Position::Top,
        fixed: true,
        hidden: false,
    }
}
/// The vanilla pack: required, at the bottom (`BuiltInPackSource`), with the
/// client JAR's `pack.png` that the prepared resources hold.
fn vanilla_info(vanilla: &Path) -> PackInfo {
    PackInfo {
        id: "vanilla".into(),
        title: Text::translate("resourcePack.vanilla.name", &[]),
        description: Text::translate("resourcePack.vanilla.description", &[]),
        description_style: Style::default(),
        source: PackSource::BuiltIn,
        compat: Compat::Compatible,
        icon: std::fs::read(vanilla.join("pack.png"))
            .ok()
            .as_deref()
            .and_then(pack_screen::load_icon),
        required: true,
        position: Position::Bottom,
        fixed: false,
        hidden: false,
    }
}
/// Packs the Resource Packs screen lists: folder and built-in packs, then any
/// active downloaded server (or world) packs, then vanilla.
pub(super) fn pack_infos(vanilla: &Path, server: &[Pack], additional: &[Pack]) -> Vec<PackInfo> {
    let mut infos: Vec<PackInfo> = packs::discover(vanilla, &packs_dir())
        .iter()
        .map(info)
        .collect();
    infos.extend(additional.iter().map(info));
    infos.extend(server.iter().map(downloaded_info));
    infos.push(vanilla_info(vanilla));
    infos
}
/// The folder packs' Polytone config entries (#11486), by pack id, for those that have some:
/// what the Pack Options page edits.
pub(super) fn pack_configs(vanilla: &Path) -> std::collections::BTreeMap<String, packs::Configs> {
    packs::discover(vanilla, &packs_dir())
        .into_iter()
        .filter(|p| !p.polytone_configs.entries().is_empty())
        .map(|p| (p.id, p.polytone_configs))
        .collect()
}

/// The confirmation's callback, shared by the startup menu and in-game options.
pub(super) fn import_resource_packs(
    ui: &mut horizon_client::options_ui::OptionsUi,
    vanilla: &Path,
    server: &[Pack],
    paths: &[PathBuf],
    additional: &[Pack],
) {
    let outcome = packs::import_dropped(paths, &packs_dir(), &packs::DirectoryValidator::game());
    // `onFilesDrop` reloads only when it copied something.
    if outcome.copied {
        ui.update_pack_infos(pack_infos(vanilla, server, additional));
        ui.pack_configs = pack_configs(vanilla);
    }
    ui.show_drop_outcome(&outcome);
}
/// The player changed Pack Options: `chosen` replaces their choices for `entries`, kept in
/// `polytone-configs.json`.
pub(super) fn save_pack_options(
    entries: &[String],
    chosen: std::collections::BTreeMap<String, packs::ConfigValue>,
) {
    let mut all = packs::polytone_choices();
    all.retain(|id, _| !entries.contains(id));
    all.extend(chosen);
    if let Err(e) = packs::save_polytone_choices(&packs::polytone_choices_file(), &all) {
        log::warn!("could not save the pack options: {e}");
    }
    packs::set_polytone_choices(all);
}
impl Game<'_> {
    pub(super) fn drop_pack_file(&mut self, path: &Path) {
        // `MouseHandler.onDrop` logs the input with the framerate tracker, so
        // a drop resets the inactivity limit like any other input.
        self.last_input = std::time::Instant::now();
        let size = self.gui_size();
        // `Screen.onFilesDrop` does nothing but on a pack screen.
        if self.screen == super::Screen::Options {
            self.ui
                .options
                .drop_pack(path.to_path_buf(), &self.gui.atlas, size);
        }
    }
    pub(super) fn resource_pack_infos(&mut self) -> Vec<PackInfo> {
        let additional = self.discover_mod_packs(mod_api::PackType::ClientResources);
        pack_infos(&self.vanilla_root(), &self.server_packs.active, &additional)
    }
    pub(super) fn vanilla_root(&self) -> PathBuf {
        if self.ui.vanilla_root.as_os_str().is_empty() {
            self.options.resources.clone()
        } else {
            self.ui.vanilla_root.clone()
        }
    }
    /// Whether all active packs preserve vanilla's block models. The server
    /// overlay sits above the local selection and must be included too.
    pub(super) fn model_packs_are_vanilla(&self) -> bool {
        self.settings.horizon.vanilla_models_with_server_packs(
            self.settings.resource_packs.iter().map(String::as_str),
            self.server_packs.active.iter().map(|pack| pack.id.as_str()),
        )
    }
    /// The leaf mode that is safe for the current local and server packs.
    pub(super) fn effective_leaf_culling(&self) -> horizon_client::graphics::LeafCullingMode {
        self.settings
            .horizon
            .leaf_culling_effective(self.pack.packs_override_leaves)
    }
    /// The packs the pack screen offers and the current selection
    /// (`PackSelectionScreen` makes its `PackSelectionModel` from them).
    pub(super) fn refresh_pack_lists(&mut self) {
        let infos = self.resource_pack_infos();
        let configs = pack_configs(&self.vanilla_root());
        let browsing = self.settings.extras.pack_browser;
        let o = &mut self.ui.options;
        o.pack_browser = browsing;
        o.pack_infos = infos;
        o.pack_configs = configs;
        o.pack_selection = self.settings.resource_packs.clone();
        o.pack_screen = None;
    }
    /// `Minecraft.reloadResourcePacks`: rebuild the overlay and reload every
    /// client resource from it, as vanilla's reload listeners do: block
    /// models and sprites (every section is meshed again,
    /// `LevelRenderer.allChanged`), the shared atlas (GUI, item, entity,
    /// particle and font textures), item models, sounds, languages, GUI
    /// metadata and the cloud and world border textures. The loading runs on
    /// a worker under the progress overlay (`LoadingOverlay` over
    /// `ReloadableResourceManager.createReload`'s background executor), so
    /// the window keeps drawing; `drive_pack_reload` applies it.
    /// Horizon's pack browser: what its worker finished since the last
    /// frame. A pack that landed becomes an entry in the available list.
    pub(super) fn drive_pack_browser(&mut self) {
        let Some(screen) = &mut self.ui.options.pack_screen else {
            return;
        };
        let Some(browser) = &mut screen.browser else {
            return;
        };
        let Some(message) = browser.poll() else {
            return;
        };
        if let pack_browser::Message::Results(_) = &message {
            // The rows draw their icons as they land.
            browser.fetch_icons();
        }
        if let pack_browser::Message::Icon(id, png) = &message {
            let key = pack_screen::icon_texture(id);
            if let Some(icon) = pack_screen::load_fetched_icon(png) {
                // Tracked, so closing the browser frees it again.
                screen.keep_browser_icon(key, icon);
            }
            return;
        }
        if let pack_browser::Message::Downloaded(name) = message {
            log::info!("Horizon: added the resource pack {name}");
            // Rebuilding the screen would shut the list; keep it and only
            // refresh what the lists read.
            let selection = self.settings.resource_packs.clone();
            let infos = self.resource_pack_infos();
            self.ui.options.pack_infos = infos;
            self.ui.options.pack_configs = pack_configs(&self.vanilla_root());
            self.ui.options.pack_selection = selection;
            self.ui.options.pack_screen = None;
        }
    }
    pub(super) fn reload_packs(&mut self) {
        // Pack reload updates tail-owned mob metadata. Keep menus responsive
        // until those resources exist, then apply the latest selection once.
        // A reload already under its overlay finishes first (vanilla's
        // `pendingReload`, which `runTick` starts once the overlay is gone).
        if reload_waits(self.rest_loader.is_some(), self.pack_reload.is_some()) {
            self.pending_pack_reload = true;
            return;
        }
        if let Err(e) = self.spawn_pack_reload(ReloadKind::Selection) {
            self.selection_reload_failed(&format!("could not start the pack reload: {e}"));
        }
    }
    /// `reloadResourcePacks`' failure (`Minecraft.rollbackResourcePacks`): with
    /// a pack selected, all selected packs are dropped and the reload runs
    /// again, with the load-failure toast; with none left to drop, the pack
    /// screen again, with the error.
    fn selection_reload_failed(&mut self, error: &str) {
        log::warn!("Horizon: resource reload failed: {error}");
        let mut all = packs::discover(&self.vanilla_root(), &packs_dir());
        all.extend(self.discover_mod_packs(mod_api::PackType::ClientResources));
        if packs::able_to_clear_any_pack(&all, &self.settings.resource_packs) {
            // clearResourcePacksOnError.
            log::info!("Caught error loading resourcepacks, removing all selected resourcepacks");
            // The High Contrast option follows the list (render::Settings::
            // set_resource_packs): a cleared selection turns it off too.
            self.settings.set_resource_packs(Vec::new());
            self.settings.save(&Self::options_path());
            if self.spawn_pack_reload(ReloadKind::Selection).is_ok() {
                // addResourcePackLoadFailToast(null), SystemToast.addOrUpdate.
                let title = horizon_client::text::Text::translate("resourcePack.load_fail", &[]);
                match &mut self.server_packs.load_fail {
                    Some(toast) => toast.reset(title, None),
                    None => {
                        self.server_packs.load_fail = self.add_system_toast(
                            horizon_client::toasts::SystemToast::new(title, None),
                        );
                    }
                }
                return;
            }
        }
        if self.screen != super::Screen::Options {
            self.open_options_at(
                self.title.is_some(),
                horizon_client::options_ui::Page::Packs,
            );
        }
        self.ui.options.resource_error = Some(error.to_string());
    }
    /// A queued selection also reserves the loader. Shader changes and overlay
    /// previews must wait even before the worker starts.
    pub(in crate::game) fn pack_reload_busy(&self) -> bool {
        self.pending_pack_reload || self.pack_reload.is_some()
    }

    /// Hide policy and replacement vertices belong to one reload. A skipped frame
    /// may have left the draw batch unconsumed when a recovery reload takes over.
    fn reset_reload_overlay(&mut self) {
        self.reload_overlay_hidden = false;
        self.reload_overlay_v2_policy = None;
        self.reload_overlay_draw = None;
    }

    /// Stages the selection with the server's active packs on top on a
    /// worker (`createReload`'s background executor); the frame draws its
    /// progress meanwhile, and the overlay takes no input (`LoadingOverlay`),
    /// so what is held is released (`KeyMapping.releaseAll`).
    pub(super) fn spawn_pack_reload(&mut self, kind: ReloadKind) -> std::io::Result<()> {
        // A fresh reload shows its overlay until a frame's `reload_overlay`
        // listener hides it.
        self.reset_reload_overlay();
        self.keys.clear();
        self.physical_keys.clear();
        self.left = false;
        self.right = false;
        let vanilla = self.vanilla_root();
        if self.ui.vanilla_root.as_os_str().is_empty() {
            self.ui.vanilla_root = vanilla.clone();
        }
        let enabled = self.applied_mods();
        self.mods.startup_packages = None;
        // Only content-only packages are selectable on reload. Keep code packages' validated
        // startup manifests: changing their content must not install code or registries live.
        let content = horizon_mod_package::selection::content_packages(
            &Self::game_dir(),
            &enabled,
            &self.mods.dev,
        )
        .filter(|p| {
            p.package.manifest.wasm.is_none()
                && !self
                    .mods
                    .native
                    .built()
                    .iter()
                    .any(|built| built.id == p.package.manifest.id)
        });
        let code = self
            .mods
            .selected
            .iter()
            .filter(|p| p.package.manifest.wasm.is_some())
            .cloned();
        self.mods.selected = content.chain(code).collect();
        self.mods.refused = Default::default();
        let mod_sources = self.mods.clone();
        let (selected, server) = (
            self.settings.resource_packs.clone(),
            self.server_packs.active.clone(),
        );
        let (assets, res, context) = (
            self.pack.assets.clone(),
            self.res.clone(),
            self.pack.context.clone(),
        );
        let (unicode, japanese) = (self.settings.force_unicode, self.settings.japanese_glyphs);
        // Resource staging runs on a worker, whose hook TLS starts at the host seat. Carry the
        // requesting game's seat explicitly so its per-seat LabPBR maps are read.
        let seat = horizon_hooks::seat();
        // The reload's mod listeners register here, on the thread that owns
        // the game, before the staging worker starts: each listener keeps its
        // registering mod for crash attribution.
        let client_listeners = self.register_client_reload_listeners();
        let runtime_sprites = super::client_reload::collect_runtime_sprites();
        let texture_atlases = super::client_reload::collect_texture_atlases();
        super::mods::register_fluid_models(self.options.execution_role);
        let staging = self.server_packs.staging.clone();
        let stage = move |progress: &crate::game::Progress| {
            let _one_at_a_time = staging.lock().unwrap_or_else(|e| e.into_inner());
            horizon_hooks::engine::set_seat(seat);
            stage_pack(
                &vanilla,
                &selected,
                &server,
                &mod_sources,
                client_listeners,
                &runtime_sprites,
                &texture_atlases,
                &assets,
                &res,
                &context,
                unicode,
                japanese,
                progress,
            )
            .map_err(|e| e.to_string())
        };
        #[cfg(test)]
        let stage = mod_api::testing::inherit_mods(stage);
        let spec = self.reload_transition_spec();
        let pack_reload = match self.shader_reload_overlay.take() {
            Some(mut active) if !active.is_finished() => {
                active.continue_with_spec(spec);
                PackReload::spawn_with_overlay(kind, active, stage)?
            }
            _ => PackReload::spawn(kind, spec, stage)?,
        };
        self.pack_reload = Some(pack_reload);
        Ok(())
    }
    /// Whether the resource reload overlay (`LoadingOverlay`) is currently showing:
    /// a reload is in flight and no mod hid it in `reload_overlay` or replaced it
    /// with a non-opaque, non-blocking `reload_overlay_v2` overlay.
    pub(in crate::game) fn reload_overlay_visible(&self) -> bool {
        self.pack_reload.is_some() && !self.reload_overlay_hidden
    }
    /// Whether the overlay covers the frame and takes input: a reload is in
    /// flight and `reload_overlay` was not cancelled on its last frame, or a
    /// `reload_overlay_v2` replacement requested `block_input`.
    pub(in crate::game) fn reload_overlay_shown(&self) -> bool {
        if self.pack_reload.is_some() {
            return match self.reload_overlay_v2_policy {
                Some(rep) => rep.block_input,
                None => !self.reload_overlay_hidden,
            };
        }
        self.shader_reload_overlay.is_some()
            && self
                .reload_overlay_v2_policy
                .is_some_and(|rep| rep.block_input)
    }
    /// The active [`TransitionSpec`] configured by the player (always static vanilla
    /// when `horizon-extras` is disabled).
    pub(in crate::game) fn reload_transition_spec(
        &self,
    ) -> horizon_client::level_loading::TransitionSpec {
        #[cfg(feature = "horizon-extras")]
        let animated = self.settings.extras.reload_animation;
        #[cfg(not(feature = "horizon-extras"))]
        let animated = false;
        if animated {
            horizon_client::level_loading::TransitionSpec::default_animated()
        } else {
            horizon_client::level_loading::TransitionSpec::static_vanilla()
        }
    }
    /// `LoadingOverlay.tick` once the reload is done: the staged pack is
    /// applied on the render thread, and its outcome goes to whoever asked
    /// (`reloadResourcePacks`' callback, or `PackReloadConfig.Callbacks`).
    pub(super) fn drive_pack_reload(&mut self) {
        let Some(reload) = &mut self.pack_reload else {
            return;
        };
        let now = Instant::now();
        if let Some(since) = reload.waiting_for_shaders {
            let timed_out = now.duration_since(since) >= std::time::Duration::from_secs(15);
            let left_world = self.title.is_some() || self.player.is_none();
            let still_loading = self
                .renderer
                .as_ref()
                .is_some_and(|r| r.shader_pack_loading());
            if still_loading && !left_world && !timed_out {
                return;
            }
            if timed_out && still_loading && !left_world {
                self.native_shaders.overlay_timed_out = true;
            }
            reload.waiting_for_shaders = None;
            reload.overlay.finish(now);
            return;
        }
        let complete = match self.reload_overlay_v2_policy {
            Some(rep) => v2_overlay_complete(&reload.overlay, now, rep),
            None => reload.overlay.complete(now),
        };
        if complete {
            self.pack_reload = None;
            self.reset_reload_overlay();
            return;
        }
        // A headless client has no overlay to wait for; a v2 listener drives its own hold/exit.
        let frame_time =
            (self.renderer.is_some() && self.reload_overlay_v2_policy.is_none()).then_some(now);
        let Some((kind, staged)) = reload.finished(frame_time) else {
            return;
        };
        let applied = self.pack_reload.take().unwrap();
        let was_hidden = self.reload_overlay_hidden;
        let was_v2 = self.reload_overlay_v2_policy;
        self.reset_reload_overlay();
        let result =
            staged.and_then(|staged| self.apply_staged_pack(staged).map_err(|e| e.to_string()));
        match kind {
            ReloadKind::Selection => {
                self.mods_reloaded(result.is_ok());
                if let Err(e) = result {
                    self.selection_reload_failed(&e);
                }
            }
            ReloadKind::Server => {
                if let Err(e) = &result {
                    log::warn!("Horizon: server resource pack reload failed: {e}");
                }
                self.finish_pack_reload(result.is_ok());
            }
        }
        // Both failure paths may have installed a recovery reload instead.
        if self.renderer.is_some() && self.pack_reload.is_none() {
            self.reload_overlay_hidden = was_hidden;
            self.reload_overlay_v2_policy = was_v2;
            self.pack_reload = Some(applied);
            // Start any pending shader rebuild immediately after swapping the renderer,
            // before checking `shader_pack_loading()`, so the overlay stays solidly held
            // until the shader pack finishes compiling and terrain can re-mesh.
            if self.title.is_none() && self.player.is_some() {
                self.tick_shader_pack_loading();
            }
            let shaders_loading = self
                .renderer
                .as_ref()
                .is_some_and(|r| r.shader_pack_loading());
            if let Some(reload) = &mut self.pack_reload {
                if shaders_loading {
                    reload.waiting_for_shaders = Some(Instant::now());
                } else {
                    reload.overlay.finish(Instant::now());
                }
            }
        }
    }
    /// The reload in progress is no longer wanted: its worker ends unheard, the overlay fades.
    pub(super) fn give_up_pack_reload(&mut self) {
        if let Some(reload) = &mut self.pack_reload {
            reload.handle = None;
            reload.overlay.finish(Instant::now());
        }
    }
    /// A pack reload still up, for a test: its worker is done at once and
    /// nothing applies it, so the `LoadingOverlay` simply stays up.
    #[cfg(test)]
    pub(in crate::game) fn test_pack_reload(&mut self) {
        self.pack_reload = Some(
            PackReload::spawn(
                ReloadKind::Selection,
                horizon_client::level_loading::TransitionSpec::static_vanilla(),
                |_| Err("staged".into()),
            )
            .unwrap(),
        );
    }
    /// The render-thread half: the renderer on the new pack's textures, then
    /// the swap (`ReloadInstance`'s application listeners).
    pub(super) fn apply_staged_pack(&mut self, staged: StagedPack) -> horizon_client::Result<()> {
        let StagedPack {
            root,
            root_feature_flags,
            client_applies,
            creative,
            gui,
            pack,
            textures,
            cem,
            block_entity_shapes,
            waypoint_styles,
            armor_stand_assets,
            frame_models,
            sounds,
            ui_metadata,
            language,
        } = staged;
        let loop_context = self.prepare_loop_context(&root)?;
        let standalone_geometry =
            super::native_block_entity_draw::StandaloneGeometry::new(&pack, &gui);
        // Keep the working GPU resources, and hand its window surface over.
        if let Some(renderer) = &mut self.renderer {
            renderer.release_surface();
        }
        let renderer = match self
            .render_target()
            .map(|window| {
                build_renderer(
                    window,
                    self.options.offscreen,
                    &pack,
                    &gui,
                    self.renderer.as_ref(),
                    Some(textures),
                    self.settings.horizon.effective_api(),
                    self.settings.vsync,
                    &self.settings.horizon,
                    super::shader_packs::picked_pack_shape(&self.settings),
                    self.renderer
                        .as_ref()
                        .map(|r| r.display_reading())
                        .unwrap_or_default(),
                    (
                        self.settings.file.int("textureFiltering"),
                        self.settings.file.int("maxAnisotropyBit"),
                    ),
                )
            })
            .transpose()
        {
            Ok(renderer) => renderer,
            Err(error) => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.recreate_surface().map_err(|restore| {
                        format!(
                            "{error}; could not restore the previous rendering surface: {restore}"
                        )
                    })?;
                }
                return Err(error);
            }
        };
        // Everything loaded: switch over.
        [
            self.frame_model,
            self.glow_frame_model,
            self.map_frame_model,
            self.glow_map_frame_model,
        ] = frame_models;
        self.waypoint_styles = waypoint_styles;
        self.armor_stand_assets.apply_resources(armor_stand_assets);
        self.random_tick_sections.clear();
        self.portals.level.invalidate_sections();
        self.tick_scratch.sensing_sections.clear();
        self.tick_scratch.dripleaf_sections.clear();
        self.end.gateway_sections.clear();
        self.forget_stand_rests();
        // Each level keeps its own portal answers: the parked ones are stale too.
        for level in self.levels.parked.values_mut() {
            level.portals.invalidate_sections();
        }
        self.options.resources = root.clone();
        self.mods.root_feature_flags = root_feature_flags;
        self.falling_vertices.get_mut().clear();
        self.pack = pack;
        if let Some(remote) = &mut self.remote
            && let Some(env) = &mut remote.level_environment
        {
            env.reload_packs(&remote.level, self.pack.environment_of(&remote.level));
        }
        self.settings.leaf_culling_support = Some(self.pack.leaf_culling.clone());
        let skip = self
            .settings
            .extras
            .skip_modded_splashes_if_vanilla_modified;
        let dynamic_sprites = std::mem::take(&mut self.gui.atlas.dynamic_sprites);
        self.gui = gui.with_splashes(&self.pack.source, &self.vanilla_root(), skip);
        self.gui.atlas.dynamic_sprites = dynamic_sprites;
        self.standalone_geometry = standalone_geometry;
        self.instance_groups.borrow_mut().clear();
        self.forget_atlas_slots();
        self.skin_downloads
            .borrow_mut()
            .set_resource_root(self.pack.source.clone());
        // A kept scene names the old atlas's sprites and the old registry's states.
        self.live_scenes.get_mut().clear();
        self.scene_world_cache.get_mut().clear();
        self.mod_view_distances.take();
        self.mod_block_draws.take();
        // The atlas's sprites moved: the particle engine re-reads every rect
        // and the packs' sprite sets, or every particle draws a stale region.
        self.particles.reload(
            &self.pack.source,
            &self.gui.atlas.sprites,
            &self.gui.atlas.translucent,
        );
        // Villager hats come from the pack's texture metadata (shared data, swapped in place).
        *self
            .res
            .mob_data()
            .villager_hats
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            horizon_client::mobs::villager_hats::VillagerHats::load(&self.pack.source);
        self.client_professions()?;
        *self
            .res
            .mob_data()
            .cem
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = cem;
        self.res
            .block_entity_render()
            .set_shapes(block_entity_shapes);
        // The random entity textures and emissive overlays the new atlas packs. A new scan is
        // a new generation:
        // every mob (every splitscreen player's too) chooses again on its next tick.
        *self
            .res
            .mob_data()
            .random_textures
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            std::mem::take(&mut self.gui.atlas.random_textures);
        *self
            .res
            .mob_data()
            .emissive
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = self.gui.atlas.emissive.clone();
        *self
            .res
            .mob_data()
            .blinks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            std::mem::take(&mut self.gui.atlas.blinks);
        horizon_client::ui::set_metadata(ui_metadata);
        // Read with the language in use when the reload started: one picked since then wins.
        let code = lang::code();
        lang::set(if language.code == code {
            language
        } else {
            lang::Language::load(&[&self.pack.source], &code)
        });
        // Book search terms and resolved result icons belong to these resources.
        self.recipe_ui.reset_screen();
        self.refresh_remote_language();
        self.audio.reload_with(&self.pack.source, sounds);
        self.clear_lod();
        // A pack that may replace leaf models falls back to `Off` before the
        // reload marks every section dirty.
        self.streaming.leaf_culling = self.effective_leaf_culling();
        let context = self.worker_context();
        self.streaming.reload_resources(&mut self.world, context);
        self.pending_uploads.clear();
        // New GPU textures: a renderer built from the reloaded resources; the
        // sections are uploaded again as they are meshed.
        if let Some(mut renderer) = renderer {
            // The old one's size: a splitscreen player's view is smaller than the window the new
            // one was sized from (it drew a window-sized frame into the view, cut off).
            if let Some(old) = &mut self.renderer {
                renderer.resize(old.config.width, old.config.height);
                // A capture accepted before the swap (the keyboard's globals
                // fire above the reload gate) must not die with the old
                // renderer: its queued request, running readback and
                // finished result move to the new one. A failed build
                // above returned with the old renderer keeping its work.
                renderer.adopt_screenshot_work(old);
            }
            self.install_renderer(renderer, false);
            self.apply_ui_settings();
        }
        // Horizon's own shader pack is built again: its sprite tags name the old atlas's
        // layers, and a new renderer runs no pack.
        self.native_shaders = super::native_shaders::NativeShaders::picking(&std::mem::take(
            &mut self.native_shaders.picked,
        ));
        self.ui.chat.rescale(&self.gui.atlas);
        // Publish the catalog only after the rest of the new resources won the swap.
        self.creative_screen
            .replace_catalog(creative, &self.pack.names);
        super::client_reload::apply_client_reload(&self.mod_phase, client_applies);
        self.install_loop_context(loop_context);
        if self.screen == Screen::Creative {
            self.refresh_creative_tabs();
        } else {
            self.refresh_creative_catalog();
        }
        self.resolve_entity_renderers();
        super::native_special_renderers::reload();
        self.texture_atlases_stitched();
        self.native_model_baking_completed();
        self.native_client_resources_reloaded();
        Ok(())
    }
}

/// The CPU half of a pack reload (`PackReload` runs it on a worker;
/// `apply_staged_pack` does the GPU half and the swap): the overlay
/// root, the models and sprites, the menu bundle, the pack's tables and its
/// CPU mip chains.
pub(super) fn stage_pack(
    vanilla_root: &Path,
    selected: &[String],
    server: &[Pack],
    mod_sources: &super::mods::ModsState,
    client_listeners: mod_api::ClientListenerRegistry,
    runtime_sprites: &[mod_api::RuntimeSprite],
    texture_atlases: &[mod_api::TextureAtlasRegistration],
    assets: &Arc<Assets>,
    res: &Resources,
    context: &WorkerContext,
    force_unicode: bool,
    japanese: bool,
    progress: &super::Progress,
) -> horizon_client::Result<StagedPack> {
    let resource_root = startup_root(vanilla_root, selected, server, mod_sources)?;
    let resource_root = super::client_reload::stage_runtime_sprites(resource_root, runtime_sprites);
    let resource_root = super::client_reload::stage_texture_atlases(resource_root, texture_atlases);
    let root = resource_root.prepared().to_path_buf();
    let source = resource_root.source().clone();
    progress.set(1);
    // The mod listeners prepare against the merged root before the heavy
    // staging builds run: a listener that fails aborts the reload without the
    // renderer work, keeping every listener's previous assets.
    let client_applies = super::client_reload::stage_client_reload(
        &source,
        client_listeners,
        mod_api::__private::ModPhase::World,
    )
    .map_err(|e| e.to_string())?;
    // The world's models and sprites and the GUI atlas read the same root and nothing of
    // each other: about a second each, side by side.
    let mod_image = super::resource_tables::mod_image_slot();
    // The sound events, the GUI sprites' metadata and the language are read here too, not in
    // the frame that applies the reload (about 20 ms of it).
    let (render, atlas, panorama, (sounds, ui_metadata, language)) = std::thread::scope(|s| {
        let atlas = super::resource_load::named_scope(s, "pack-assets", || {
            HudAtlas::build_over_with_image(&source, &source, mod_image).map_err(|e| e.to_string())
        });
        let panorama = super::resource_load::named_scope(s, "pack-assets", || {
            horizon_client::gfx::panorama::Faces::load(&source, &source)
        });
        let small = super::resource_load::named_scope(s, "pack-assets", || {
            (
                horizon_client::sound_events::SoundRegistry::load(&source),
                horizon_client::ui::read_metadata(&source),
                lang::Language::load(&[&source], &lang::code()),
            )
        });
        (
            assets.reload(&resource_root),
            atlas.join(),
            panorama.join(),
            small
                .join()
                .unwrap_or_else(|p| std::panic::resume_unwind(p)),
        )
    });
    let render = Arc::new(render?);
    let mut atlas = atlas.unwrap_or_else(|p| std::panic::resume_unwind(p))?;
    atlas.font.uniform = force_unicode;
    atlas.font.japanese = japanese;
    let gui = UiResources {
        atlas,
        panorama: Arc::new(panorama.unwrap_or_else(|p| std::panic::resume_unwind(p))),
        // `Game::apply_staged_pack` fills it with the client's setting.
        splashes: Arc::from(""),
    };
    progress.set(2);
    let mut pack = PackResources::load(
        &resource_root,
        assets.clone(),
        render,
        res.facts(),
        context.biomes.clone(),
        context.light.clone(),
        &res.core.item_data,
    )?;
    pack.additional_data = super::pack_finders::data_packs(mod_sources).into();
    let textures = prepare_renderer_textures(&pack);
    let cem = Arc::new(horizon_client::mobs::cem::CemModels::load(
        &source,
        res.mob_types(),
    ));
    let block_entity_shapes = res.block_entity_render().shapes_for(&source);
    let waypoint_styles = horizon_client::locator_bar::WaypointStyles::load(&source);
    let armor_stand_assets = super::armor_stands::ArmorStandAssets::load(&source, None);
    let frame_models = super::frames::bake_frames(&source);
    let mut creative = Creative::load(&root)?;
    creative
        .set_pack_modifiers(horizon_client::pack_hooks::formats().creative_tab_modifiers(&root));
    progress.set(3);
    Ok(StagedPack {
        root,
        root_feature_flags: mod_sources.candidate_feature_flags(),
        client_applies,
        creative,
        gui,
        pack,
        textures,
        cem,
        block_entity_shapes,
        waypoint_styles,
        armor_stand_assets,
        frame_models,
        sounds,
        ui_metadata,
        language,
    })
}

/// Everything a pack reload builds on the CPU (`apply_staged_pack` finishes
/// it on the render thread).
pub(super) struct StagedPack {
    pub root: PathBuf,
    root_feature_flags: Option<Arc<[String]>>,
    pub waypoint_styles: horizon_client::locator_bar::WaypointStyles,
    pub armor_stand_assets: super::armor_stands::ArmorStandAssets,
    pub frame_models: [super::frames::FrameModel; 4],
    /// The mod reload listeners' prepared applies, run when the rest of the
    /// staged pack is published.
    pub client_applies: Vec<super::client_reload::PreparedClientReload>,
    pub creative: Creative,
    pub gui: UiResources,
    pub pack: PackResources,
    pub textures: PreparedTextures,
    /// The packs' custom entity models (OptiFine CEM).
    pub cem: Arc<horizon_client::mobs::cem::CemModels>,
    /// The block entities' models, the packs' custom entity models over vanilla's.
    pub block_entity_shapes: Arc<horizon_client::block_entity_render::BlockEntityShapes>,
    /// The root's sound events, GUI sprite metadata and current language.
    pub sounds: horizon_client::sound_events::SoundRegistry,
    pub ui_metadata: horizon_client::ui::UiMetadata,
    pub language: lang::Language,
}

/// The worker's named checkpoints. The in-game overlay draws only their fraction.
const RELOAD_LINES: [&str; 4] = [
    "Preparing resources",
    "Loading assets",
    "Loading pack tables",
    "Applying resources",
];
/// Whether a reload asked for now waits: for the world's resources, or for
/// the reload already under its overlay (`Minecraft.reloadResourcePacks`
/// hands back `pendingReload` while a `LoadingOverlay` is up).
fn reload_waits(world_loading: bool, in_flight: bool) -> bool {
    world_loading || in_flight
}
/// Whether a `reload_overlay_v2`-claimed overlay has finished and either released
/// `keep_alive` or hit [`mod_api::MAX_RELOAD_OVERLAY_KEEP_ALIVE_MS`].
pub(in crate::game) fn v2_overlay_complete(
    overlay: &horizon_client::level_loading::ReloadOverlay,
    now: Instant,
    rep: mod_api::ReloadOverlayReplacement,
) -> bool {
    overlay.is_finished()
        && (!rep.keep_alive
            || overlay.finishing_ms(now).unwrap_or(0.0)
                >= mod_api::MAX_RELOAD_OVERLAY_KEEP_ALIVE_MS as f32)
}

/// Whether a deferred shader swap may proceed while `reload_overlay_v2` claims the frame.
/// Opaque curtains satisfy the gate immediately; non-opaque replacements fall through after
/// a bounded 350 ms enter window so they never stall shader swaps indefinitely.
pub(in crate::game) fn shader_toggle_v2_ready(
    rep: mod_api::ReloadOverlayReplacement,
    elapsed_ms: f32,
) -> bool {
    rep.opaque || elapsed_ms >= 350.0
}

/// The `reload_overlay` stage for a staging checkpoint index: the worker's
/// `progress.set` calls walk `RELOAD_LINES` in this order.
fn reload_overlay_stage(index: u32) -> mod_api::ReloadOverlayStage {
    match index {
        0 => mod_api::ReloadOverlayStage::Preparing,
        1 => mod_api::ReloadOverlayStage::LoadingAssets,
        2 => mod_api::ReloadOverlayStage::LoadingTables,
        _ => mod_api::ReloadOverlayStage::Applying,
    }
}
/// Who asked for a pack reload: its outcome goes back there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReloadKind {
    /// The player's own selection (`Minecraft.reloadResourcePacks`).
    Selection,
    /// A server's packs (`DownloadedPackSource.startReload`).
    Server,
}
type StageResult = std::result::Result<StagedPack, String>;
/// A pack reload whose CPU half runs on a worker while `progress` feeds the
/// loading overlay; `Game::drive_pack_reload` applies it on the render thread.
pub(super) struct PackReload {
    pub(super) progress: super::Progress,
    kind: ReloadKind,
    handle: Option<std::thread::JoinHandle<StageResult>>,
    waiting_for_shaders: Option<Instant>,
    pub(super) overlay: horizon_client::level_loading::ReloadOverlay,
}
impl PackReload {
    /// Starts `stage` on its own thread and returns at once.
    fn spawn(
        kind: ReloadKind,
        spec: horizon_client::level_loading::TransitionSpec,
        stage: impl FnOnce(&super::Progress) -> StageResult + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::spawn_with_overlay(
            kind,
            horizon_client::level_loading::ReloadOverlay::with_spec(spec),
            stage,
        )
    }
    /// Starts `stage` on its own thread using an existing overlay (for continuous handoffs).
    fn spawn_with_overlay(
        kind: ReloadKind,
        overlay: horizon_client::level_loading::ReloadOverlay,
        stage: impl FnOnce(&super::Progress) -> StageResult + Send + 'static,
    ) -> std::io::Result<Self> {
        let progress = super::Progress::with(&RELOAD_LINES);
        let worker = progress.clone();
        let handle = horizon_guest_stack::builder()
            .name("pack-reload".into())
            .spawn(move || stage(&worker))?;
        Ok(Self {
            progress,
            kind,
            handle: Some(handle),
            waiting_for_shaders: None,
            overlay,
        })
    }
    pub(super) fn kind(&self) -> ReloadKind {
        self.kind
    }
    /// The overlay's checkpoint once: its line, fraction and stage describe one value,
    /// not three loads the staging worker may have moved between.
    pub(super) fn checkpoint(&self) -> (&'static str, f32, mod_api::ReloadOverlayStage) {
        let (stage, line, fraction) = self.progress.checkpoint();
        (line, fraction, reload_overlay_stage(stage))
    }
    /// Take the result once both the worker and the visible overlay are ready.
    fn finished(&mut self, frame_time: Option<Instant>) -> Option<(ReloadKind, StageResult)> {
        if !self.handle.as_ref()?.is_finished() {
            return None;
        }
        if let Some(now) = frame_time {
            let ready = if self.progress.fraction() >= 1.0 {
                self.overlay.ready_to_finish(now)
            } else {
                self.overlay.ready_to_finish_partial(now)
            };
            if !ready {
                return None;
            }
        }
        let staged = self
            .handle
            .take()?
            .join()
            .unwrap_or_else(|_| Err("the pack reload worker panicked".into()));
        Some((self.kind, staged))
    }
}

/// Reads one converter's directory from `packs`, later packs winning, and
/// collects the converted files: the shared read-and-log loop of both sides'
/// reloads. `top` is `"data"` or `"assets"`.
pub(super) fn reload_files(
    top: &str,
    packs: &[&DataPack],
    listener: &Identifier,
    converter: &FileToIdConverter,
) -> ReloadFiles {
    let mut selected = std::collections::BTreeMap::new();
    for pack in packs {
        // `FallbackResourceManager.listResources`: a pack's filter drops the
        // lower packs' files it matches.
        if top == "data"
            && let Some(filter) = pack.filter()
        {
            selected.retain(|_, (_, file): &mut (&DataPack, String)| !filter.hides_file(file));
        }
        for file in pack.list_under(top, &[converter.directory()]) {
            if let Some(id) = file
                .strip_prefix(&format!("{top}/"))
                .and_then(|path| converter.file_to_id(path))
            {
                selected.insert(id, (*pack, file));
            }
        }
    }
    let mut files = std::collections::BTreeMap::new();
    for (id, (pack, path)) in selected {
        // A file that vanishes or fails to read between listing and reading is one bad
        // entry, as vanilla's `scanDirectory` treats a parse failure: log it, skip it.
        match pack.read(&path) {
            Some(bytes) => {
                files.insert(id, bytes);
            }
            None => log::error!(
                "Couldn't read file '{id}' from '{}/{}' for listener {}",
                pack.id,
                path,
                listener
            ),
        }
    }
    ReloadFiles::new(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    #[test]
    #[ignore = "daily"]
    fn reloading_a_pack_keeps_tall_columns_cut_out_of_far_terrain() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_client_game};
        use horizon_client::{chunk::LevelShape, mesher::SectionMesh};

        if run_fresh_cases(
            "game::packs::tests::reloading_a_pack_keeps_tall_columns_cut_out_of_far_terrain",
            "HORIZON_TALL_RELOAD_CHILD",
            &["reload"],
        ) {
            return;
        }
        let (_event_loop, window) = crate::game::set_pointer_tests::hidden_window([320, 240]);
        with_client_game(|game| {
            game.options.offscreen = true;
            game.world.shape = LevelShape::new(-64, 816, 816, true, false).unwrap();
            let mut renderer = game.new_renderer(window.clone()).unwrap();
            renderer.clear_sections(game.world.layout());
            game.window = Some(window);
            game.renderer = Some(renderer);

            game.spawn_pack_reload(ReloadKind::Selection).unwrap();
            let mut pending = game.pack_reload.take().unwrap();
            let staged = pending.handle.take().unwrap().join().unwrap().unwrap();
            game.apply_staged_pack(staged).unwrap();

            // Even empty sections count as meshed. A vanilla column ends at 24,
            // but this world's column is only complete after all 51 sections.
            let renderer = game.renderer.as_mut().unwrap();
            let mesh = SectionMesh::default();
            for y in 0..51 {
                assert!(
                    renderer.lod_detail_columns().next().is_none(),
                    "covered after only {y} sections"
                );
                renderer.upload((0, y, 0), &mesh);
            }
            assert!(renderer.lod_detail_columns().eq([(0, 0)]));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn fluid_models_reload_recollects_before_baking() {
        // Concurrent resource loads replace the process-wide fluid looks and models.
        if super::super::native_entity_refs::tests::run_fresh_cases(
            "game::packs::tests::fluid_models_reload_recollects_before_baking",
            "HORIZON_FLUID_RELOAD_CHILD",
            &["recollect"],
        ) {
            return;
        }
        use mod_api::{FluidModel, Hooks, ModEntry, RegisterFluidModelsEvent, RegistrationContext};
        use mod_platform::testing::with_mods;
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        #[derive(Default)]
        struct Models(Arc<AtomicUsize>);
        #[mod_api::horizon_mod]
        impl Hooks for Models {
            // The fixture publishes only declared fluids, and a reload may add none.
            fn register(&self, r: &mut dyn mod_api::Registrar, _: &RegistrationContext) {
                r.declare_fluid("oil");
                r.declare_fluid("flowing_oil");
            }

            fn register_fluid_models(
                &self,
                _: &RegistrationContext,
                event: &mut RegisterFluidModelsEvent<'_>,
            ) {
                if self.0.load(Ordering::SeqCst) == 2 {
                    return;
                }
                let mut model = FluidModel::default();
                model.fluid = "reload_boundary:oil".into();
                model.still = Some(format!(
                    "reload_boundary:block/oil_{}",
                    self.0.load(Ordering::SeqCst)
                ));
                event.models.push(model);
            }
        }
        let dir = std::env::temp_dir().join(format!("horizon-fluid-reload-{}", std::process::id()));
        let fluids = dir.join("data/reload_boundary/horizon/fluid");
        std::fs::create_dir_all(&fluids).unwrap();
        std::fs::write(dir.join("horizon-mod.toml"),
                "id = \"reload_boundary\"\nname = \"Reload boundary\"\nversion = \"1\"\napi = \"0.2\"\ncapabilities = [\"registries\"]\n").unwrap();
        std::fs::write(fluids.join("oil.json"), br#"{"world":{}}"#).unwrap();
        let vanilla = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut sources = super::super::mods::ModsState {
            dev: vec![dir.clone()],
            ..Default::default()
        };
        let enabled = ["reload_boundary".to_owned()].into();
        sources.select(&std::env::current_dir().unwrap(), &enabled);
        let generation = Arc::new(AtomicUsize::new(0));
        with_mods(
            vec![ModEntry::new(
                "reload_boundary",
                Box::new(Models(generation.clone())),
            )]
            .into(),
            || {
                let root = super::super::mods::content_root(&vanilla, &sources).unwrap();
                super::super::native_entity_refs::tests::with_game_at(
                    root.prepared().to_path_buf(),
                    |game| {
                        game.options.execution_role =
                            super::super::execution_role::ExecutionRole::Client;
                        game.ui.vanilla_root = vanilla;
                        game.mods = sources;
                        game.settings.mods.enabled = enabled;
                        // Drive the real entry point and join its CPU staging worker, without
                        // applying the staged textures (which would need a window/GPU).
                        let mut reload = |expected: Option<&str>| {
                            game.spawn_pack_reload(ReloadKind::Selection).unwrap();
                            let mut pending = game.pack_reload.take().unwrap();
                            let staged = pending.handle.take().unwrap().join().unwrap().unwrap();
                            let layers = &staged.pack.render.sprite_layers;
                            for id in ["reload_boundary:block/oil_0", "reload_boundary:block/oil_1"]
                            {
                                assert_eq!(layers.contains_key(id), expected == Some(id), "{id}");
                            }
                        };
                        mod_platform::__private::with_test_packages(&["reload_boundary"], || {
                            reload(Some("reload_boundary:block/oil_0"));
                            generation.store(1, Ordering::SeqCst);
                            reload(Some("reload_boundary:block/oil_1"));
                            // A provider that stops contributing must clear its old models.
                            generation.store(2, Ordering::SeqCst);
                            reload(None);
                        });
                        horizon_client::fluid_models::register(vec![]);
                        horizon_client::fluid_models::set_world_looks([]);
                        std::fs::remove_dir_all(dir).unwrap();
                    },
                );
            },
        );
    }

    fn wait_for_worker(reload: &PackReload) {
        for _ in 0..500 {
            if reload.handle.as_ref().unwrap().is_finished() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the reload worker never finished");
    }

    #[test]
    #[ignore = "daily"]
    fn resource_pack_overrides_mod_and_vanilla() {
        use std::fs;
        let vanilla =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.4.1");
        assert!(
            vanilla.join("facts.json").is_file(),
            "prepared vanilla data required"
        );
        let dir =
            std::env::temp_dir().join(format!("horizon-pack-mod-order-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mod_dir = dir.join("mod");
        let pack_dir = dir.join("packs/override");
        let asset = "assets/order_test/textures/block/example.png";
        for root in [&mod_dir, &pack_dir] {
            fs::create_dir_all(root.join(asset).parent().unwrap()).unwrap();
        }
        fs::write(
            mod_dir.join("horizon-mod.toml"),
            "id = \"order_test\"\nname = \"Order test\"\nversion = \"1\"\napi = \"0.2\"\ncapabilities = [\"registries\"]\n",
        )
        .unwrap();
        fs::write(mod_dir.join(asset), b"mod").unwrap();
        fs::write(pack_dir.join(asset), b"pack").unwrap();
        fs::write(
            pack_dir.join("pack.mcmeta"),
            br#"{"pack":{"description":"test","pack_format":97}}"#,
        )
        .unwrap();
        {
            use std::io::Write;
            let mut archive =
                zip::ZipWriter::new(fs::File::create(dir.join("packs/override.zip")).unwrap());
            for name in ["pack.mcmeta", asset] {
                archive
                    .start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                archive
                    .write_all(&fs::read(pack_dir.join(name)).unwrap())
                    .unwrap();
            }
            archive.finish().unwrap();
            fs::remove_dir_all(&pack_dir).unwrap();
        }
        let mut sources = super::super::mods::ModsState {
            dev: vec![mod_dir],
            ..Default::default()
        };
        sources.select(&std::env::current_dir().unwrap(), &Default::default());
        let without_pack = startup_root(&vanilla, &[], &[], &sources).unwrap();
        assert_eq!(without_pack.source().read(asset).unwrap(), b"mod");
        let pack = packs::folder(&dir.join("packs"), packs::RESOURCE_FORMAT);
        assert_eq!(pack.len(), 1);
        let with_pack = startup_root(&vanilla, &[], &pack, &sources).unwrap();
        assert_eq!(with_pack.source().read(asset).unwrap(), b"pack");
        // The selected archive changes resource lookup without materializing
        // its override beside generated tables.
        assert_eq!(with_pack.prepared(), without_pack.prepared());
        assert_ne!(
            fs::read(with_pack.prepared().join(asset)).ok().as_deref(),
            Some(b"pack".as_slice())
        );
        assert!(!pack_dir.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn compose_root_tracks_leaf_overrides_for_server_packs() {
        use std::{fs, io::Write};
        let dir = std::env::temp_dir().join(format!(
            "horizon-compose-root-leaves-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let vanilla = dir.join("vanilla");
        fs::create_dir_all(&vanilla).unwrap();
        let mcmeta = br#"{"pack":{"description":"test","pack_format":97}}"#;
        let make_zip = |name: &str, asset: &str, data: &[u8]| -> Pack {
            let path = dir.join(name);
            let file = fs::File::create(&path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("pack.mcmeta", opts).unwrap();
            zip.write_all(mcmeta).unwrap();
            zip.start_file(asset, opts).unwrap();
            zip.write_all(data).unwrap();
            zip.finish().unwrap();
            packs::server_pack(1, &path).unwrap()
        };
        let grass = make_zip(
            "grass.zip",
            "assets/minecraft/textures/block/grass_block_top.png",
            b"g",
        );
        let leaves = make_zip(
            "leaves.zip",
            "assets/minecraft/blockstates/oak_leaves.json",
            b"{}",
        );
        let base = horizon_assets::resource_source::ResourceRoot::directory(vanilla);
        let g = horizon_client::graphics::Graphics {
            leaf_culling: horizon_client::graphics::LeafCullingMode::Hollow,
            ..Default::default()
        };

        use horizon_assets::resource_source::{LeafCullingSupport, LeafOverride};
        let with_grass = compose_root(base.clone(), std::slice::from_ref(&grass)).unwrap();
        assert_eq!(with_grass.leaf_culling(), &LeafCullingSupport::Compatible);
        assert_eq!(
            g.leaf_culling_effective(with_grass.leaf_culling().blocked()),
            horizon_client::graphics::LeafCullingMode::Hollow
        );

        let server_id = leaves.id.clone();
        let with_leaves = compose_root(base.clone(), &[grass.clone(), leaves]).unwrap();
        assert_eq!(
            with_leaves.leaf_culling(),
            &LeafCullingSupport::Blocked {
                pack: server_id.into(),
                reason: LeafOverride::Model,
            }
        );
        assert_eq!(
            g.leaf_culling_effective(with_leaves.leaf_culling().blocked()),
            horizon_client::graphics::LeafCullingMode::Off
        );

        let removed = compose_root(base, &[grass]).unwrap();
        assert_eq!(removed.leaf_culling(), with_grass.leaf_culling());
        assert_eq!(
            g.leaf_culling_effective(removed.leaf_culling().blocked()),
            horizon_client::graphics::LeafCullingMode::Hollow
        );

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_reload_stages_on_a_worker_while_the_caller_goes_on() {
        // The stage blocks until the caller lets it go: `spawn` returning at
        // all means the window thread is free to draw the overlay.
        let (release, blocked) = mpsc::channel::<()>();
        let (thread, ran_on) = mpsc::channel();
        let mut reload = PackReload::spawn(
            ReloadKind::Selection,
            horizon_client::level_loading::TransitionSpec::static_vanilla(),
            move |progress| {
                blocked.recv().unwrap();
                progress.set(2);
                thread
                    .send(std::thread::current().name().map(str::to_owned))
                    .unwrap();
                Err("staged".into())
            },
        )
        .unwrap();
        assert!(reload.finished(None).is_none(), "still staging");
        assert_eq!(reload.progress.fraction(), 0.0);
        assert_eq!(reload.progress.line(), "Preparing resources");
        release.send(()).unwrap();
        wait_for_worker(&reload);
        let (kind, staged) = reload.finished(None).unwrap();
        assert_eq!(kind, ReloadKind::Selection);
        assert_eq!(staged.err().as_deref(), Some("staged"));
        assert_eq!(reload.progress.fraction(), 2.0 / 3.0);
        assert_eq!(reload.progress.line(), "Loading pack tables");
        assert_eq!(ran_on.recv().unwrap().as_deref(), Some("pack-reload"));
        assert!(reload.finished(None).is_none(), "the outcome is taken once");
    }

    #[test]
    fn a_panicking_stage_fails_the_reload() {
        let mut reload = PackReload::spawn(
            ReloadKind::Server,
            horizon_client::level_loading::TransitionSpec::static_vanilla(),
            |_| panic!("bad pack"),
        )
        .unwrap();
        wait_for_worker(&reload);
        let (kind, staged) = reload.finished(None).unwrap();
        assert_eq!(kind, ReloadKind::Server);
        assert_eq!(
            staged.err().as_deref(),
            Some("the pack reload worker panicked")
        );
    }

    /// `LoadingOverlay.isReadyToFadeOut`: a reload that stages at once still
    /// keeps its overlay up - the 1000 ms `fadeInStart` gate - so a small pack
    /// does not flash the Mojang logo for a frame or two.
    #[test]
    fn a_fast_reload_keeps_the_overlay_up_before_it_applies() {
        let mut reload = PackReload::spawn(
            ReloadKind::Selection,
            horizon_client::level_loading::TransitionSpec::static_vanilla(),
            |_| Err("staged".into()),
        )
        .unwrap();
        wait_for_worker(&reload);
        let start = Instant::now();
        assert!(reload.finished(Some(start)).is_none());
        reload.overlay.frame(start, 1.0, 0.0);
        let before = start + Duration::from_millis(999);
        assert!(reload.finished(Some(before)).is_none());
        let ready = start + Duration::from_secs(1);
        let (kind, result) = reload.finished(Some(ready)).unwrap();
        assert_eq!(kind, ReloadKind::Selection);
        assert_eq!(result.err().as_deref(), Some("staged"));
    }
    #[test]
    fn a_reload_waits_for_world_resources_and_the_one_in_flight() {
        assert!(!reload_waits(false, false));
        assert!(reload_waits(true, false));
        assert!(reload_waits(false, true));
        assert!(reload_waits(true, true));
    }

    #[test]
    fn reload_overlay_stages_follow_the_checkpoint_order() {
        use mod_api::ReloadOverlayStage;
        assert_eq!(reload_overlay_stage(0), ReloadOverlayStage::Preparing);
        assert_eq!(reload_overlay_stage(1), ReloadOverlayStage::LoadingAssets);
        assert_eq!(reload_overlay_stage(2), ReloadOverlayStage::LoadingTables);
        assert_eq!(reload_overlay_stage(3), ReloadOverlayStage::Applying);
        assert_eq!(
            reload_overlay_stage(u32::MAX),
            ReloadOverlayStage::Applying,
            "past the last checkpoint stays Applying"
        );
    }

    #[test]
    fn reload_overlay_v2_policy_and_keep_alive_cap() {
        use mod_api::{
            LoadingOverlayStyle, MAX_RELOAD_OVERLAY_KEEP_ALIVE_MS, ReloadOverlayCause,
            ReloadOverlayReplacement, ReloadOverlayStage, ReloadOverlayState,
        };
        let style = LoadingOverlayStyle::new(0xFF10_1010);
        let state = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 0.5, style)
            .with_stage(Some(ReloadOverlayStage::LoadingAssets))
            .with_timing(0.4, 120.0, 16.0, Some(25.0));
        assert_eq!(state.cause, ReloadOverlayCause::ResourceReload);
        assert_eq!(state.stage, Some(ReloadOverlayStage::LoadingAssets));
        assert_eq!(state.progress, 0.5);
        assert_eq!(state.smoothed_progress, 0.4);
        assert_eq!(state.elapsed_ms, 120.0);
        assert_eq!(state.delta_ms, 16.0);
        assert_eq!(state.finishing_ms, Some(25.0));
        assert_eq!(state.style, style);

        let curtain = ReloadOverlayReplacement::opaque_curtain();
        assert!(curtain.opaque && curtain.block_input && !curtain.keep_alive);
        let held = ReloadOverlayReplacement::passthrough().with_keep_alive(true);
        assert!(!held.opaque && !held.block_input && held.keep_alive);

        let mut overlay = horizon_client::level_loading::ReloadOverlay::default();
        let start = Instant::now();
        overlay.frame(start, 0.5, 1.0);
        assert!(!v2_overlay_complete(&overlay, start, curtain));
        assert!(!v2_overlay_complete(&overlay, start, held));

        let finished_at = start + Duration::from_millis(100);
        overlay.finish(finished_at);
        assert!(v2_overlay_complete(&overlay, finished_at, curtain));
        assert!(!v2_overlay_complete(
            &overlay,
            finished_at + Duration::from_millis(u64::from(MAX_RELOAD_OVERLAY_KEEP_ALIVE_MS) - 1),
            held,
        ));
        assert!(v2_overlay_complete(
            &overlay,
            finished_at + Duration::from_millis(u64::from(MAX_RELOAD_OVERLAY_KEEP_ALIVE_MS)),
            held,
        ));
        assert!(shader_toggle_v2_ready(curtain, 0.0));
        assert!(!shader_toggle_v2_ready(held, 0.0));
        assert!(!shader_toggle_v2_ready(held, 349.0));
        assert!(shader_toggle_v2_ready(held, 350.0));
    }

    #[test]
    #[ignore = "daily"]
    fn a_mod_reads_whether_the_reload_overlay_is_up() {
        use mod_api::prelude::ScreensClientHost;

        super::super::native_entity_refs::tests::with_client_game(|game| {
            assert!(!ScreensClientHost::reload_overlay_visible(game));

            let (release, blocked) = mpsc::channel::<()>();
            game.pack_reload = Some(
                PackReload::spawn(
                    ReloadKind::Selection,
                    horizon_client::level_loading::TransitionSpec::static_vanilla(),
                    move |_| {
                        blocked.recv().unwrap();
                        Err("staged".into())
                    },
                )
                .unwrap(),
            );
            assert!(
                ScreensClientHost::reload_overlay_visible(game),
                "true while a reload stages"
            );

            // Release the worker and wait for it to finish; on a headless game,
            // drive_pack_reload clears the overlay once staging completes.
            release.send(()).unwrap();
            wait_for_worker(game.pack_reload.as_ref().unwrap());
            game.drive_pack_reload();
            assert!(
                !ScreensClientHost::reload_overlay_visible(game),
                "false once a headless reload finishes"
            );

            // While a finished overlay is still fading out, it remains visible until complete.
            let mut fading = PackReload::spawn(
                ReloadKind::Selection,
                horizon_client::level_loading::TransitionSpec::static_vanilla(),
                |_| Err("staged".into()),
            )
            .unwrap();
            let _ = fading.handle.take().unwrap().join().unwrap();
            fading.overlay.finish(Instant::now());
            game.pack_reload = Some(fading);
            game.drive_pack_reload();
            assert!(
                ScreensClientHost::reload_overlay_visible(game),
                "true while the finished overlay is fading out"
            );

            // Once the fade completes and drive_pack_reload clears the overlay, it is gone.
            game.pack_reload
                .as_mut()
                .unwrap()
                .overlay
                .finish(Instant::now() - Duration::from_secs(2));
            game.drive_pack_reload();
            assert!(
                !ScreensClientHost::reload_overlay_visible(game),
                "false once the overlay is gone"
            );
        });
    }
}
