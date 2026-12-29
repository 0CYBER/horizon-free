//! What a start loads before the game takes over: the CPU-only bundle a loader generation builds
//! (`GameCpuResources`, `EntityModels`), what the background loader publishes (`Loaded`,
//! `LoaderMsg`), the world's rest loader and a pending world entry, the ordinary launch
//! (`run_loading`) and the smoke run's report (`write_report`).
use super::*;
use std::path::Path;

/// Region games have no inventory screen. Keep the server catalog available to
/// mod queries without parsing and retaining a copy in every idle region.
pub(super) struct GameCreative(std::sync::LazyLock<Creative, Box<dyn FnOnce() -> Creative + Send>>);

impl From<Creative> for GameCreative {
    fn from(value: Creative) -> Self {
        Self(std::sync::LazyLock::new(Box::new(move || value)))
    }
}

impl std::ops::Deref for GameCreative {
    type Target = Creative;

    fn deref(&self) -> &Creative {
        &self.0
    }
}

impl std::ops::DerefMut for GameCreative {
    fn deref_mut(&mut self) -> &mut Creative {
        std::sync::LazyLock::force_mut(&mut self.0)
    }
}

pub(super) enum CatalogLoad {
    Client,
    Server,
    DeferredServer,
}

impl CatalogLoad {
    fn load(self, root: &Path) -> std::result::Result<GameCreative, String> {
        fn server(root: &Path) -> Creative {
            Creative::load(root).unwrap_or_else(|error| {
                log::warn!("Horizon: creative catalog unavailable: {error}");
                Creative::unavailable()
            })
        }

        match self {
            Self::Client => {
                let mut creative = Creative::load(root).map_err(|error| error.to_string())?;
                creative.set_pack_modifiers(
                    horizon_client::pack_hooks::formats().creative_tab_modifiers(root),
                );
                Ok(creative.into())
            }
            Self::Server => Ok(server(root).into()),
            Self::DeferredServer => {
                let root = root.to_owned();
                Ok(GameCreative(std::sync::LazyLock::new(Box::new(
                    move || server(&root),
                ))))
            }
        }
    }
}

/// CPU-only startup data, owned by one loader generation. No file reads or
/// model baking are needed when the event loop installs this bundle.
pub(super) struct GameCpuResources {
    pub(super) painting_variants: paintings::PaintingVariants,
    pub(super) frame_model: frames::FrameModel,
    pub(super) glow_frame_model: frames::FrameModel,
    pub(super) map_frame_model: frames::FrameModel,
    pub(super) glow_map_frame_model: frames::FrameModel,
    pub(super) armor_stand_assets: armor_stands::ArmorStandAssets,
    pub(super) waypoint_styles: horizon_client::locator_bar::WaypointStyles,
    pub(super) boat_models: boats::BoatModels,
    pub(super) cart_models: minecarts::CartModels,
    pub(super) crystal_model: Option<horizon_client::mobs::Part>,
    pub(super) cushion_model: Option<horizon_client::mobs::Part>,
    pub(super) dragon_model: Option<horizon_client::mobs::Part>,
    pub(super) arrow_model: Option<horizon_client::mobs::Part>,
    pub(super) bee_stinger_model: Option<horizon_client::mobs::Part>,
    pub(super) trident_model: Option<horizon_client::mobs::Part>,
    pub(super) entity_models: EntityModels,
    pub(super) creative_screen: GameCreative,
}

/// Baked layers of entities that may first show up deep into a session. They come from the
/// document parsed once at startup: parsing entity-models.json (2.4 MB) when the first one
/// appeared stalled that frame by 40 ms of CPU and the file read.
#[derive(Default)]
pub(super) struct EntityModels {
    /// LeashKnotModel.
    pub(super) leash_knot: Option<horizon_client::mobs::Part>,
    /// WindChargeModel.
    pub(super) wind_charge: Option<horizon_client::mobs::Part>,
    /// ShulkerBulletModel.
    pub(super) shulker_bullet: Option<horizon_client::mobs::Part>,
    /// SkullModel of the wither skull.
    pub(super) wither_skull: Option<horizon_client::mobs::Part>,
    /// EvokerFangsModel.
    pub(super) evoker_fangs: Option<Arc<horizon_client::mobs::Part>>,
    /// BannerModel's pole and flag (a raid captain's banner).
    pub(super) banner: Option<(horizon_client::mobs::Part, horizon_client::mobs::Part)>,
}

