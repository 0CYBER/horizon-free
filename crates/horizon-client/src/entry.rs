//! Startup shared by the gameplay library and its executable.
use crate::{crash, game, logging};
use horizon_mod_package::selection::{Argument, LaunchArguments};
pub(crate) mod dedicated_arguments;
pub(crate) mod runtime_environment;

/// ios: the command line a host gave instead of the process's own (the iOS app, which starts the
/// game from a button rather than as a process). Set once, before [`prepare`].
static ARGS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// ios: use `args` (without the program name) as the game's command line.
pub fn set_args(args: Vec<String>) {
    let _ = ARGS.set(args);
}

/// ios: the game's command line without the program name: the host's, else the process's.
pub fn args() -> Vec<std::ffi::OsString> {
    ARGS.get().map_or_else(
        || std::env::args_os().skip(1).collect(),
        |args| args.iter().map(Into::into).collect(),
    )
}

/// ios: shows a title, a message and one button over the game until the player taps it: `true` while
/// it is up. The host's, since the game's own screens may be what failed.
#[cfg(target_os = "ios")]
pub type Notice = fn(title: &str, message: &str, button: &str) -> bool;
#[cfg(target_os = "ios")]
static NOTICE: std::sync::OnceLock<Notice> = std::sync::OnceLock::new();

/// ios: how the host shows why loading failed. Set once, before [`prepare`].
#[cfg(target_os = "ios")]
pub fn set_notice(notice: Notice) {
    let _ = NOTICE.set(notice);
}

/// ios: whether the player is still reading why loading failed.
#[cfg(target_os = "ios")]
pub(crate) fn failure_shown(error: &str) -> bool {
    NOTICE.get().is_some_and(|notice| {
        notice(
            "Horizon",
            error,
            &horizon_client::lang::get("horizon.no_resources.quit"),
        )
    })
}

/// Validated startup state. No native hooks or workers may run before prepare returns.
pub struct Startup {
    launch: LaunchArguments,
    options: game::Options,
    _capture: Option<horizon_mod_package::output::Capture>,
}

impl Startup {
    /// Validated launch context used by the platform's code loader.
    pub fn launch(&self) -> &LaunchArguments {
        &self.launch
    }
}

/// Holder mode runs first. The game's sole Options validation reads arguments/environment
/// and resource marker metadata only: no logging, account loading, mods or worker threads.
/// Account IO, cwd changes and command registration remain in Options::read, after leases.
pub fn prepare() -> Startup {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    horizon_mod_package::holder::enter();
    game::exit_if_supervisor_is_gone();
    let result: crate::Result<_> = (|| {
        let mut command = std::process::Command::new(std::env::current_exe()?);
        command.args(args()); // ios: the host's command line
        let launch = LaunchArguments::for_command(&command)?;
        let options = game::Options::validate(launch.clone())?;
        Ok((launch, options))
    })();
    let (launch, options) = result.unwrap_or_else(|error| {
        eprintln!("Horizon: {error}");
        std::process::exit(game::exit_code::USAGE);
    });
    let Some(options) = options else {
        std::process::exit(0);
    };
    if launch
        .rest
        .iter()
        .any(|arg| matches!(arg, Argument::Value(name, _) if name == "--agent-session"))
    {
        horizon_client::desktop::enter_agent_session();
        if !launch
            .rest
            .iter()
            .any(|arg| matches!(arg, Argument::Value(name, _) if matches!(name.as_str(), "--server" | "--quickPlayMultiplayer")))
        {
            horizon_client::skins::disable_downloads();
        }
    }
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    let capture = horizon_mod_package::holder::acquire(&launch);
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    let capture = None;
    Startup {
        launch,
        options,
        _capture: capture,
    }
}

/// Refuse startup if any merged copy could not be installed, before loading any mod.
/// Cells cannot roll back: each copy merges all requesting rows, so stopping the whole
/// start is how we ensure none of a refused mod's rows run.
pub fn installed(patched: &[(&str, &[&str], bool)]) {
    let refusals = installation_refusals(patched);
    for line in &refusals {
        eprintln!("{line}");
    }
    if !refusals.is_empty() {
        std::process::exit(game::exit_code::ERROR);
    }
    let targets: Vec<&str> = patched.iter().map(|(target, _, _)| *target).collect();
    mod_api::__private::note_patched(&targets);
    if targets.iter().any(|target| target.ends_with("::recompute")) {
        crate::native_client_hooks::note_patched_recompute();
    }
}