impl EntityModels {
    pub(super) fn load(document: Option<&horizon_client::mobs::EntityModelDocument>) -> Self {
        let model = |key| document.and_then(|document| document.model(key));
        Self {
            leash_knot: model("minecraft:leash_knot#main"),
            wind_charge: model("minecraft:wind_charge#main"),
            shulker_bullet: model("minecraft:shulker_bullet#main"),
            wither_skull: model("minecraft:wither_skull#main"),
            evoker_fangs: model("minecraft:evoker_fangs#main").map(Arc::new),
            banner: model("minecraft:standing_banner#main")
                .zip(model("minecraft:standing_banner#flag")),
        }
    }
}

impl GameCpuResources {
    pub(super) fn load(
        resources: &horizon_assets::resource_source::ResourceRoot,
        document: Option<&horizon_client::mobs::EntityModelDocument>,
    ) -> Result<Self> {
        Self::load_for_side(resources, document, false)
    }

    pub(super) fn load_for_side(
        resources: &horizon_assets::resource_source::ResourceRoot,
        document: Option<&horizon_client::mobs::EntityModelDocument>,
        server: bool,
    ) -> Result<Self> {
        Self::load_for_game(
            resources,
            document,
            if server {
                CatalogLoad::Server
            } else {
                CatalogLoad::Client
            },
        )
    }

    pub(super) fn load_for_game(
        resources: &horizon_assets::resource_source::ResourceRoot,
        document: Option<&horizon_client::mobs::EntityModelDocument>,
        catalog: CatalogLoad,
    ) -> Result<Self> {
        let root = resources.prepared();
        let owned_document;
        let document = match document {
            Some(document) => Some(document),
            None => match horizon_client::mobs::EntityModelDocument::load(root) {
                Ok(document) => {
                    owned_document = document;
                    Some(&owned_document)
                }
                Err(_) => None,
            },
        };
        let model = |key| document.and_then(|document| document.model(key));
        let (
            painting_variants,
            frames,
            armor_stand_assets,
            waypoint_styles,
            boat_models,
            cart_models,
            creative_screen,
        ) = std::thread::scope(|scope| {
            let painting_variants = named_scope(scope, "game_cpu.paintings", move || {
                paintings::PaintingVariants::load(root)
            });
            let frames = named_scope(scope, "game_cpu.frames", move || {
                frames::bake_frames(resources.source())
            });
            let armor_stand_assets = named_scope(scope, "game_cpu.armor_stands", move || {
                armor_stands::ArmorStandAssets::load(resources.source(), document)
            });
            let waypoint_styles = named_scope(scope, "game_cpu.waypoints", move || {
                horizon_client::locator_bar::WaypointStyles::load(resources.source())
            });
            let boat_models = named_scope(scope, "game_cpu.boats", move || {
                boats::BoatModels::load(document)
            });
            let cart_models = named_scope(scope, "game_cpu.carts", move || {
                minecarts::CartModels::load(document)
            });
            let creative_screen =
                named_scope(scope, "game_cpu.creative", move || catalog.load(root));
            (
                painting_variants
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                frames
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                armor_stand_assets
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                waypoint_styles
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                boat_models
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                cart_models
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                creative_screen
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
            )
        });
        let [
            frame_model,
            glow_frame_model,
            map_frame_model,
            glow_map_frame_model,
        ] = frames;
        Ok(Self {
            painting_variants,
            frame_model,
            glow_frame_model,
            map_frame_model,
            glow_map_frame_model,
            armor_stand_assets,
            waypoint_styles,
            boat_models,
            cart_models,
            crystal_model: model("minecraft:end_crystal#main"),
            cushion_model: model("minecraft:cushion#main"),
            dragon_model: model("minecraft:ender_dragon#main"),
            arrow_model: model("minecraft:arrow#main"),
            bee_stinger_model: model("minecraft:bee_stinger#main"),
            trident_model: model("minecraft:trident#main"),
            entity_models: EntityModels::load(document),
            creative_screen: creative_screen
                .map_err(|error| -> Box<dyn std::error::Error> { error.into() })?,
        })
    }
}

/// The data the background loader produces for `Game::new`.
pub(super) struct Loaded {
    pub(super) game_cpu: Option<GameCpuResources>,
    /// The one parsed `entity-models.json`, for the handoff `Game::new` does
    /// itself on the synchronous launch.
    pub(super) entity_models: Option<Arc<horizon_client::mobs::EntityModelDocument>>,
    pub(super) renderer_cpu: Option<horizon_client::gfx::PreparedTextures>,
    /// `renderer_cpu` on its way to the menu's GPU ([`Self::upload_textures`]).
    pub(super) renderer_upload: Option<TextureUpload>,
    /// The sound events of the pack's root, for the game's `Audio`.
    pub(super) sounds: Option<horizon_client::sound_events::SoundRegistry>,
    pub(super) root: PathBuf,
    pub(super) pack_error: Option<String>,
    pub(super) resources: Arc<Resources>,
    pub(super) rest_loader: Option<WorldRestLoader>,
    /// The client reload listeners' prepared applies, staged by the loader
    /// thread; `start_game` runs them once the game exists.
    pub(super) client_applies: Vec<client_reload::PreparedClientReload>,
    pub(super) pack: PackResources,
    /// The menu bundle, for the synchronous launch; the loading screen receives
    /// it earlier through its own channel.
    pub(super) gui: Option<UiResources>,
}

impl Loaded {
    /// Hand the world's textures to `renderer`'s GPU on a thread of their own while the menu
    /// draws: the world renderer finds them there instead of the menu standing still (#27765).
    pub(super) fn upload_textures(&mut self, renderer: &Renderer) {
        let Some(textures) = self.renderer_cpu.take() else {
            return;
        };
        let gpu = renderer.gpu();
        let render = &self.pack.render;
        let (size, layers) = (render.sprite_size, render.texture_layers);
        let upload = std::thread::Builder::new()
            .name("Texture upload".into())
            .spawn(move || {
                startup::time("handoff.texture_upload", || {
                    textures.uploaded(&gpu, size, layers)
                })
            });
        self.renderer_upload = upload.ok().map(|thread| TextureUpload(Some(thread)));
    }
}
/// The thread of [`Loaded::upload_textures`].
pub(super) struct TextureUpload(Option<JoinHandle<horizon_client::gfx::PreparedTextures>>);
impl TextureUpload {
    pub(super) fn is_finished(&self) -> bool {
        self.0.as_ref().is_none_or(JoinHandle::is_finished)
    }
    /// The uploaded textures; none if the thread panicked.
    pub(super) fn join(mut self) -> Option<horizon_client::gfx::PreparedTextures> {
        self.0.take()?.join().ok()
    }
}
impl Drop for TextureUpload {
    /// Waits for the thread, so that it lets go of a lost device, and of the GPU before an exit.
    fn drop(&mut self) {
        if let Some(thread) = self.0.take() {
            let _ = thread.join();
        }
    }
}

/// What the background loader publishes: the menu bundle as soon as it is
/// ready, then the core bundle with a handle to the rest worker.
pub(super) enum LoaderMsg {
    Ui(
        UiResources,
        PathBuf,
        horizon_assets::resource_source::ResourceSource,
    ),
    Done(std::result::Result<Loaded, String>),
}

pub(super) enum PendingWorldEntry {
    Local {
        folder: String,
        name: Option<String>,
        seed: Option<i64>,
        creative: bool,
        create: Option<Box<horizon_client::title::WorldOptions>>,
        /// The save must still exist when the entry opens (a title's Play or a request's Yes): nothing is
        /// created for a folder that has gone.
        existing_only: bool,
    },
    Server {
        address: String,
        /// The joined saved row's name, for the resource-pack answer's entry.
        server_name: Option<String>,
        name: String,
        lan: bool,
        realm: bool,
        /// A transfer's carried-over server cookies (`TransferState`).
        cookies: Option<horizon_client::net::Cookies>,
        /// Quick play's join (`--quickPlayMultiplayer`, `--server`).
        quick_play: bool,
    },
    StudioReplay(std::path::PathBuf),
    /// A mod's replay, already read (`replay_open`): it is carried, never reopened by name.
    PreparedReplay {
        driver: Box<horizon_client::studio::ReplayDriver>,
        origin: super::native_replay::ReplayOrigin,
    },
}