fn installation_refusals(patched: &[(&str, &[&str], bool)]) -> Vec<String> {
    patched.iter().filter(|(_, _, installed)| !installed).map(|(target, mods, _)| {
        format!("Horizon: {}: {target}: a patched copy was already installed; the game was not started", mods.join(", "))
    }).collect()
}

/// Code-runtime services supplied by the platform at startup.
pub struct CodeRuntime {
    pub refusal: fn(&str) -> Option<String>,
    pub startup_refused: fn(&str) -> bool,
}
static CODE_RUNTIME: std::sync::OnceLock<CodeRuntime> = std::sync::OnceLock::new();
/// The packages mods see in `mods()`, for the host to give wasm mods before it installs its dispatch list:
/// what `mods::install_packages` records later. `order` holds the code mods' ids as they are dispatched.
pub fn package_inventory(
    native: &horizon_mod_package::runtime::Runtime,
    content: &[horizon_mod_package::selection::SelectedPackage],
    order: &[&str],
) -> Vec<mod_api::PackageInfo> {
    game::api_values::package_inventory(native.packages(), content, order)
}
pub(crate) fn code_startup_refused(id: &str) -> bool {
    CODE_RUNTIME
        .get()
        .is_some_and(|runtime| (runtime.startup_refused)(id))
}
pub(crate) fn code_refusal(id: &str) -> Option<String> {
    CODE_RUNTIME.get().and_then(|runtime| (runtime.refusal)(id))
}