pub(super) struct WorldRestLoader {
    pub(super) progress: Progress,
    pub(super) handle: JoinHandle<std::result::Result<(), String>>,
}

impl WorldRestLoader {
    pub(super) fn ready(&self) -> Result<bool> {
        // No time limit: the title stays usable while this loads, and a slow
        // disk or a debug build can take minutes. A failure ends the thread
        // and is reported by `finish`.
        Ok(self.handle.is_finished())
    }

    pub(super) fn finish(self) -> Result<()> {
        self.handle
            .join()
            .map_err(|_| "world resource loader panicked")?
            .map_err(Into::into)
    }
}

pub(super) fn write_report(game: &Game<'_>) -> Result<()> {
    if let Some(path) = &game.options.report {
        let report = serde_json::json!({
            "frames": game.frames,
            "elapsed_seconds": game.started.elapsed().as_secs_f64(),
            "chunks": game.world.chunks.len(),
            "generated": game.streaming.generated_total,
            "meshed_sections": game.streaming.meshed_total,
            "player": game.player.as_ref().map(|p| [p.position.x, p.position.y, p.position.z]),
            "error": game.error.as_ref().map(|e| e.to_string()),
        });
        std::fs::write(path, serde_json::to_vec_pretty(&report)?)?;
    }
    Ok(())
}

/// The ordinary launch: load the resources on a worker while the window shows
/// the loading screen, then swap in the game on the main thread.
pub(super) fn run_loading(
    options: Options,
    settings: Settings,
    vanilla_root: PathBuf,
    pack_error: Option<String>,
    started: Instant,
) -> Result<()> {
    let progress = Progress::new();
    // The loading screen's renderer opens beside the loader: its block textures are planned
    // for that GPU's sprite arrays.
    horizon_client::gfx::expect_adapter();
    let (receiver, loader) = startup_menu::spawn_loader(
        &options,
        &settings,
        mods::LoadRole::startup(options.execution_role),
        &vanilla_root,
        started,
        &progress,
    )?;
    let menu = startup_menu::StartupMenu::new(&options, pack_error.as_deref())?;
    if let (Some(address), Some(auth)) = (&options.server, horizon_client::auth::current()) {
        let (root, code) = (options.resources.clone(), settings.language.clone());
        horizon_client::net::early_login::start(address, auth, move || {
            let source = horizon_assets::resource_source::ResourceSource::directory(root);
            horizon_client::lang::Language::load(&[&source], &code)
                .map()
                .clone()
        });
    }
    let loading = Loading {
        window: None,
        renderer: None,
        world_renderer_time: None,
        boot: horizon_client::hud::HudAtlas::boot(),
        gui: None,
        settings,
        fullscreen: horizon_client::window::FullscreenState::new(false),
        video_modes: Default::default(),
        options: Some(options),
        vanilla_root,
        pack_error,
        started,
        panorama_rotation: Default::default(),
        progress,
        receiver,
        loaded: None,
        delivered: false,
        handle: Some(loader),
        shown: false,
        ui_at: None,
        title_drawn: false,
        menu,
        device_recoveries: 0,
        error: None,
        #[cfg(target_os = "ios")]
        error_logged: false,
    };
    // As in `run_event_loop`, which only automated runs go through: before AppKit's loop runs.
    #[cfg(target_os = "macos")]
    app_nap::keep_away();
    let mut app = App::Loading(Box::new(loading));
    let result = EventLoop::new()?.run_app(&mut app);
    narrator::stop();
    match &mut app {
        // Ready: splitscreen around P1's game.
        App::Ready(split) => leave_fullscreen_after(&result, &mut split.game().settings),
        App::Loading(loading) => leave_fullscreen_after(&result, &mut loading.settings),
    }
    result?;
    match app {
        App::Ready(mut split) => {
            write_report(split.game())?;
            if let Some(e) = split.game().error.take() {
                return Err(e.boxed());
            }
        }
        App::Loading(loading) => {
            if let Some(e) = loading.error {
                return Err(e);
            }
        }
    }
    Ok(())
}