/// Start the engine with dependency-ordered code supplied by the host.
pub fn start<G>(
    mut native: horizon_mod_package::runtime::Runtime,
    load: impl FnOnce(
        &mut horizon_mod_package::runtime::Runtime,
        &LaunchArguments,
    ) -> (horizon_mod_package::selection::StartupPackages, G),
    code: CodeRuntime,
    startup: Startup,
) {
    // The startup spans count from here, before the allocator, hooks and languages are set up.
    let started = std::time::Instant::now();
    let _ = CODE_RUNTIME.set(code);
    let Startup {
        launch,
        options,
        _capture,
    } = startup;
    runtime_environment::capture(&launch);
    horizon_threads::configure_allocator();
    // The controller glyphs' provider: Horizon's own, until a platform crate registers its own.
    horizon_client::pad_glyph::install();
    // Splitscreen's app, until its crate registers it (spec #14206).
    game::split::register();
    // horizon-extras (docs/forking.md): without the feature, no Horizon Settings or Mods page.
    if !cfg!(feature = "horizon-extras") {
        horizon_client::options_ui::HORIZON_EXTRAS
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }
    horizon_client::telemetry::mark_start();
    // Opt-in telemetry keeps each crash report (docs/telemetry.md), whatever the mode.
    crash::on_report(horizon_client::telemetry::keep_crash);
    // Crates above the engine registered their hooks before this (horizon-official's `main`),
    // then the Horizon parts still in this crate; none registers after this point.
    game::player_hooks::register();
    // `horizon-controller.txt` (platform, still in this crate's input until the controllers move
    // out, layer plan M6), one player's side per seat.
    if let Err(e) = horizon_hooks::settings::register(&horizon_client::gamepad::store::STORE) {
        log::error!("Controllers: their settings came too late: {e}");
    }
    horizon_hooks::engine::seal();
    // The text crates ship (`horizon_hooks::lang`), loaded with the game's own languages.
    horizon_client::lang::install_crate_files(horizon_hooks::lang::engine::all());
    horizon_client::spans::startup::init(started);
    logging::set_game_home(launch.context.home.clone());
    horizon_client::net::keep_releases_in(&launch.context.home);
    let is_convert = launch
        .rest
        .iter()
        .any(|arg| matches!(arg, Argument::Convert(_)));
    // The dedicated server logs in its own folder, as vanilla's does; the game in its home.
    let (home, side, thread) = if launch
        .rest
        .iter()
        .any(|arg| matches!(arg, Argument::Dedicated(_)))
    {
        (launch.context.game_dir.clone(), "server", "Server thread")
    } else if is_convert {
        (launch.context.home.clone(), "server", "Convert thread")
    } else {
        // A player's own log stays separate; crash reports follow the shared home.
        if let Some(dir) = launch.rest.iter().find_map(|arg| match arg {
            Argument::Value(name, value) if name == "--player-dir" => Some(value),
            _ => None,
        }) {
            logging::set_player_dir(std::path::absolute(dir).unwrap_or_else(|_| dir.into()));
        }
        (launch.context.home.clone(), "client", "Render thread")
    };
    if !is_convert {
        logging::init(
            logging::player_dir_override().unwrap_or(home.as_path()),
            thread,
        );
    }
    // The log's first line names the build, so a bug report that carries the log says which one it was.
    log::info!("Horizon {}", crash::version());
    // The machine's power state, on its own thread at 1 Hz and never in the frame loop: the
    // window's tick says in the log what changed, and the graphics page says what the OS is
    // reporting about the machine (its energy saver, or a CPU held below full speed;
    // `horizon_system::power`, docs/graphics.md). A dedicated server has no window and no page,
    // so it doesn't start the thread.
    if side == "client" && !horizon_client::desktop::agent_session() {
        horizon_system::power::start();
    }
    // Mods' startup bars and lines (`RegistrationContext::progress`), before they register.
    game::startup_progress::install(side == "server");
    // Mod loading emits refusals; both client and dedicated logs must exist first.
    let (packages, _loaded_code) = load(&mut native, &launch);
    if !is_convert {
        crash::install(home.clone(), side);
    }
    if horizon_world::native_load_hooks::install(
        horizon_world::native_load_hooks::NativeLoadHooks {
            item_ability_default: horizon_items::item_abilities::vanilla_can_perform,
            loot_ability: crate::game::api_values::loot_values::dispatch_loot_ability,
            loot_table_load: |context, id, table| {
                if !mod_api::__private::listened(mod_api::HookId::LootTableLoad) {
                    return;
                }
                let reader = horizon_client_render::api_context::LoadReader(context);
                let context = mod_api::OwningLoad::new(
                    horizon_client_render::api_context::load_origin(context.origin()),
                    &reader,
                );
                mod_api::dispatch_loot_table_load(&context, id, table);
            },
            modify_default_components: |context, item, components| {
                if !mod_api::__private::listened(mod_api::HookId::ModifyDefaultComponents) {
                    return;
                }
                let reader = horizon_client_render::api_context::LoadReader(context);
                let context = reader.context();
                mod_api::dispatch_modify_default_components(&context, item, components);
            },
            loot_function: |kind, data, ctx, stack, tags| {
                crate::game::api_values::dispatch_loot_function(kind, data, ctx, stack, tags);
            },
            loot_condition: |kind, data, ctx, holds, tags| {
                crate::game::api_values::dispatch_loot_condition(kind, data, ctx, holds, tags);
            },
        },
    )
    .is_err()
    {
        log::warn!("Native data-load hooks already installed; keeping the first callbacks");
    }
    if horizon_world::native_worldgen_hooks::install(
        horizon_world::native_worldgen_hooks::NativeWorldgenHooks {
            alter_ground: crate::game::api_values::alter_ground,
            on_tree_grow: crate::game::native_tree_grow::on_tree_grow,
            mirror: crate::game::native_mirror::mirror,
            rotate: crate::game::native_rotate::rotate,
            can_survive: crate::game::native_survival::can_survive_v2,
            may_place_on: crate::game::native_survival::may_place_on_v2,
            can_sustain_plant: crate::game::native_survival::can_sustain_plant_v2,
            feature: crate::game::native_worldgen_parts::feature,
        },
    )
    .is_err()
    {
        log::warn!("Native worldgen hooks already installed; keeping the first callbacks");
    }
    if horizon_items::native_enchantment_hooks::install(
        crate::enchantment_levels::get_enchantment_level,
    )
    .is_err()
    {
        log::warn!("The enchantment level hook is already installed; keeping the first");
    }
    // Tank-only fluids a mod declared are in no registry export; the
    // engine's fluid tag check asks here for the ids it may name (#22352).
    horizon_world::tag_layers::install_declared_fluids(mod_api::__private::declared_fluid_ids);
    install_client_hooks();
    raise_open_file_limit();
    if let Err(error) = game::run_with(options, native, packages) {
        // A bad command line is the caller's mistake, not a crash: no report.
        let missing_mods = game::dedicated::is_missing_mods_refusal(error.as_ref());
        let usage = error.is::<game::UsageError>() || missing_mods;
        if is_convert {
            eprintln!("Horizon: {error}");
        } else if !missing_mods {
            log::error!("Horizon: {error}");
        }
        logging::flush();
        // The report's path is the last line on stderr (crash::SAVED_LINE).
        if !usage && !is_convert {
            crash::report_error(&home, side, &*error);
        }
        // Started from Explorer, the console window closes with the game:
        // keep the message on screen until it is read.
        #[cfg(windows)]
        if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            eprintln!("Press Enter to close.");
            let _ = std::io::stdin().read_line(&mut String::new());
        }
        std::process::exit(if usage {
            game::exit_code::USAGE
        } else {
            game::exit_code::ERROR
        });
    }
    horizon_hooks::engine::shutdown();
    logging::flush();
    horizon_client::spans::startup::mark("stop.exit");
    // `/restart`: the world is saved; the supervisor reads this code as "start the game again".
    if game::exit_code::restart_requested() {
        std::process::exit(game::exit_code::RESTART);
    }
}

pub(crate) fn install_client_hooks() {
    game::api_values::install_stack_hooks();
    if !crate::native_client_hooks::install(crate::native_client_hooks::NativeClientHooks {
        menu_still_valid: game::api_values::menu_still_valid,
        menu_still_valid_listens: |menu| {
            mod_api::__private::menu_listens(mod_api::HookId::MenuStillValid, menu)
        },
        blockless_menu_still_valid: game::api_values::blockless_menu_still_valid,
        blockless_menu_still_valid_listens: |menu| {
            mod_api::__private::menu_listens(mod_api::HookId::BlocklessMenuStillValid, menu)
        },
        block_interaction_range: |context, player, pos, buffer, within| {
            if !mod_api::__private::listened(mod_api::HookId::BlockInteractionRange) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            mod_api::dispatch_block_interaction_range(&context, player, pos, buffer, within);
        },
        item_stacked_on_other: |context, event, canceled| {
            game::api_values::stacked_on_other(context, event, canceled);
        },
        living_heal: |context, entity, living, amount, cancel| {
            if !mod_api::__private::listened(mod_api::HookId::LivingHeal) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            mod_api::dispatch_living_heal(&context, entity, living, amount, cancel);
        },
        living_heal_cause: |context, entity, cause, amount| {
            if !mod_api::__private::listened(mod_api::HookId::LivingHealCause) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            mod_api::dispatch_living_heal_cause(&context, entity, cause, amount);
        },
        player_login_profile: |player, name, properties| {
            if !mod_api::__private::listened(mod_api::HookId::PlayerLoginProfile) {
                return;
            }
            mod_api::dispatch_player_login_profile(player, name, properties);
        },
        connection_accepted: |address, cancel| {
            if !mod_api::__private::listened(mod_api::HookId::ConnectionAccepted) {
                return;
            }
            mod_api::dispatch_connection_accepted(address, cancel);
        },
        player_login_start: |address, name, protocol, host, cancel, reason| {
            use game::api_values::TryIntoEngine;
            if !mod_api::__private::listened(mod_api::HookId::PlayerLoginStart) {
                return;
            }
            let mut api = None;
            mod_api::dispatch_player_login_start(address, name, protocol, host, &mut api, cancel);
            // A reason that cannot be an engine component leaves the plain disconnect.
            *reason = api.and_then(|text: mod_api::Text| text.try_into_engine(&()).ok());
        },
        farmland_trample: |context, entity, pos, state, distance, cancel| {
            if !mod_api::__private::listened(mod_api::HookId::FarmlandTrample) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            mod_api::dispatch_farmland_trample(&context, entity, pos, state, distance, cancel);
        },
        has_mods: || !mod_api::__private::mods().is_empty(),
        player_name_format: |context, username, displayname| {
            use game::api_values::{TryIntoApi, TryIntoEngine};
            if !mod_api::__private::listened(mod_api::HookId::PlayerNameFormat) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            let (Ok(username), Ok(mut converted)) =
                (username.try_into_api(), displayname.try_into_api())
            else {
                return;
            };
            mod_api::dispatch_player_name_format(&context, &username, &mut converted);
            // A listener result that cannot be an engine component keeps the name.
            if let Ok(engine) = converted.try_into_engine(&()) {
                *displayname = engine;
            }
        },
        player_tab_list_name_format: |context, player, name, display_name| {
            use game::api_values::{TryIntoApi, TryIntoEngine};
            if !mod_api::__private::listened(mod_api::HookId::PlayerTabListNameFormat) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            let Ok(mut converted) = display_name.try_into_api() else {
                return;
            };
            mod_api::dispatch_player_tab_list_name_format(&context, player, name, &mut converted);
            if let Ok(engine) = converted.try_into_engine(&()) {
                *display_name = engine;
            }
        },
        living_drown: |context, entity, kind, is_drowning, damage_amount, bubble_count, cancel| {
            if !mod_api::__private::listened(mod_api::HookId::LivingDrown) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            mod_api::dispatch_living_drown(
                &context,
                entity,
                kind,
                is_drowning,
                damage_amount,
                bubble_count,
                cancel,
            );
        },
        living_fall: |context, entity, kind, distance, multiplier, cancel| {
            if !mod_api::__private::listened(mod_api::HookId::LivingFall) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            mod_api::dispatch_living_fall(&context, entity, kind, distance, multiplier, cancel);
        },
        living_jump: |context, entity, kind| {
            if !mod_api::__private::listened(mod_api::HookId::LivingJump) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            mod_api::dispatch_living_jump(&context, entity, kind);
        },
        living_jump_velocity: |context, entity, kind, velocity| {
            if !mod_api::__private::listened(mod_api::HookId::LivingJumpVelocity) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            mod_api::dispatch_living_jump_velocity(&context, entity, kind, velocity);
        },
        living_jump_power: |context, entity, kind, living, power| {
            if !mod_api::__private::listened(mod_api::HookId::LivingJumpPower) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            mod_api::dispatch_living_jump_power(&context, entity, kind, living, power);
        },
        ridden_travel: |context, mount, kind, rider, previous_rotation, input, rotation| {
            if !mod_api::__private::listened(mod_api::HookId::RiddenTravel) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            mod_api::dispatch_ridden_travel(
                &context,
                mount,
                kind,
                rider,
                previous_rotation,
                input,
                rotation,
            );
        },
        living_speed: |context, entity, kind, living, speed| {
            if !mod_api::__private::listened(mod_api::HookId::LivingSpeed) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            mod_api::dispatch_living_speed(&context, entity, kind, living, speed);
        },
        living_flying_speed: |context, entity, kind, living, speed| {
            if !mod_api::__private::listened(mod_api::HookId::LivingFlyingSpeed) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            mod_api::dispatch_living_flying_speed(&context, entity, kind, living, speed);
        },
        can_swim_in_fluid_listened: || {
            mod_api::__private::listened(mod_api::HookId::CanSwimInFluid)
        },
        can_swim_in_fluid: |context, entity, kind, fluid, fire_resistance, can_swim| {
            let reader = horizon_client_render::api_context::LoopReader(context);
            mod_api::dispatch_can_swim_in_fluid(
                &reader.context(),
                entity,
                kind,
                fluid,
                fire_resistance,
                can_swim,
            );
        },
        living_fluid_travel_listened: || {
            mod_api::__private::listened(mod_api::HookId::LivingFluidTravel)
        },
        living_fluid_travel: |call| {
            let reader = horizon_client_render::api_context::LoopReader(call.context);
            mod_api::dispatch_living_fluid_travel(&reader.context(), call.values);
        },
        block_jump_factor: |context, state, factor| {
            crate::game::block_jump_factor(context, state, factor);
        },
        block_speed_factor: |context, state, factor| {
            crate::game::block_speed_factor(context, state, factor);
        },
        is_ladder: |context, entity, pos, state, ladder| {
            crate::game::is_ladder(context, entity, pos, state, ladder);
        },
        makes_open_trapdoor_above_climbable:
            crate::game::native_trapdoor_ladder::makes_open_trapdoor_above_climbable,
        friction: |context, entity, kind, pos, state, friction| {
            crate::game::native_surface::friction(context, entity, kind, pos, state, friction);
        },
        player_stays_on_ground_surface: |context, entity, staying| {
            if !mod_api::__private::listened(mod_api::HookId::PlayerStaysOnGroundSurface) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            mod_api::dispatch_player_stays_on_ground_surface(&context, entity, staying);
        },
        powder_snow_walkable: |context, entity, pos, can_walk| {
            if !mod_api::__private::listened(mod_api::HookId::PowderSnowWalkable) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            mod_api::dispatch_powder_snow_walkable(&context, entity, pos, can_walk);
        },
        ender_entity_teleport: |context, entity, kind, from, target, cancel| {
            if !mod_api::__private::listened(mod_api::HookId::EnderEntityTeleport) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            mod_api::dispatch_ender_entity_teleport(&context, entity, kind, from, target, cancel);
        },
        fluid_flow: |context, fluid, pos, flow| {
            if !mod_api::__private::listened(mod_api::HookId::FluidFlow) {
                return;
            }
            let reader = horizon_client_render::api_context::LoopReader(context);
            let context = reader.context();
            mod_api::dispatch_fluid_flow(&context, fluid, pos, flow);
        },
        sound_type: crate::game::native_block_sounds::sound_type,
        sound_type_v2: crate::game::native_block_sounds::sound_type_v2,
        can_grindstone_repair: crate::game::native_item_menu_parts::can_grindstone_repair,
        is_combine_repairable: crate::game::native_item_menu_parts::is_combine_repairable,
        can_fit_inside_container_items:
            crate::game::native_item_menu_parts::can_fit_inside_container_items,
        crafting_recipe_choice_listens: crate::game::native_recipe_choice::listens,
        crafting_recipe_choice: crate::game::native_recipe_choice::choose,
        max_stack_size: crate::game::native_item_menu_parts::max_stack_size,
    }) {
        log::warn!("Native client hooks already installed; keeping the first callbacks");
    }
}

/// The JVM raises its open-file limit to the hard limit as it starts
/// (`-XX:+MaxFDLimit`, on by default), so a vanilla server may hold as many
/// sockets and region files as the host allows, not the soft default (often
/// 1024 in a container). The same here; macOS caps it at `OPEN_MAX`, as the
/// JVM does there.
fn raise_open_file_limit() {
    #[cfg(unix)]
    {
        use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
        let limit = getrlimit(Resource::Nofile);
        let hard = if cfg!(target_os = "macos") {
            Some(limit.maximum.map_or(10_240, |h| h.min(10_240)))
        } else {
            limit.maximum
        };
        let raised = match (limit.current, hard) {
            (Some(soft), Some(hard)) => hard > soft,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if raised {
            let to = Rlimit {
                current: hard,
                maximum: limit.maximum,
            };
            match setrlimit(Resource::Nofile, to) {
                Ok(()) => log::info!(
                    "Open file limit raised from {:?} to {hard:?}",
                    limit.current
                ),
                Err(e) => log::warn!("Open file limit stays at {:?}: {e}", limit.current),
            }
        }
    }
}

#[cfg(test)]
mod installation_tests {
    #[test]
    fn refused_install_names_all_mods_and_only_failed_targets() {
        assert_eq!(
            super::installation_refusals(&[
                ("game::tick", &["first", "second"], false),
                ("game::other", &["third"], true)
            ]),
            vec![
                "Horizon: first, second: game::tick: a patched copy was already installed; the game was not started"
            ]
        );
        assert!(super::installation_refusals(&[]).is_empty());
    }
}
