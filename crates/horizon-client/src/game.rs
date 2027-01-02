//! The playable game loop: streaming world, player simulation at 20 ticks/s,
//! block interaction, inventory and HUD.
use key_codes::{
    container_key_clones, drop_held_behind_dialog, follow_named_keymap, gameplay_has_keyboard,
    glfw_button, glfw_modifiers, keyboard_button,
};
use loading_screen::{
    App, Loading, leave_fullscreen_after, missing_resources, run_event_loop,
    unclean_start_recovery, window_size,
};
use motion_ids::{motion_at, motion_block_entity};
#[cfg(any(test, feature = "commands-bench", feature = "mob-tick-bench"))]
use resource_load::load_resources;
use resource_load::{
    Progress, launch_world, named_scope, owns_device_loss_marker, synchronous_startup,
};
/// The content tables the world plays with, as field-level borrows: the
/// world's data packs' over the game's own. The `Game::items`/`recipes`/
/// `stations` methods read the same tables, but taking `&self` blocks a
/// `&mut self.…` in the same scope; these expand to a match on the fields,
/// which borrows stay disjoint from.
macro_rules! world_items {
    ($s:ident) => {
        match (&$s.server_items, &$s.world_tables) {
            (Some(items), _) => &**items,
            (None, Some(t)) => &t.items,
            (None, None) => $s.res.items(),
        }
    };
}
/// As `Game::native_tag_items`, with disjoint borrows for in-write level views.
/// A client's gameplay items are not its server-published tag snapshot.
macro_rules! world_tag_items {
    ($s:ident) => {
        if $s.options.execution_role.is_client() {
            $s.remote.as_ref().and_then(|remote| remote.tags.as_ref())
        } else if $s.session_lock.is_some() || $s.regions.worker {
            // collect_region_games copies the server's published tables before
            // marking a worker. Only the server's main game holds the lock.
            Some(world_items!($s))
        } else {
            None
        }
    };
}
macro_rules! world_movement {
    ($s:ident) => {
        match (&$s.server_motion, &$s.world_tables) {
            (Some(s), _) => &s.movement,
            (None, Some(t)) => &t.movement,
            (None, None) => &$s.motion.blocks,
        }
    };
}
macro_rules! world_climbing {
    ($s:ident) => {
        match (&$s.server_motion, &$s.world_tables) {
            (Some(s), _) => &s.climbing,
            (None, Some(t)) => &t.climbing,
            (None, None) => &$s.motion.climbing,
        }
    };
}
macro_rules! world_recipes {
    ($s:ident) => {
        match &$s.world_tables {
            Some(t) => &t.recipes,
            None => $s.res.recipes(),
        }
    };
}
macro_rules! world_stations {
    ($s:ident) => {
        match &$s.world_tables {
            Some(t) => &t.stations,
            None => $s.res.stations(),
        }
    };
}
macro_rules! world_providers {
    ($s:ident) => {
        match &$s.world_tables {
            Some(t) => &t.providers,
            None => $s.res.providers(),
        }
    };
}
/// The biome table the world plays with (`Game::biomes`), as a field-level
/// borrow: the world's packs' over the game's own.
macro_rules! world_biomes {
    ($s:expr) => {
        match &$s.world_biomes {
            Some(b) => b,
            None => $s.res.biomes(),
        }
    };
}
/// Converts a wire/protocol signed entity id to its bit-exact `u32` form.
pub(in crate::game) const fn wire_entity_id_to_u32(id: i32) -> u32 {
    u32::from_ne_bytes(id.to_ne_bytes())
}

/// Converts a `u32` entity id to its bit-exact wire/protocol `i32` form.
pub(in crate::game) const fn entity_id_to_wire(id: u32) -> i32 {
    i32::from_ne_bytes(id.to_ne_bytes())
}

/// The world's packs' content files, as a field-level borrow (see the macros).
fn pack_files(world_tables: &Option<Arc<WorldTables>>) -> horizon_world::loot::PackOverlay<'_> {
    match world_tables {
        Some(t) => horizon_world::loot::PackOverlay {
            conditions: &t.conditions,
            files: &t.files,
            hidden: &t.filters,
        },
        None => horizon_world::loot::PackOverlay::NONE,
    }
}
include!(concat!(env!("OUT_DIR"), "/game_modules.rs"));
pub(crate) use inventory_add::{inventory_add, place_whole_in_empty};
mod host;
mod native_hooks;
use editor_overlay::EditorOverlay;
use event_loop::EventLoopCtl;
use hand::interact_location;
pub(crate) use hit::Hit;
use horizon_client::random_source;
use loading_window::{
    build_renderer, loading_frame, loading_renderer, prepare_renderer_textures, start_game,
};
use resource_loader::{
    EntityModels, GameCpuResources, Loaded, LoaderMsg, PendingWorldEntry, WorldRestLoader,
    run_loading, write_report,
};
use window_handler::ClientQuit;
// `Action` here is the title screen's buttons (`title::Action`).
use self::api_values::TryIntoApi;
pub(crate) use api_values::{block_jump_factor, block_speed_factor, is_ladder};
pub(crate) use graphics_tuning::exit_if_supervisor_is_gone;
use horizon_client::actions::Action as Mapping;
use horizon_client::spans::{startup, time as span};
use horizon_client::{
    Result,
    assets::{Assets, RenderAssets},
    audio::Audio,
    biome::Biomes,
    block_entity_render::{
        self, BlockEntityRenderer, Scene as BlockEntityScene, SkullWorld, StaticCacheFrameStats,
        StaticSectionSnapshot, StillSkullFrame,
    },
    blocks::{BlockFacts, Fluid},
    clock::FixedStep,
    collisions,
    containers::{BlockEntity, Providers},
    crafting::Recipes,
    creative::{Creative, Names},
    entities::{Experience, ExperienceOrb, ItemEntity},
    environment::Environment,
    first_person::{Hand, SwingAnimation},
    furnace::FurnaceCooking,
    gfx::{Frame, Renderer},
    graphics::{EntityCullingMode, GraphicsApi},
    hud::{HudAtlas, HudBatch, HudGlyphScratch, rgba},
    hud_layout, hud_overlays,
    items::{ItemStack, Items},
    keymapping::{KeyAction, SNEAK, SPRINT},
    light::LightTables,
    mesher::{MeshTables, Vertex},
    mobs::{Mob, MobType, MobTypes},
    models,
    motion::{MotionResources, PlayerMotion},
    mouse::{LookOptions, MouseLook},
    particles::Particle,
    save::{Level, Persistent, SaveDir},
    settings::Settings,
    spans,
    sprint::Keys,
    streaming::{Streaming, WorkerContext},
    testgen::TestTerrain,
    title::{Action, Title},
    vanillagen::VanillaTerrain,
    world::World,
};
use horizon_client::{fast_hash::FxHashMap, held::Source};
use horizon_core::{
    biome::{BiomeZoom, obfuscate_seed},
    geometry::{Aabb, Direction},
    position::BlockPos,
};
use horizon_core::{geometry::Vec3, random::RandomSource};
use horizon_mod_package::selection::{Argument, LaunchArguments};
pub(crate) use launch_options::Options;
pub use native_block_entity_draw::BlockEntityDraw;
pub use native_claimed_items::{HeldItemSlot, ModEvent};
pub use native_components::NativeComponentError;
pub use native_configs::ConfigFile;
pub use native_data_maps::DataMapType;
pub use native_hooks::{PhantomSpawnResult, Shake, SleepProblem};
pub use native_mob_draw::{MobRender, PlayerRender};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
        mpsc::{Receiver, TryRecvError},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    error::EventLoopError,
    event::{DeviceEvent, DeviceId, ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{CursorGrabMode, CustomCursor, Window, WindowId},
};
use {
    horizon_core::dimension::Dimension as LevelDimension,
    horizon_world::{
        block_collision::BlockCollisionRegistry,
        collision_context::{CollisionContext, CollisionEntity, CollisionItem},
        entity_move::{MovementRecord, MoverType},
        entity_obstruction::{EntityIdentity, EntityObstructionWorld, ObstructionEntity},
        fluid::FluidState,
        level::{
            Behaviours, BucketContent, EntityQuery, Landing, LevelAccess, LevelEvent, PlaceContext,
            PlaceOutcome, PlacementContext, PlacementSource, PlayerContext, PlayerEffect,
            RandomTickMaskUpdate, Ticks, flags as level_flags,
        },
        registry::BlockStateId,
    },
};

/// A frame's finished meshes up to this many upload at once, unqueued.
const AUTO_UPLOADS_AT_ONCE: usize = 8;
#[cfg(test)]
thread_local! {
    /// A test sets this to run `Game::with_level_at_class` as plain `with_level`, the reference its
    /// shortcut is compared with.
    static BUILD_LEVEL_AT_ANY_BLOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReplacedScreen {
    Stock(Screen),
    /// A title mode (its screen id) covered by a mod screen.
    Title(&'static str),
}

impl ReplacedScreen {
    fn id(self) -> &'static str {
        match self {
            Self::Stock(screen) => screen.id(),
            Self::Title(id) => id,
        }
    }

    fn is_pause_screen(self) -> bool {
        match self {
            Self::Stock(screen) => screen.is_pause_screen(),
            Self::Title(_) => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Playing,
    GameModeSwitcher,
    /// A registered overlay screen (`horizon_hooks::screens`) drawn over the world, not pausing.
    /// Its id is the registered screen's `OverlayScreen::id`.
    Overlay(&'static str),
    Paused,
    Options,
    Chat,
    Creative,
    Inventory,
    Dead,
    /// The Statistics screen.
    Stats,
    /// The Advancements screen.
    Advancements,
    /// WorldOptionsScreen (game/network/lan_screen.rs).
    WorldOptions,
    /// Play with Friends, from the pause menu's Friends button
    /// (`friends_screen`, game/network/friends.rs).
    Friends,
    /// `SocialInteractionsScreen` (`social_screen`, game/network/social.rs).
    Social,
    /// CommandBlockEditScreen (game/administration/command_blocks.rs).
    CommandBlock,
    /// A game master block's edit screen (game/interface/block_editor.rs).
    BlockEditor,
    /// ServerLinksDialogScreen: a server's links (game/network/server_links.rs).
    ServerLinks,
    /// ConfirmLinkScreen for a server link (game/network/server_links.rs).
    ConfirmLink,
    /// DialogScreen.WarningScreen: the note about custom screens.
    DialogWarning,
    /// A demo server's intro popup, `ClientPacketListener.openDemoIntroScreen`
    /// (game/network/demo_intro.rs).
    DemoIntro,
    /// WinScreen: the end poem and the credits (game/interface/win.rs).
    Win,
    /// DebugOptionsScreen, F3+F6 (game/interface/debug_options.rs).
    DebugOptions,
    /// A screen of a native mod's own (`mod_screen_open`): it draws and
    /// takes its input through the screen hooks.
    Mod,
    /// PvP & HUD's widget editor (game/interface/hud_editor.rs).
    HudEditor,
    /// The touch layout editor (game/interface/touch_editor.rs).
    TouchEditor,
}
impl Screen {
    /// The id native mods see for this screen (`ScreenView.id`, the
    /// `screen_render_post` hook): one per variant, and a hook's contract, so
    /// it stays the same from release to release. A new variant must add one.
    fn id(self) -> &'static str {
        match self {
            Screen::Playing => "playing",
            Screen::GameModeSwitcher => "game_mode_switcher",
            Screen::Overlay(id) => id,
            Screen::Paused => "paused",
            Screen::Options => "options",
            Screen::Chat => "chat",
            Screen::Creative => "creative",
            Screen::Inventory => "inventory",
            Screen::Dead => "dead",
            Screen::Stats => "stats",
            Screen::Advancements => "advancements",
            Screen::WorldOptions => "world_options",
            Screen::Friends => "friends",
            Screen::Social => "social",
            Screen::CommandBlock => "command_block",
            Screen::BlockEditor => "block_editor",
            Screen::ServerLinks => "server_links",
            Screen::ConfirmLink => "confirm_link",
            Screen::DialogWarning => "dialog_warning",
            Screen::DemoIntro => "demo_intro",
            Screen::Win => "win",
            Screen::DebugOptions => "debug_options",
            Screen::Mod => "mod",
            Screen::HudEditor => "hud_editor",
            Screen::TouchEditor => "touch_editor",
        }
    }
}
/// The vanilla `state` a `transformer` table entry offers to `ability`: hoe and
/// shovel tables have one action each; the axe's strip, scrape and wax-off lists
/// are one untagged list in `BlockTransformers.bootstrap`, so its particle names it.
fn vanilla_tool_state(
    transformer: &str,
    particle: &str,
    ability: mod_api::ToolAbility,
    state: BlockStateId,
) -> Option<BlockStateId> {
    use mod_api::ToolAbility::*;
    let action = match transformer {
        "minecraft:axe" => match particle {
            "scrape" => AxeScrape,
            "wax_off" => AxeWaxOff,
            _ => AxeStrip,
        },
        "minecraft:shovel" => ShovelFlatten,
        "minecraft:hoe" => HoeTill,
        _ => return None,
    };
    (action == ability).then_some(state)
}

struct Mining {
    pos: [i32; 3],
    progress: f32,
    /// The latest destroy-speed query, reused for server crack feedback.
    per_tick: f32,
    ticks: u32,
}
impl Mining {
    fn stage(&self) -> Option<u8> {
        (self.progress > 0.0).then(|| ((self.progress * 10.0) as u8).min(9))
    }
}
pub(crate) type BlockTransform = (
    BlockStateId,
    String,
    Option<String>,
    u32,
    String,
    String,
    String,
    bool,
    bool,
);

#[derive(Clone, Copy)]
struct TransformContext<'a> {
    world: &'a World,
    player: Option<u32>,
    hand: mod_api::Hand,
    blocking: bool,
    simulated: bool,
}

/// What a falling block's tick did (`FallingBlockEntity.tick`).
enum FallStep {
    Falling,
    Gone,
    /// Gave up falling: drops itself as an item here.
    Dropped(Vec3),
    /// Hit the ground in this block.
    Landed([i32; 3]),
}
/// A guest's right click comes as one packet per hand and part
/// (`Minecraft.startUseItem`): `ServerGamePacketListenerImpl.handleUseItemOn`
/// does the block's and `ItemStack.useOn`'s part, `handleUseItem` the
/// item's own (`Item.use`). Running both for either would use the item twice.
#[derive(Clone, Copy)]
enum GuestUse {
    OnBlock(Hand),
    Item(Hand),
    /// `handleInteract`: `Player.interactOn` with the hand, nothing else (the
    /// client sends UseItem itself when the entity passed), on the entity the
    /// packet named: `ServerGamePacketListenerImpl.handleInteract` resolves
    /// `packet.entityId()` once and range checks it, so the click never picks
    /// an entity again from the view.
    Entity(Hand, InteractTarget),
}
/// The entity an interact packet names and where its client clicked it (the
/// packet's location, measured from the entity's position): what
/// `ServerGamePacketListenerImpl.handleInteract` takes from
/// `ServerboundInteractPacket` and hands to `Player.interactOn`, which passes
/// the point on to `interactAt`.
#[derive(Clone, Copy)]
struct InteractTarget {
    id: i32,
    location: [f64; 3],
}

/// The client world as seen by the vanilla block-behaviour library.
struct LevelViewSnapshots<'a> {
    player_box: Option<([f64; 3], [f64; 3])>,
    guest_boxes: Vec<([f64; 3], [f64; 3])>,
    building_player_boxes: Option<Vec<([f64; 3], [f64; 3])>>,
    player_collision: Option<PlayerCollision>,
    cart_boxes: Vec<([f64; 3], [f64; 3])>,
    arrow_boxes: Vec<([f64; 3], [f64; 3])>,
    fire_players: Vec<[f64; 3]>,
    trigger_hooks: Vec<(Aabb, bool)>,
    trigger_extras: Vec<Aabb>,
    open_containers: &'a [(i32, i32, i32)],
    golem_chests: &'a [(i32, i32, i32)],
}

/// Block-entity work that follows both a parked level and a worker's chunks.
#[derive(Default)]
struct BlockActivity {
    hoppers: FxHashMap<(i32, i32, i32), machines::HopperState>,
    /// `ContainerOpenersCounter`, including both the host and guests.
    lid_openers: HashMap<(i32, i32, i32), i32>,
    /// Lecterns whose page-turn pulse is running (ticks left).
    lectern_pulses: Vec<((i32, i32, i32), i32)>,
}

impl BlockActivity {
    fn absorb(&mut self, region: &mut Self) {
        self.hoppers.extend(region.hoppers.drain());
        self.lid_openers.extend(region.lid_openers.drain());
        self.lectern_pulses.append(&mut region.lectern_pulses);
    }
}

struct GameLevel<'w> {
    provenance_mint: Option<provenance_mint::MintHost<'w>>,
    cake_probe: bool,
    cake_requested: std::cell::Cell<bool>,
    cake_answer: Option<bool>,
    /// The stack being placed (`BlockPlaceContext.getItemInHand`), for `can_be_replaced`.
    placed_stack: Option<ItemStack>,
    api_level: Option<mod_api::LevelRef>,
    positions: piston_carry_state::PositionState<'w>,
    border: &'w horizon_core::geometry::border::BorderGeometry,
    world: &'w mut World,
    /// `ClientLevel.random` (`particles.level_random`), lent to client-side hooks.
    client_random: &'w mut horizon_core::random::LegacyRandom,
    command_block_transition: Option<command_blocks::CommandBlockTransition>,
    redstone_experiments: bool,
    exploits: horizon_server_files::exploits::Exploits,
    facts: &'w BlockFacts,
    collision: &'w BlockCollisionRegistry,
    events: &'w mut Vec<LevelEvent>,
    queued_explosions: &'w mut VecDeque<QueuedExplosion>,
    dimension: LevelDimension,
    darken: i32,
    /// The environment of the level's dimension (`SUN_ANGLE`).
    environment: &'w Environment,
    /// The named clocks' total ticks this tick (`ClockManager.getTotalTicks`),
    /// for the level's timeline environment attributes.
    clock_times: Vec<(&'w str, i64)>,
    /// The number providers a loot roll may name.
    int_providers: Arc<HashMap<String, serde_json::Value>>,
    float_providers: Arc<HashMap<String, serde_json::Value>>,
    /// Level weather at the current tick, including partial transitions.
    weather_levels: (f32, f32),
    raining: bool,
    thundering: bool,
    /// The world's enabled feature flags as this side knows them (`LevelReader.enabledFeatures`).
    enabled_features: &'w std::sync::Arc<[String]>,
    player_box: Option<([f64; 3], [f64; 3])>,
    /// The LAN guests in this level who trigger blocks (not spectators).
    guest_boxes: Vec<([f64; 3], [f64; 3])>,
    /// Other players that block placement during a guest turn, including live
    /// ancestor bodies; None outside one, where `guest_boxes` are those players.
    building_player_boxes: Option<Vec<([f64; 3], [f64; 3])>>,
    player_collision: Option<PlayerCollision>,
    /// Minecart boxes (detector rails).
    cart_boxes: Vec<([f64; 3], [f64; 3])>,
    /// The item frames a comparator reads through a conductor.
    item_frames: &'w [horizon_client::entities::ItemFrame],
    /// The minecarts, in `cart_boxes` order, for a detector rail's comparator.
    carts: &'w mut horizon_client::join_seq::JoinList<minecarts::Minecart, false>,
    /// Arrow and thrown trident boxes (wooden buttons).
    arrow_boxes: Vec<([f64; 3], [f64; 3])>,
    /// Every entity on the walk; see `entity::for_each_entity`.
    other_entities: entity::EntityLists<'w>,
    /// End crystals, which aren't on the walk yet.
    crystals: &'w [dragon::Crystal],
    /// The fishing hooks here, which aren't on the walk either. None ignores
    /// block triggers, so each counts on a plate or tripwire. The flag says
    /// whether it also reaches `entityInside` (`applyEffectsFromBlocks`): not
    /// a hook on an entity, whose tick skips that step.
    trigger_hooks: Vec<(Aabb, bool)>,
    /// The lightning bolts here: none ignores block triggers
    /// (`Entity.isIgnoringBlockTriggers`).
    trigger_extras: Vec<Aabb>,
    biomes: &'w Biomes,
    seed: i64,
    behaviours: &'w Behaviours,
    items: &'w Items,
    synced_tags: Option<horizon_protocol::registry::SyncedNames<'w>>,
    /// Cooking recipes' experience, which a removed furnace pays out.
    recipes: &'w horizon_client::crafting::Recipes,
    /// Container loot tables (`unpackLootTable`).
    loot: Option<std::sync::Arc<horizon_world::loot::LootData>>,
    registry: &'w horizon_world::registry::BlockRegistry,
    block_registries: &'w horizon_client::command::args::Registries,
    block_tables: native_block_states::BlockTables<'w>,
    rules: horizon_world::level::GameRules,
    /// `Difficulty.getId()` (peaceful 0 .. hard 3).
    difficulty: i32,
    /// The feet of the players who keep fire spreading around them: the local
    /// player and the LAN guests in this level, spectators aside.
    fire_players: Vec<[f64; 3]>,
    /// Block loot random sequences (`ServerLevel.getRandomSequence`).
    rand_sequences: &'w mut horizon_client::random_sequences::RandomSequences,
    pending: &'w mut spill::Pending,
    spill: &'w mut spill::Spill,
    /// Where the chunk tickets let blocks tick.
    tickets: horizon_client::ticket_levels::Levels,
    /// Restricts scheduled ticks to the command oracle's entity-ticking area.
    command_harness_scheduled_tick_range: bool,
    random_tick_sections: &'w mut horizon_client::random_tick_sections::RandomTickSections,
    /// Players with each chest open (a trapped chest's signal), also what a
    /// recount of the openers replaces (`ContainerOpenersCounter.recheckOpeners`).
    lid_openers: &'w mut HashMap<(i32, i32, i32), i32>,
    /// The containers players have open at this moment, by position: the local
    /// player's and the guests' (`getEntitiesWithContainerOpen`). A double
    /// chest is in it as both halves.
    open_containers: &'w [(i32, i32, i32)],
    /// The chests copper golems have open, a double chest as both halves. They
    /// keep their own count (`chest_openers`), so they stay out of `open_containers`.
    golem_chests: &'w [(i32, i32, i32)],
    /// `Level.isClientSide`: a client's copy of the level (a guest of a LAN
    /// world, a window on its server thread, a dedicated server's client).
    client_side: bool,
    /// Writes from client-side block behaviour (e.g. piston replay). The
    /// client host can read the level again once the adapter releases it.
    client_block_changes: Vec<(BlockPos, BlockStateId, BlockStateId)>,
    /// Only the integrated or dedicated server dispatches server observations.
    native_authoritative: bool,
    native_player: Option<u128>,
    /// The acting player's entity id, beside `native_player`.
    native_player_entity: Option<i32>,
    /// `Level.isDebug`: `setBlock` changes nothing.
    debug: bool,
    native_sounds: &'w mut Vec<creatures::NativeSound>,
    loop_context: &'w horizon_world::native_load_context::LoopContext,
    native_particles: &'w mut Vec<lan_particles::QueuedParticle>,
    sound_seeds: Option<&'w horizon_client::lan::hub::Hub>,
    drop_entity: Option<mod_api::EntityRef>,
    /// The block a mod's machine breaks and the tool it breaks it with
    /// (`native_machine_destroy_block`): `Block.dropResources` rolls that
    /// block's loot with the tool instead of with none. Neighbours that pop
    /// off because of the break drop as with no tool, as in vanilla.
    drop_tool: Option<((i32, i32, i32), Option<ItemStack>)>,
    /// Only this destroyed block has an entity as its loot `this` parameter.
    /// Neighbour/default/machine drops keep the no-entity context.
    drop_breaker_at: Option<BlockPos>,
    /// Where `Block.dropResources` puts the drops instead of popping them,
    /// while a mod's machine breaks a block (`native_machine_destroy_block`).
    drop_into: Option<Vec<ItemStack>>,
}
struct PlayerCollision {
    y: f64,
    descending: bool,
    fall_distance: f64,
    main_hand_item: Arc<str>,
    main_hand_count: i32,
    leather_boots: bool,
}
/// The boxes of the entities that block building, as obstruction candidates.
struct BuildingObstruction(Vec<Aabb>);
impl EntityObstructionWorld for BuildingObstruction {
    type Error = std::convert::Infallible;
    fn obstruction_candidates(
        &mut self,
        _excluded: Option<EntityIdentity>,
        bounds: Aabb,
    ) -> std::result::Result<Vec<ObstructionEntity>, Self::Error> {
        Ok(self
            .0
            .iter()
            .filter(|b| b.intersects(bounds))
            .enumerate()
            .map(|(i, &bounds)| ObstructionEntity {
                identity: EntityIdentity(i as u64),
                root_vehicle: EntityIdentity(i as u64),
                bounds,
                removed: false,
                spectator: false,
                blocks_building: true,
            })
            .collect())
    }
}
/// Whether a block's successful use is `InteractionResult.SUCCESS_SERVER`,
/// which a client does not predict: `useWithoutItem` of a bed, a light
/// block, a charged respawn anchor or a sign. Every other block use the
/// level answers with SUCCESS is `SUCCESS` (`SwingSource.PREDICTED`).
fn server_only_block_use(
    block: &horizon_items::blocks::StateFacts,
    branch: horizon_world::level::UseBranch,
) -> bool {
    branch == horizon_world::level::UseBranch::WithoutItem
        && [
            "AbstractBedBlock",
            "LightBlock",
            "RespawnAnchorBlock",
            "SignBlock",
        ]
        .iter()
        .any(|class| block.has_class(class))
}
impl GameLevel<'_> {
    /// `LilyPadBlock.entityInside`: the boxes of the boats that can break a pad.
    fn boat_trigger_boxes(&self) -> impl Iterator<Item = Aabb> + '_ {
        self.entities().boats.iter().map(boats::Boat::bounds)
    }
    /// Boat positions gate entity ticking; their bounds determine lily pad collisions.
    fn boat_trigger_boxes_with_positions(&self) -> impl Iterator<Item = (Vec3, Aabb)> + '_ {
        self.entities()
            .boats
            .iter()
            .zip(self.boat_trigger_boxes())
            .map(|(boat, bounds)| (boat.position, bounds))
    }
    /// How many entities in `area` press plates and tripwires, or with
    /// `LIVING` only the living ones; a constant so a list of other kinds
    /// compiles to no loop at all.
    fn count_triggers<const LIVING: bool>(&self, area: Aabb) -> usize {
        use entity::{Entity as _, for_each_entity};
        let mut count = 0;
        for_each_entity!(self.entities(), entity => {
            if (!LIVING || entity.is_living())
                && entity.triggers_blocks()
                && area.intersects(entity.bounds())
            {
                count += 1;
            }
        });
        count
    }
    /// Every entity box that blocks building: the players who aren't
    /// spectators, the minecarts and the `Blockers` (a removed mob or a marker
    /// armor stand, whose box is empty, doesn't).
    fn building_blocker_boxes(&self) -> Vec<Aabb> {
        let boxed = |(lo, hi): &([f64; 3], [f64; 3])| {
            Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            )
        };
        let b = self.entities();
        self.player_box
            .iter()
            .chain(
                self.building_player_boxes
                    .as_ref()
                    .unwrap_or(&self.guest_boxes),
            )
            .chain(&self.cart_boxes)
            .map(boxed)
            .chain(b.mobs.iter().filter(|m| !m.removed).map(Mob::bounds))
            .chain(
                b.armor_stands
                    .iter()
                    .filter(|s| !s.marker)
                    .map(|s| s.bounds()),
            )
            .chain(b.boats.iter().map(boats::Boat::bounds))
            .chain(self.crystals.iter().map(dragon::Crystal::bounds))
            .chain(b.tnts.iter().map(tnt::PrimedTnt::bounds))
            .chain(b.falling.iter().map(|f| f.bounds()))
            .collect()
    }
}
/// A landing's block game event, emitted after its world write is applied.
struct LandingVibration {
    event: &'static str,
    position: BlockPos,
    state: BlockStateId,
    from_entity: bool,
}

/// FallingBlockEntity carrying a block state.
#[derive(Clone, Debug)]
struct FallingBlock {
    attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    /// `Entity.yRot` and `xRot` (`/tp`, `/data get ... Rotation`).
    pub rotation: [f32; 2],
    /// When it joined its list (`horizon_client::join_seq`); set by the list.
    pub(super) join: horizon_client::join_seq::JoinSeq,
    /// Its entity id: from the entity counter on the server, the server's on a client.
    id: u32,
    /// `Entity.random`, already advanced past the two UUID longs.
    random: horizon_core::random::EntityRandom,
    state: BlockStateId,
    /// `DATA_START_POS`: spawn position used to select weighted block models.
    start_pos: BlockPos,
    position: Vec3,
    previous: Vec3,
    velocity: Vec3,
    /// `FallingBlockEntity.time`: signed, a save can start it below zero.
    age: i32,
    /// `Entity.isNoGravity`.
    no_gravity: bool,
    /// `FallingBlockEntity.tick` handles portals after moving, before landing.
    portal: horizon_client::nether_portal::PortalState,
    /// `FallingBlockEntity.dropItem`.
    drop_item: bool,
    /// `Entity.fallDistance` (powder snow holds a block that fell far at 0.9).
    fall_distance: f64,
    /// `Entity.onGround`: whether its last move was stopped going down.
    on_ground: bool,
    support: horizon_world::ground_support::GroundState,
    /// `Entity.stuckSpeedMultiplier`: a cobweb it is in scales its next move.
    stuck: Vec3,
    /// `EntityFluidInteraction`'s water tracker: only `updateFluidInteraction` clears it and a
    /// falling block never calls that, so once it touched water its fall stays 0.
    touched_water: bool,
    damage: horizon_client::falling_block::Damage,
    /// The UUID and compound it was loaded with, kept while it moves.
    saved: Option<Box<([i32; 4], horizon_core::nbt::Tag)>>,
    /// What `entity_size` answered for its standing pose and vanilla size (`EntityEvent.Size`):
    /// `dims` and `bounds` use it while it holds.
    size_answer: Option<horizon_client::pose::SizeAnswer>,
}
horizon_mod_runtime::impl_attachment_lifetime!(FallingBlock);

impl FallingBlock {
    /// Vanilla `[width, height, eye_height]` (`EntityType.FALLING_BLOCK`).
    pub(in crate::game) fn vanilla_dims(&self) -> [f32; 3] {
        [0.98_f32, 0.98_f32, 0.98_f32 * 0.85_f32]
    }
    /// Effective `[width, height, eye_height]`, applying a holding `entity_size` answer.
    fn dims(&self) -> [f32; 3] {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .unwrap_or(vanilla)
    }
    fn eye_height(&self) -> f64 {
        f64::from(self.dims()[2])
    }
    fn bounds(&self) -> Aabb {
        let [w, h, _] = self.dims();
        let half = f64::from(w) / 2.0;
        let p = self.position;
        Aabb::new(
            Vec3::new(p.x - half, p.y, p.z - half),
            Vec3::new(p.x + half, p.y + f64::from(h), p.z + half),
        )
    }
    /// Where `FallingBlockRenderer` draws the block's model corner, `alpha`
    /// into the tick: centred on the entity, then moved by `offset`, the
    /// block's random model offset (`ModelBlockRenderer.tesselateBlock`:
    /// `BlockState.getOffset` of `BlockPos.containing(x, maxY, z)`), so a
    /// pointed dripstone keeps the place it hung at while it falls.
    fn model_origin(
        &self,
        alpha: f64,
        offset: impl Fn(BlockStateId, i32, i32) -> Option<[f64; 3]>,
    ) -> glam::DVec3 {
        let [dx, dy, dz] = offset(
            self.state,
            self.position.x.floor() as i32,
            self.position.z.floor() as i32,
        )
        .unwrap_or([0.0; 3]);
        glam::DVec3::new(
            self.previous.x + (self.position.x - self.previous.x) * alpha - 0.5 + dx,
            self.previous.y + (self.position.y - self.previous.y) * alpha + dy,
            self.previous.z + (self.position.z - self.previous.z) * alpha - 0.5 + dz,
        )
    }
}

/// `FallingBlockRenderer.shouldRender` drops a falling block whose own state is
/// the state of the cell it is in (`level.getBlockState(entity.blockPosition())`):
/// a `NoGravity` block, or one that has just landed, sits inside an identical
/// block, and vanilla draws no model for it.
fn falling_block_visible(state: BlockStateId, cell: BlockStateId) -> bool {
    state != cell
}

/// The data loaded once at startup and never changed: blocks, items,
/// recipes, biomes, mobs, collision and motion. Read-only and `Send + Sync`,
/// so the client and an integrated server thread can share one copy.
pub struct Resources {
    core: WorldCore,
    rest: std::sync::OnceLock<WorldRest>,
    /// Immutable reach flags share the lifetime of these facts, including across a resource reload.
    block_entity_reach: std::sync::OnceLock<Arc<[u8]>>,
}

struct WorldCore {
    item_data: Arc<horizon_world::item_defaults::ItemData>,
    facts: BlockFacts,
    biomes: Arc<Biomes>,
    environment: Environment,
    collision: Arc<BlockCollisionRegistry>,
    motion: MotionResources,
    suffocation: horizon_world::suffocation::SuffocationRegistry,
    spawn_registries: horizon_client::mobs::finalize::SpawnRegistries,
    threads: usize,
}

struct WorldRest {
    table_inputs: WorldTableInputs,
    items: Arc<Items>,
    recipes: Arc<Recipes>,
    transformers: horizon_client::block_transform::Transformers,
    dispense_behaviors: horizon_client::dispense_behavior::Behaviors,
    mob_types: HashMap<String, Arc<MobType>>,
    raid_waves: [Arc<[(String, u8)]>; 8],
    spawn_mob_types: horizon_client::fast_hash::FxHashMap<
        String,
        horizon_client::mobs::spawn_selection::MobType,
    >,
    mob_data: horizon_client::mobs::MobData,
    providers: Providers,
    block_entity_render: BlockEntityRenderer,
    animate: horizon_client::animate_tick::AnimateTables,
    fog: horizon_client::fog::FogTables,
    music: horizon_client::music::MusicTables,
    ambient: horizon_client::ambience::AmbientTables,
    nether_environment: Environment,
    end_environment: Environment,
    behaviours: Behaviours,
    /// The player model's right and left arms.
    player_arm: [Option<horizon_client::mobs::Part>; 2],
    /// The slim model's right and left arms (3 pixels wide).
    player_arm_slim: [Option<horizon_client::mobs::Part>; 2],
    player_type: Option<Arc<horizon_client::mobs::MobType>>,
    /// `SpinAttackEffectModel` (Riptide's spinning boxes).
    spin_attack: Option<horizon_client::mobs::Part>,
    stations: Arc<horizon_client::stations::StationData>,
}

struct WorldTableInputs {
    root: PathBuf,
    content: horizon_assets::resource_source::ResourceSource,
    /// Whether the vanilla network recipe memo can serve this content layer.
    content_is_inert: bool,
    conditions: horizon_world::conditions::LoadConditions,
    registry: horizon_world::registry::BlockRegistry,
    recipes_use_class_tags: bool,
    /// The tables hold what a mod enabled at this load put there; one disabled since would
    /// leave it in them.
    mods_shape_recipes: bool,
}

/// Movement and climbing state tables rebound from `server_items` (remote
/// `ClientboundUpdateTagsPacket` overrides, matching `world_items!`).
struct ServerMotionTables {
    movement: horizon_world::movement_properties::BoundMovementProperties,
    climbing: horizon_world::climbing::ClimbingRegistry,
}

/// The content tables a world's data packs change, loaded when the world
/// opens and on `/reload`: `ReloadableServerResources` loads a server's
/// recipes, loot tables and tags from the world's pack stack, over the
/// resource root's own. A matching startup load can provide shared tables
/// while the world retains its own registry bindings.
struct WorldTables {
    bound: Arc<world_entry::BoundWorld>,
    conditions: horizon_world::conditions::LoadConditions,
    movement: horizon_world::movement_properties::BoundMovementProperties,
    climbing: horizon_world::climbing::ClimbingRegistry,
    suffocation: horizon_world::suffocation::SuffocationRegistry,
    /// The pack files the tables were built from (a native mod's among
    /// them), for the advancement tree reload and the loot data.
    files: Vec<(String, Vec<Vec<u8>>)>,
    /// The enabled packs' `pack.mcmeta` filters: what they hide of the
    /// resource root's own data (`PackOverlay::hidden`).
    filters: Vec<horizon_world::pack_filter::PackFilter>,
    items: Arc<Items>,
    recipes: Arc<Recipes>,
    stations: Arc<horizon_client::stations::StationData>,
    /// The world's context number providers, loaded with the world's pack
    /// overlay over the resource root's own.
    providers: Providers,
    reload_sources: Option<Arc<horizon_client::crafting::ResolvedSources>>,
    /// The values of the data map types native mods registered (`native_data_map_types`).
    data_maps: native_data_maps::DataMaps,
    /// The entity type, biome, structure, damage type and villager type tags (`TagLoader.loadTagsForExistingRegistries`).
    pack_tags: HashMap<&'static str, HashMap<String, HashSet<String>>>,
    painting_variants: paintings::PaintingVariants,
    /// The mob variant registries with the packs' entries over the game's own
    /// (`RegistryDataLoader.WORLDGEN_REGISTRIES`): read when the world opens and
    /// kept through `/reload`, as vanilla freezes them with the server.
    spawn_registries: Arc<horizon_client::mobs::finalize::SpawnRegistries>,
}

struct PreparedParts {
    block_states: Arc<api_values::block_state::Index>,
    tags: HashMap<String, HashSet<mod_api::BlockKey>>,
    parts: Option<mod_api::Parts>,
    cauldrons: Arc<cauldron_interactions::Table>,
}
use condition_reload_state::PreparedWorldReload;

impl WorldTables {
    /// The registries [`WorldTables::pack_tags`] holds.
    const PACK_TAG_REGISTRIES: [&'static str; 6] = [
        "entity_type",
        "worldgen/biome",
        "worldgen/structure",
        "damage_type",
        // What a `minecraft:villager/variant` predicate's holder set names.
        "villager_type",
        // What a `minecraft:jukebox_playable` predicate's `song` names.
        "jukebox_song",
    ];
}

/// The equipment slot of `armor[index]`: head, chest, legs, feet.
/// `doHurtEquipment`'s `durabilityDamage` before the cast to int: `max(1, damage / 4)`.
pub(super) fn durability_damage(damage: f32) -> f32 {
    (damage / 4.0).max(1.0)
}
/// The durability damage a mod left for `slot` (`mod_api::ArmorHurt::new_damage`, cast to int
/// as vanilla casts it); an entry it removed keeps vanilla's `fallback`.
pub(super) fn answered_wear(
    entries: &[mod_api::ArmorHurt],
    slot: horizon_core::equipment_slot::EquipmentSlot,
    fallback: u32,
) -> u32 {
    entries
        .iter()
        .find(|e| e.slot == slot)
        .map_or(fallback, |e| e.new_damage as u32)
}

pub(super) fn armor_slot(index: usize) -> horizon_core::equipment_slot::EquipmentSlot {
    use horizon_core::equipment_slot::EquipmentSlot;
    match index {
        0 => EquipmentSlot::Head,
        1 => EquipmentSlot::Chest,
        2 => EquipmentSlot::Legs,
        _ => EquipmentSlot::Feet,
    }
}

pub use resource_tables::UiResources;

/// What a resource pack reload replaces (`Minecraft.reloadResourcePacks`):
/// block models and sprites with their meshing tables, item models,
/// translations and the textures read on the CPU. Each game holds its own;
/// cloning shares the loaded data.
#[derive(Clone)]
pub struct PackResources {
    source: horizon_assets::resource_source::ResourceSource,
    data_source: horizon_assets::resource_source::ResourceSource,
    data_changes: horizon_assets::resource_source::ResourceSource,
    additional_data: Arc<[Arc<horizon_client::datapack::DataPack>]>,
    assets: Arc<Assets>,
    block_registries: Arc<horizon_client::command::args::Registries>,
    render: Arc<RenderAssets>,
    context: Arc<WorkerContext>,
    layer_names: Arc<HashMap<u32, String>>,
    /// Item definitions, baked item models and special renderers.
    item_renderer: Arc<horizon_client::item_render::ItemRenderer>,
    names: Arc<Names>,
    /// clouds.png: (width, height, filled cells).
    clouds: Arc<(u32, u32, Vec<bool>)>,
    /// misc/forcefield.png: (width, height, RGBA) for the world border wall.
    forcefield: Arc<(u32, u32, Vec<u8>)>,
    /// Custom sky layers (OptiFine's `optifine/sky`) with their textures; none without them.
    custom_sky: Arc<dyn horizon_client::custom_sky::SkyLayers>,
    /// The overworld's, Nether's and End's attribute stacks with the packs' Polytone biome and
    /// dimension modifiers (#11486), when a pack has some: what the frame draws.
    environments: Option<Arc<[Environment; 3]>>,
    /// The packs' Polytone custom particles and block emitters (#11486), when a pack has some.
    polytone_particles: Option<Arc<horizon_client::particles::polytone::Registry>>,
    /// The packs' Polytone post chains (#11486), when a pack has some.
    polytone_post: Option<Arc<horizon_client::polytone_post::PolytonePost>>,
    /// The packs' Polytone custom colours (`polytone/colors.json`).
    polytone_colors: Arc<horizon_client::pack_palette::PackColors>,
    /// Whether any active local or server resource pack prevents leaf culling.
    pub(crate) packs_override_leaves: bool,
    /// The same check with the pack and reason for the graphics screen. The mesher's
    /// boolean above is also a field native mods can declare.
    leaf_culling: horizon_assets::resource_source::LeafCullingSupport,
}

/// A quick craft drag as the screen draws it: each dragged slot's count and
/// whether the slot caps it, and what stays in hand.
struct DragView {
    slots: HashMap<usize, (u32, bool)>,
    left: u32,
}
/// Ctrl+Q reads the physical keyboard, independently of sprint key mappings.
/// A chunk whose ticking future can complete (`ChunkMap.prepareTickingChunk`):
/// lit, with its neighbours loaded, as `postprocess_chunks` waits for.
fn ticking_chunk(world: &World, x: i32, z: i32) -> bool {
    let Some(center) = world.chunks.get(&(x, z)) else {
        return false;
    };
    center.lit && world.chunks.surrounded((x, z))
}
/// `TicketStorage.canTicketExpire` for a `PORTAL` ticket: its chunk's holder is
/// ready for saving once the futures of its level are done, the chunk lit and
/// its neighbours loaded out to one chunk at a ticking level
/// (`prepareTickingChunk`) and two at an entity-ticking one
/// (`prepareEntityTickingChunk`). The ticket's own level stands for the
/// holder's: the area it waits for is the one its own streaming loads, so not a neighbour
/// on ground another region has: that one never loads here, and the ticket would never end.
fn portal_ticket_can_expire(
    world: &World,
    streaming: &Streaming,
    ticket: &horizon_client::ticket_levels::PortalTicket,
) -> bool {
    let r = timed_ticket_reach(ticket);
    let (x, z) = ticket.chunk;
    world.chunks.get(&(x, z)).is_some_and(|c| c.lit)
        && (-r..=r).all(|dz| {
            (-r..=r).all(|dx| {
                let near = (x + dx, z + dz);
                world.chunks.contains_key(&near) || !streaming.may_hold(near)
            })
        })
}
/// How far around its chunk a timed ticket waits for the neighbours to load.
fn timed_ticket_reach(ticket: &horizon_client::ticket_levels::PortalTicket) -> i32 {
    use horizon_client::ticket_levels::{BLOCK_TICKING, ENTITY_TICKING};
    match ticket.level {
        l if l <= i32::from(ENTITY_TICKING) => 2,
        l if l == i32::from(BLOCK_TICKING) => 1,
        _ => 0,
    }
}
/// `TicketStorage.canTicketExpire` for a timed ticket. `ChunkHolder.isReadyForSaving` asks
/// whether the chunk's futures are done, not whether they succeeded, so the ticket of a failed
/// load counts down too. It would never end otherwise: it keeps its chunks asked for, and the
/// streamer retries a failed one only once nothing does.
fn timed_ticket_can_expire(
    world: &World,
    streaming: &Streaming,
    ticket: &horizon_client::ticket_levels::PortalTicket,
) -> bool {
    portal_ticket_can_expire(world, streaming, ticket)
        || streaming.load_failed(world, ticket.chunk, timed_ticket_reach(ticket))
}
/// Key events carry the scancode's US-layout code, which ignores XKB options like
/// `caps:swapescape`. For the keys whose meaning the keymap may remap, take the code
/// from the keysym the keymap resolved instead. This includes function keys on
/// remapped media rows; ordinary character bindings still use their physical key.
fn follow_keymap(event: &mut WindowEvent) {
    if let WindowEvent::KeyboardInput { event, .. } = event {
        follow_named_keymap(&event.logical_key, &mut event.physical_key);
    }
}

fn select_creative_tab(
    creative: &mut Creative,
    clicks: &mut horizon_client::container_screen::Clicks,
    tab: usize,
) {
    creative.select(tab);
    *clicks = Default::default();
    // Tabs are outside the panel; their release must not drop a carried stack.
    clicks.skip_release();
}

/// A press on a tab, and whether it selected it: `ItemTabButton` takes only the left button.
fn press_creative_tab(
    creative: &mut Creative,
    clicks: &mut horizon_client::container_screen::Clicks,
    tab: usize,
    right: bool,
) -> bool {
    if right {
        clicks.skip_release();
    } else {
        select_creative_tab(creative, clicks, tab);
    }
    !right
}

/// The icon the Select World list shows for the world in play
/// (`GameRenderer.tryTakeScreenshotIfNeeded`): its path in the save, and when
/// the last frame grab was asked for.
struct WorldIcon {
    path: PathBuf,
    last_attempt: Option<Instant>,
}

/// These broadcasts must wait with their dimension when another level ticks.
#[derive(Default)]
struct LevelOutbox {
    /// Level events of this tick for the guests, with their excluded source.
    events: Vec<QueuedLevelEvent>,
    /// Block events (position, b0, b1, state) and entity events (id, event) for the guests.
    block_events: Vec<([i32; 3], i32, i32, u32)>,
    entity_events: Vec<QueuedEntityEvent>,
    /// Successful crits (attacking guest, hit entity), queued while the hub is taken.
    critical_hits: Vec<(Option<u32>, i32, bool)>,
}

impl LevelOutbox {
    fn absorb(&mut self, region: &mut Self) {
        self.events.append(&mut region.events);
        self.block_events.append(&mut region.block_events);
        self.entity_events.append(&mut region.entity_events);
        self.critical_hits.append(&mut region.critical_hits);
    }
}

/// These queues follow the hub across a level swap. Global events already
/// name their source level. The other effects wait for the hub to be in hand.
#[derive(Default)]
struct HubOutbox {
    /// Jukebox level events 1010 (song name) and 1011 (`None`) for the guests;
    /// the song's network id is only known once the hub is in hand.
    songs: Vec<([i32; 3], Option<String>)>,
    cushion_breaks: Vec<(horizon_world::registry::BlockStateId, [f64; 3])>,
    /// Spear stabs that landed (the stabbing guest), queued while the hub is
    /// taken: `broadcastEntityEvent(player, 2)`.
    kinetic_hits: Vec<Option<u32>>,
    /// Global level events for every guest (`ServerLevel.globalLevelEvent`), with their level.
    global_events: Vec<(&'static str, i32, [i32; 3], i32)>,
}

impl HubOutbox {
    fn absorb(&mut self, region: &mut Self) {
        self.cushion_breaks.append(&mut region.cushion_breaks);
        self.songs.append(&mut region.songs);
        self.kinetic_hits.append(&mut region.kinetic_hits);
        self.global_events.append(&mut region.global_events);
    }
}

#[derive(Debug, PartialEq)]
struct QueuedLevelEvent {
    kind: i32,
    pos: [i32; 3],
    data: i32,
    source: Option<horizon_world::level::LevelEventPlayer>,
}

/// A blast a level write queued (`LevelWriteHost::explode`): it goes off as
/// `LevelRef::explode` would set it off when the write's level events play
/// (`process_level_events`), in the order queued.
struct QueuedExplosion {
    level: mod_api::LevelRef,
    source: Option<mod_api::EntityRef>,
    center: [f64; 3],
    radius: f32,
    fire: bool,
    interaction: mod_api::ExplosionInteraction,
    settings: mod_api::ExplosionSettings,
}

#[derive(Debug)]
struct QueuedEntityEvent {
    packet: (i32, i8),
    /// Connections eligible at broadcast when pairing or visibility is pending.
    viewers: Option<horizon_client::fast_hash::FxHashSet<u32>>,
}

/// Physical and scaled GUI dimensions last reported by `window_resize`.
#[derive(Clone, Copy, PartialEq)]
struct ResizeState {
    size: winit::dpi::PhysicalSize<u32>,
    gui_size: [u32; 2],
}

fn player_chunk(at: Vec3) -> (i32, i32) {
    ((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4)
}

impl ResizeState {
    /// Records `self` as the last report and says whether it differs from the previous one.
    fn differs_from(self, last: &mut Option<Self>) -> bool {
        last.replace(self) != Some(self)
    }
}

/// Temporary block-contact collections rebuilt on every server tick. Keeping
/// their backing storage on `Game` avoids reallocating them while the world is
/// ticking; the wrapper around `tick_blocks` restores the scratch even when a
/// phase returns an error.
#[derive(Default)]
struct TickScratch {
    ticking: Vec<(i32, i32)>,
    ticking_list: block_ticks::TickingList,
    inside: Vec<BlockPos>,
    standing: Vec<(BlockPos, bool, f64, u32)>,
    boat_cells: Vec<BlockPos>,
    touched: Vec<BlockPos>,
    crossed: Vec<BlockPos>,
    sensing: Vec<BlockPos>,
    rest: Vec<BlockPos>,
    later: Vec<BlockPos>,
    /// Per-chunk section palettes holding an entity-sensing block, and a big
    /// dripleaf: with no such block in a section, the `entity_inside` sweep
    /// reads nothing there. Each level keeps its own (`Game::swap_level`): one
    /// cache asked by two levels in turn reads every palette of both again.
    sensing_sections: horizon_client::portal_sections::PortalSections,
    dripleaf_sections: horizon_client::portal_sections::PortalSections,
}

#[cfg(feature = "horizon-extras")]
type LoadingOverlayLogo = [horizon_client::level_loading::LogoFill; 5];
#[cfg(not(feature = "horizon-extras"))]
type LoadingOverlayLogo = [horizon_client::level_loading::LogoFill; 0];

#[derive(Clone, Copy)]
enum LoadingOverlayPreview {
    Queued(Duration),
    Showing { start: Instant, duration: Duration },
    Closing,
}

#[derive(Default)]
struct LoadingOverlayPreviewInput {
    keys: HashSet<KeyCode>,
    buttons: HashSet<MouseButton>,
}

/// One block model as a falling or just-landed block draws it: nothing of it depends on the
/// entity, so it is worked out once per state and selected models.
struct FallingModel {
    /// The selected baked-model slots, which tell a state's models apart.
    slots: Vec<u32>,
    /// The drawn faces' vertices at the origin.
    vertices: Vec<Vertex>,
    /// A face is blended, so it has to be sorted with the rest of the frame's.
    blended: bool,
    /// The drawn faces' quads, in the vertices' order, which light each face of a landed
    /// block. None when such a block can't be an instance: blended, a tinted face (its colour
    /// depends on where it is), or more faces than a cube.
    faces: Option<Vec<horizon_client::models::catalog::BakedQuad>>,
}

/// Falling models by state and selected-model slot list, with a running
/// count of every entry so the total cap is checked in O(1) instead of
/// summing each state's list on every miss once the cap is reached.
#[derive(Default)]
struct FallingVertexCache {
    entries: HashMap<BlockStateId, Vec<FallingModel>>,
    total: usize,
}

impl FallingVertexCache {
    fn clear(&mut self) {
        self.entries.clear();
        self.total = 0;
    }
}

struct Game<'a> {
    /// What ticking by regions keeps (`regions.rs`).
    regions: regions::RegionState,
    /// Opt-in `[exploits]` toggles from `server.toml` (all `false` by default for 1:1 vanilla parity).
    pub(in crate::game) exploits: horizon_server_files::exploits::Exploits,
    /// Shared with an integrated server; `collision` and `motion` borrow from it.
    res: Arc<Resources>,
    rest_loader: Option<WorldRestLoader>,
    pending_entry: Option<PendingWorldEntry>,
    /// `DebugEntryChunkGeneration`'s `lastPos` and `result`: F3's `Density` line is sampled
    /// again only when the feet block (or the dimension) changes.
    debug_density: RefCell<debug_keys::DensityCache>,
    pending_pack_reload: bool,
    /// HDR, picked path and outcome at the last frame attempt, including a failed replacement
    /// (`follow_frame`).
    frame_attempted: render_settings::FrameAttempt,
    /// When `resourcepacks/` was last looked at for the open pack screen, and what it held
    /// (`watch_pack_folder`).
    pack_folder: Option<(
        std::time::Instant,
        Vec<(String, u64, Option<std::time::SystemTime>)>,
    )>,
    /// A pack reload staged on a worker (`LoadingOverlay`): the frame draws
    /// its progress and fades back to the screen after application.
    pack_reload: Option<packs::PackReload>,
    /// A mod hid the reload overlay in `reload_overlay` on the last frame it
    /// was consulted: the world or screen draws as usual and input stays
    /// live until the reload applies. Cleared when a reload starts or applies.
    reload_overlay_hidden: bool,
    /// Policy returned by `reload_overlay_v2` on the last frame it claimed.
    reload_overlay_v2_policy: Option<mod_api::ReloadOverlayReplacement>,
    /// The hiding mod's draw for the frame being built, merged onto its HUD
    /// in `prepare_frame_hud`; taken there, so a frame that never reaches it
    /// drops it with the next frame's clear.
    reload_overlay_draw: Option<HudBatch>,
    loading_overlay_preview: Cell<Option<LoadingOverlayPreview>>,
    loading_overlay_preview_finished: Cell<Option<Instant>>,
    loading_overlay_preview_policy: Cell<Option<mod_api::ReloadOverlayReplacement>>,
    loading_overlay_preview_input: LoadingOverlayPreviewInput,
    /// A server's resource packs (game/world/server_packs.rs).
    server_packs: server_packs::ServerPackState,
    /// `seenInsecureChatWarning` and its toast (game/network/insecure_chat.rs).
    insecure_chat: insecure_chat::InsecureChatWarning,
    /// The link a chat click or client mod asks to open (`ConfirmLinkScreen`).
    link_prompt: Option<String>,
    /// A client mod's `session_join` and its question (game/modding/native_session_join.rs).
    session_joins: native_session_join::SessionJoins,
    /// A link queued by `ClientHost::open_url` from a read-only hook, opened as
    /// `link_prompt` as soon as `&mut self` is available.
    pending_mod_link: std::cell::RefCell<Option<String>>,
    /// A command the player didn't type, waiting for their answer
    /// (game/network/remote_chat.rs).
    command_prompt: Option<remote_chat::CommandPrompt>,
    /// A server's Code of Conduct to accept (game/interface/code_of_conduct.rs).
    code_of_conduct: Option<code_of_conduct::Prompt>,
    dialogs: dialogs::DialogState,
    /// Single player's server while it loads its world (`Minecraft.doWorldLoad`).
    integrated_starting: Option<integrated::Starting>,
    /// Why the last world asked for did not open (`open_failed`), for the control
    /// socket's `open`; the title may show it later, or not at all, if a mod answers so.
    world_refused: Option<String>,
    world_renderer_ready: bool,
    collision: &'a BlockCollisionRegistry,
    motion: &'a MotionResources,
    /// This world's frozen damage definitions and reloadable tag snapshot.
    pub(super) health_resources: horizon_client::health::HealthResources,
    damage_tag_generation: u64,
    /// The registries native mods registered data map types for, as of the
    /// server tables' last build: what `data_maps_updated` fires for.
    data_map_registries: Vec<String>,
    /// This game's resource packs (`reload_packs` replaces them).
    pack: PackResources,
    /// The title and menu bundle (GUI atlas, font and panorama).
    gui: UiResources,
    instance_groups: std::cell::RefCell<native_instance_groups::InstanceGroupStorage>,
    prepared_world_texts: std::cell::RefCell<native_prepared_world_text::PreparedWorldTextStorage>,
    standalone_geometry: native_block_entity_draw::StandaloneGeometry,
    /// `FogRenderer`'s evolving state.
    fog: horizon_client::fog::FogState,
    screen_fx: horizon_client::screen_effects::ScreenEffects,
    /// `LocalPlayer.itemActivation`: the totem flying up to the screen.
    item_activation: horizon_client::item_activation::ItemActivation,
    weather_parameters: horizon_client::weather::ParameterCache,
    panorama_rotation: horizon_client::gfx::panorama::Rotation,
    world: World,
    /// The biome table the world plays with: the game's own with the world's
    /// packs over it (`Biomes::with_packs`), `None` before a world opens.
    world_biomes: Option<Arc<Biomes>>,
    /// `world_biomes` as the biome files made it, before `native_biome_colors`.
    world_biomes_base: Option<Arc<Biomes>>,
    streaming: Streaming,
    lod: Option<horizon_client::lod::Lod>,
    ending_lod: ending_lod::EndingLod,
    lod_request: Option<integrated::LodRequest>,
    lod_source_attempted: bool,
    lod_cache_invalidated: bool,
    lod_cache_validated: bool,
    /// Whether the next far terrain created should arm its world-entry
    /// first-load hold (`Lod::arm_first_load`).
    lod_first_load: bool,
    lod_observe: horizon_client::fast_hash::FxHashSet<(i32, i32)>,
    /// The server level far terrain keeps the chunks of.
    lod_level: Option<String>,
    /// Beacon beam sections kept after their chunk unloads, so far terrain
    /// LOD still draws their beams (`beacon_geometry` refreshes them).
    far_beacons: HashMap<(i32, i32, i32), Vec<(u32, i32)>>,
    /// The detail revision, centre and radius `Lod::update` last had covered for.
    lod_covered_at: Option<(u64, (i32, i32), i32)>,
    /// Whether the view's columns have all arrived, and how new it is: large
    /// translucent pages wait for both before they shrink (`set_terrain_loading`).
    view_arrival: horizon_client::streaming::ViewArrival,
    /// Whether the view's outermost columns are still on their way from a
    /// server, as the last `update_world` saw them (`ViewArrival::arriving`):
    /// `Streaming` cannot see columns the server has not sent yet.
    view_arriving: bool,
    /// A render distance went down: once the view settles (`update_world`),
    /// ask every thread's heap to give back the memory the peak held (#19332).
    release_when_settled: bool,
    /// The last update that unloaded columns while `release_when_settled` is set: the release
    /// waits for a quiet spell after it (`update_world`, #19332).
    release_last_unload: Option<Instant>,
    /// Last time the first single-player view was waiting for columns, until its workers
    /// give back their free pages. Armed once per join, even when the view never shrinks.
    release_after_join: Option<Instant>,
    /// When [`Game::trim_room`] last ran.
    trimmed_at: Instant,
    /// The far terrain distance `apply_settings` last applied: a smaller one
    /// arms the same settled release as a smaller render distance (#19332).
    applied_far_distance: u32,
    options: Options,
    /// Command parity uses the oracle's 5x5 ticking area for scheduled ticks too. Vanilla's
    /// normal simulation ticket intentionally leaves scheduled ticks one chunk farther out.
    command_harness_scheduled_tick_range: bool,
    player: Option<PlayerMotion>,
    spawn: Option<Vec3>,
    clock: FixedStep,
    previous_position: Vec3,
    /// `yRotO` / `xRotO` of the local player: the view at the start of the tick,
    /// moved by `Entity.turn` and a boat's `clampRotation` as the view is
    /// (`LocalPlayer.getRopeHoldPosition` eases the held lead from it).
    rope_rot_old: (f32, f32),
    eye: f32,
    previous_eye: f32,
    yaw: f32,
    pitch: f32,
    inventory: Vec<Option<ItemStack>>,
    selected: usize,
    carried: Option<ItemStack>,
    craft_grid: Vec<Option<ItemStack>>,
    /// What the local player's inventory menu holds in its 2x2 while an open crafting table has
    /// `craft_grid`: `Player.inventoryMenu` keeps its own grid behind another menu.
    parked_inventory_grid: [Option<ItemStack>; 4],
    craft_size: usize,
    /// The crafting table the 3x3 grid belongs to (`CraftingMenu.access`).
    craft_table: Option<[i32; 3]>,
    /// A quick craft drag over inventory slots: (button, game slots so far).
    inv_drag: Option<(i32, Vec<usize>)>,
    /// `AbstractContainerScreen`'s quick craft and skip-release state.
    inv_clicks: horizon_client::container_screen::Clicks,
    /// The Mouse Tweaks extra's drag and wheel (`tweaks`).
    /// The wheel and hovered slot of `BundleMouseActions`.
    bundle_mouse: bundles::BundleMouse,
    /// The last inventory click, for the double click that gathers a stack.
    last_inv_click: Option<(std::time::Instant, Option<usize>, bool)>,
    /// The pending double click (`doubleclick`): its release gathers or
    /// quick-moves (`mouseReleased`).
    inv_double_click: bool,
    /// `lastQuickMoved`: what the last Shift click moved, which a Shift
    /// double click moves every stack of.
    last_quick_moved: Option<ItemStack>,
    /// The slot and tick of a shift-click the mods declined, so one physical click asks `menu_quick_move` once.
    mod_quick_move_declined: Option<(usize, u64)>,
    /// Open container block entity, if any.
    container: Option<(i32, i32, i32)>,
    /// The open container and the slots it had when it opened:
    /// `Container.stillValid` holds only while every block entity the menu
    /// took is still there, so a half of a double chest (or the container)
    /// going away closes it.
    open_container_slots: Option<((i32, i32, i32), usize)>,
    /// Open workstation menu (enchanting table, anvil, ...).
    station: Option<stations::Station>,
    hovered_tooltip: Option<Box<stations::HoveredTooltip>>,
    /// Status effects and thrown potions (game/items/potions.rs).
    potions: potions::PotionState,
    scratch_slot: Option<ItemStack>,
    mining: Option<Mining>,
    /// The other players' cracks (`LevelRenderer.destroyingBlocks`): breaker id to the block,
    /// the stage (0..=9) and the game time it last changed.
    destroying: HashMap<i32, ([i32; 3], u8, i64)>,
    destroy_delay: u32,
    use_delay: u32,
    creative: bool,
    /// The game mode; `creative` mirrors `mode == Creative`.
    mode: horizon_client::command::args::GameMode,
    keys: horizon_client::held::HeldKeys,
    // Physical input is separate from remapped and toggled movement keys.
    physical_keys: HashSet<KeyCode>,
    /// Keys whose first press a mod cancelled (`key_mapping_pre`): their repeats are never held.
    rejected_keys: HashSet<KeyCode>,
    physical_buttons: HashSet<MouseButton>,
    /// Buttons as the window reported them, before Ctrl-click right-click
    /// emulation swaps Left for Right: what the physical-input queries read,
    /// so a held Ctrl+Left reports Left (a cancelled press keeps its entry
    /// until its release, unlike `physical_buttons`).
    raw_physical_buttons: HashSet<MouseButton>,
    agent_mouse_holds: [bool; 2],
    drag_button: Option<MouseButton>,
    /// Control + left click as a right click (macOS).
    right_click_emulation: horizon_client_input::mouse::RightClickEmulation,
    left: bool,
    right: bool,
    /// Hotbar slot whose current `key.use` hold was consumed by a block, entity, or
    /// non-shield item interaction, suppressing the Legacy 1.8.9 sword-blocking pose
    /// until `key.use` is released, a new press starts, the slot changes, or play ends.
    legacy_block_suppressed: Option<usize>,
    cursor: GuiPointer,
    /// The cursor icon the window shows (`widgets::take_cursor` each frame).
    cursor_icon: horizon_client::widgets::Cursor,
    /// A transparent one-pixel cursor used while the pointer is captured. Keeping an actual
    /// cursor selected prevents Windows from drawing a stale system cursor after reconnects.
    hidden_cursor: Option<CustomCursor>,
    captured: bool,
    /// Native grab mode used by winit. Linux window managers can drop the
    /// grab without a focus event, leaving `captured` true but stale.
    capture_mode: Option<CursorGrabMode>,
    /// The window held the pointer when it lost focus: the system lets a
    /// grabbed pointer go with the focus, and a window that comes back still
    /// wanting it takes it again (`MouseHandler.grabMouse`, whose grab
    /// outlives the window's focus).
    regrab_on_refocus: bool,
    /// The `mouse_grab_pre` hook is firing for a grab in progress: a listener
    /// that asks for the grab again does not fire it a second time.
    mouse_grab_hook_active: bool,
    /// Only the local player owning keyboard and mouse changes the native pointer.
    keyboard_mouse: bool,
    /// Offscreen rendering into a visible splitscreen window still accepts native input.
    split_window: bool,
    /// This view's corner in its shared window; cursor warps include the offset.
    view_at: [u32; 2],
    /// Splitscreen: what it draws over this player's view (its badge, questions, notices).
    split_hud: split::Hud,
    /// Splitscreen: this player's own Microsoft account session (one of the launcher's other
    /// accounts), in place of the process's (P1's) for its connections and skin.
    split_auth: Option<std::sync::Arc<horizon_client::auth::AuthSession>>,
    focused: bool,
    /// The visible window of a game an agent started, until a person clicks into it: its
    /// pointer grab stays inside the game as `--offscreen`'s does, so the person's pointer is
    /// never taken, hidden or moved, and their keys and mouse don't reach the game.
    unclaimed_window: bool,
    /// The modifiers the person last held at it, applied at the claim (`held_modifiers`).
    unclaimed_modifiers: Option<winit::event::Modifiers>,
    /// The window's last focus change during a scripted run, applied once the run ends.
    focus_after_run: Option<bool>,
    /// Whether the window currently accepts input method events.
    ime_allowed: bool,
    /// The candidate window's area last given to the window, in pixels.
    ime_area: Option<[i32; 4]>,
    /// When the window lost focus, while it is still without
    /// (`Minecraft.lastActiveTime`: pausing waits 500 ms).
    focus_lost: Option<Instant>,
    /// The keyboard's modifier state (`KeyEvent.modifiers`).
    modifiers: winit::keyboard::ModifiersState,
    /// The window's fullscreen request and reported state.
    fullscreen: horizon_client::window::FullscreenState,
    /// The monitor whose video modes `settings.video_modes` holds.
    video_modes: horizon_client::window::VideoModeList,
    /// MouseHandler's accumulated look and wheel state.
    mouse: MouseLook,
    /// An agent moved the mouse (`mouse-move`) since the pointer was last
    /// grabbed or released: its motion turns the view like a grabbed pointer.
    agent_pointer: bool,
    /// `Options.smoothCamera` (cinematic camera), not persisted.
    smooth_camera: bool,
    /// Sneak, sprint, attack and use as ToggleKeyMappings.
    toggles: horizon_client::keymapping::ToggleKeys,
    /// A world screen with the pointer captured was open last frame.
    was_playing: bool,
    /// Minecraft.pause: a single-player screen that pauses the game is open.
    pause: bool,
    debug: bool,
    /// `horizon-ctl gpu-passes`: time Horizon's own passes on the GPU with F3 shut.
    gpu_passes: bool,
    /// `horizon-ctl gpu-passes detail`: also dispatch times and counters.
    gpu_pass_detail: bool,
    screen: Screen,
    screen_state: screen_build::ScreenState,
    window: Option<Arc<Window>>,
    /// What `window_resize` last reported: the physical size and the GUI settings behind the scaled size.
    resize_state: Option<ResizeState>,
    renderer: Option<Renderer>,
    /// Avoid an endless rebuild loop if the new device is lost as well.
    last_device_recovery: Option<Instant>,
    /// Which API Auto retried on the first loss, until it tries a different one.
    retried_device_api: Option<GraphicsApi>,
    /// Whether this run wrote a device-loss marker, and when it may go (`gfx::safe_start`).
    safe_start_proof: horizon_client::gfx::safe_start::Proof,
    /// CPU geometry storage retained across frames, including empty/title frames.
    entity_vertices: Vec<Vertex>,
    entity_draw: entity_draw::Scratch,
    /// Horizon Extras' dynamic lights this frame (`dynamic_lights.rs`), and how brightly each
    /// item glows (built the first time the extra is on).
    dynamic_lights: Vec<[f32; 4]>,
    luminance: std::cell::OnceCell<horizon_client::dynamic_light::Luminance>,
    /// Name tags drawn over everything (`RenderPipelines.TEXT_SEE_THROUGH`).
    see_through_vertices: Vec<Vertex>,
    /// The first-person player's model, which only a native pack's shadow pass draws.
    shadow_only_vertices: std::cell::RefCell<Vec<Vertex>>,
    /// Runs of `entity_vertices` by entity, for a shader pack's per-entity draws; recorded only
    /// while `pack_ids` is set (game/interface/shader_packs.rs).
    entity_spans: std::cell::RefCell<Vec<horizon_client::gfx::pack_draw::EntitySpan>>,
    /// Which entity this frame's entity vertices belong to (`Frame::entity_motion`).
    entity_motion: std::cell::RefCell<Vec<(u32, u64)>>,
    /// The GPU-posed vertex count at each of `entity_motion`'s marks (`Frame::entity_motion_posed`).
    entity_motion_posed: std::cell::RefCell<Vec<u32>>,
    /// Mob models posed on the GPU (`Frame::skin`, `mobs::skin`): the models stored there,
    /// and this frame's draws.
    skin_models: std::cell::RefCell<horizon_client::mobs::skin::SkinModels>,
    skin_frame: std::cell::RefCell<horizon_client::gfx::entity_skin::SkinFrame>,
    /// Item frames drawn without their items (Simplify Decorations Past).
    distant_entities:
        std::cell::RefCell<horizon_client::distant_decorations::DistantDecorations<u32>>,
    /// Armor stands' posed draws by entity id, kept while nothing they are
    /// drawn from changes.
    stand_draws:
        std::cell::RefCell<horizon_client::fast_hash::FxHashMap<u32, armor_stands::StandDraw>>,
    /// The glowing entities' silhouettes this frame (game/entities/glowing.rs).
    glowing_vertices: std::cell::RefCell<Vec<Vertex>>,
    /// The hand's vertices a mod's pipeline shades this frame, with its slot (`shade_hand`).
    hand_shading: Vec<(std::ops::Range<u32>, u32)>,
    /// Client mods' sounds (`play_local_sound`): those waiting for the next audio update
    /// (`tick_sound_engine`), the stops and fades asked of them, and their handles.
    mod_sounds: native_local_sounds::ModSounds,
    /// A client mod asked to clear the particles (`clear_particles`), done before
    /// the next frame or particle tick (`apply_mod_particle_clear`).
    mod_clear_particles: std::cell::Cell<bool>,
    /// The shader pack's entity and block entity ids, while one draws entities.
    pack_ids: Option<shader_packs::PackIds>,
    started: Instant,
    /// `SpectatorGui`: the menu a spectator opens with the hotbar keys.
    spectator_gui: horizon_client::spectator_menu::SpectatorGui,
    previous: Instant,
    /// Start of the last presented frame: the frame-time/FPS counters time from
    /// it, so redraw passes that draw nothing fold into the next shown frame.
    /// `previous` above stays per-pass for the simulation delta.
    last_presented: horizon_client::perf_overlay::PresentedClock,
    /// FramerateLimitTracker.latestInputTime.
    last_input: Instant,
    /// Controllers (Horizon's own).
    pad: pad::Pads,
    /// Play touch controls (Android touch input, part 11a).
    touch_play: android_touch::PlayTouch,
    /// Menu touch gesture state (Android touch input, parts 9a/11b).
    touch_menu: android_menu::MenuTouch,
    /// The touch layout editor canvas (parts 6a+11c), while it is open.
    touch_editor_state: Option<touch_editor::TouchEditor>,
    /// The registered input source, this player's own (`None`: the pad modules answer).
    input_source: Option<Box<dyn horizon_client::input_source::InputSource>>,
    frames: u64,
    /// The frame rate limit this frame's draw was answered with (`framerate_limit_and_cap`),
    /// kept so splitscreen pacing and the debug overlay read the same answer instead of asking
    /// again.
    framerate_limit_answer: Option<options::FrameLimit>,
    /// The glint clock and options, read once per frame (game/interface/item_draw.rs).
    glint_frame: horizon_client::item_render::GlintFrame,
    /// Mod block entities' kept geometry (game/modding/native_block_entity_draw.rs).
    kept_block_entities: std::cell::RefCell<native_block_entity_draw::KeptGeometry>,
    /// Mod screens' living scenes, per mod and clock id (game/modding/native_scene_live.rs).
    live_scenes: std::cell::RefCell<native_scene_live::LiveScenes>,
    /// Cached vanilla block-entity world for the most recently drawn scene.
    scene_world_cache: std::cell::RefCell<native_scene::SceneWorldCache>,
    /// Glyphs from `native_draw_text` (`&self`): uploaded to the font atlas with the frame.
    text_patches: std::cell::RefCell<Vec<horizon_client::font::Patch>>,
    /// Prepared block-entity copies for this frame, in entity-stream order.
    prepared_model_draws: std::cell::RefCell<Vec<horizon_client::gfx::PreparedModelDraw>>,
    /// The frame's falling blocks drawn as instances (`falling_drawer`).
    block_instances: std::cell::RefCell<horizon_client::gfx::BlockInstances>,
    /// This frame's particle quads as records, when the renderer expands them
    /// (`Renderer::expands_particles`); empty otherwise.
    particle_quads: horizon_client::gfx::ParticleQuads,
    world_geometry: Option<horizon_client::world_geometry::WorldGeometry>,
    /// `DebugRenderer.renderers`: the ids `debug_renderer_draw` is asked about.
    debug_renderers: Vec<String>,
    /// `DebugRenderer.lastDebugEntriesVersion`: none before the first view of a world.
    debug_renderers_version: Option<u64>,
    /// Reused storage for the frame-local native debug hitbox projection.
    debug_hitboxes: Vec<mod_api::DebugEntityHitbox>,
    /// The last frame's gizmo lists, empty, kept for their room.
    gizmo_scratch: horizon_client::gizmos::Gizmos,
    /// Next undrawn mod layer in HUD `gui_layers::order`; `None` while hidden or outside its pass.
    hud_layer_next: Option<usize>,
    /// What drew in this HUD pass, for the elements that show with a parent.
    hud_pass: horizon_client::gui_layers::HudPass,
    /// Where each HUD layer drew this frame and the last (`hud_layer_bounds`).
    hud_layers_drawn: horizon_client::gui_layers::LayerBounds,
    /// The mod block entities' view distances, asked of the parts once (`native_block_entity_draw`).
    mod_view_distances: std::cell::OnceCell<native_block_entity_draw::ViewDistances>,
    /// Per-state pre/post subscriptions for vanilla block entity renderers.
    mod_block_draws: std::cell::OnceCell<Option<Arc<[u8]>>>,
    /// `item_level` for one frame, game time, day time and dimension.
    item_level_cache: std::cell::RefCell<
        Option<(
            (u64, i64, i64, &'static str),
            horizon_assets::item_model::LevelState,
        )>,
    >,
    /// Frames drawn with the player in the world, for `--world-frames`.
    world_frames: u64,
    /// The last frame `render_with` presented was the startup loading overlay shown while a
    /// shader pack compiles, not the world: it doesn't count as a world frame.
    shader_overlay_frame: bool,
    /// Shared reload overlay used for standalone shader-pack compiles (`K` toggle or
    /// world entry finishing before shader pipelines build).
    shader_reload_overlay: Option<horizon_client::level_loading::ReloadOverlay>,
    /// `K` toggled `settings.horizon.shader_pack`; defer `tick_shader_pack_loading()`
    /// until `shader_reload_overlay` hides the world so shaders/meshes don't blip out
    /// during `Enter`.
    shader_toggle_pending: bool,
    fps: f32,
    fps_frames: u64,
    fps_at: Instant,
    ticks: u64,
    /// The sprite animation clock (`TextureManager.tick`): counts only the ticks the level
    /// runs normally, so `/tick freeze` holds it and `/tick step` moves it on.
    texture_ticks: u64,
    health_hud: hud_layout::HealthHud,
    /// Reusable per-frame HUD geometry batch; reset each frame to retain buffer capacity.
    hud_batch: HudBatch,
    /// When `hud_batch` was built, and whether this frame may reuse it (game/interface/hud_throttle.rs).
    hud_throttle: hud_throttle::HudThrottle,
    /// The hotbar's items as the last HUD build drew them (game/interface/hotbar_memo.rs).
    hotbar_items: hotbar_memo::HotbarItems,
    /// Reusable per-frame HUD layout draw list shared across crosshair/hotbar/health/xp passes.
    hud_draws: Vec<hud_layout::GuiDraw>,
    /// Reusable per-frame glyph scratch buffer shared across HUD text draws.
    hud_glyph_scratch: HudGlyphScratch,
    /// Slot decorations also render outside the main HUD pass and from mod draw callbacks.
    item_decoration_scratch: RefCell<hud_overlays::ItemDecorationScratch>,
    /// What ends the game with an error; kept as it is, so main can tell a debug crash.
    error: Option<held_error::HeldError>,
    message: Option<(String, Instant)>,
    save: Arc<SaveDir>,
    /// Chunk save seals wait until the player files for the same world save are durable.
    pending_provenance_saves: Vec<(
        horizon_core::provenance::Place,
        Vec<horizon_core::provenance::Held>,
    )>,
    level: Level,
    /// Must precede session_lock: dropping the writer drains writes while the world is locked.
    player_autosaves: horizon_client::lan::playerdata::Autosaves,
    pending_autosave_notification: bool,
    /// The autosave's `level.dat` write: its tag is built on the tick, the file is compressed
    /// and written on this writer. Must precede session_lock, for the same reason as the
    /// player autosaves.
    world_writes: horizon_client::save::DatWrites,
    session_lock: Option<horizon_client::save::SessionLock>,
    /// The prepared world is installed. The session lock is taken earlier so tag
    /// reads see ready tables, and is not this marker: a final save before the
    /// prepared `Level` is installed would replace the world with placeholder state.
    world_adopted: bool,
    audio: Audio,
    /// The side, registries and mod settings of this game's resource generation, which
    /// its menus lend to the hooks they fire inside a loop; rebuilt by `refresh_loop_context`.
    loop_context: Arc<horizon_world::native_load_context::LoopContext>,
    setting_overrides: std::cell::RefCell<std::collections::BTreeMap<(String, String), String>>,
    /// The native damage hooks every level of this game lends to its hits.
    damage_hooks: horizon_client::health::DamageHooks,
    music: horizon_client::music::MusicManager,
    /// The tracks native mods play over the music (`native_music_layers`).
    music_layers: horizon_client::music::MusicLayers,
    /// `ToastManager.nowPlayingToast`: there while Music Toast is not Never.
    now_playing: Option<horizon_client::toasts::NowPlayingToast>,
    /// The Music Toast option the toast was last set up for.
    music_toast_state: u8,
    music_notes: horizon_client::toasts::MusicNotes,
    ambience: horizon_client::ambience::Ambience,
    /// The sound engine was told the game paused (pauseAllExcept).
    sound_paused: bool,
    /// A client mod asked to pause every sound (`set_sounds_paused`), applied on the next audio tick.
    mod_sounds_paused: bool,
    /// Minecarts whose `MinecartSoundInstance` is playing.
    cart_sounds: HashSet<u32>,
    /// The minecart the riding sounds were started for (`LocalPlayer.startRiding`).
    riding_cart_sounds: Option<u32>,
    /// The happy ghast its riding sound was started for (`LocalPlayer.startRiding`).
    riding_sound: Option<u32>,
    /// `LocalPlayer.wasFallFlying` for the elytra's flying sound.
    was_fall_flying: bool,
    /// Bees whose buzz is playing, and whether it is the aggressive one.
    bee_sounds: HashMap<u32, bool>,
    /// Guardians whose attack hum is playing.
    guardian_sounds: HashSet<u32>,
    /// Remote guardian eye targets reused between ticks.
    guardian_look_scratch: Vec<(usize, [f64; 3])>,
    /// Spatial cell index for dropped-item merging, reused between ticks.
    item_cells_scratch: horizon_client::entities::ItemCells,
    dropped: horizon_client::join_seq::JoinList<ItemEntity>,
    next_entity: u32,
    /// The last entity id when this level's entity pass began: an item with a
    /// later one was added during that pass and first ticks on the next
    /// (`EntityTickList`). `u32::MAX` until a tick has run.
    ticked_entities_through: u32,
    particles: horizon_client::particles::ParticleEngine,
    /// `ItemPickupParticle`s: taken items, orbs and arrows flying to their collector.
    pickups: pickups::Pickups,
    /// Sign text being edited (`SignEditScreen`).
    sign_edit: Option<sign_edit::SignEditor>,
    /// An open book, book and quill or lectern screen.
    book: Option<books::BookScreen>,
    /// The last click on the book screen, for double clicks.
    book_last_click: Option<std::time::Instant>,
    /// LevelLoadingScreen.smoothedProgress while the player is not placed yet.
    loading_progress: f32,
    /// `CreateWorldScreen.openCreateWorldScreen`'s data read, on a worker,
    /// while the title says `createWorld.preparing`.
    creation_job: Option<std::thread::JoinHandle<std::result::Result<(), String>>>,
    /// When `loading_progress` last eased (the server thread's load, 50 ms a step).
    loading_progress_at: Option<std::time::Instant>,
    /// A received packet started or ended a piston's move: `poll_remote`
    /// syncs the moving pistons once its packets are handled, not once per packet.
    moving_pistons_stale: bool,
    /// The world spawn search's origin chunk and fallback height, once known.
    spawn_origin: Option<((i32, i32), i32)>,
    /// `native_create_spawn_position` was asked, and a mod chose the spawn.
    spawn_hook_fired: bool,
    spawn_hook_cancelled: bool,
    /// A reset of the vanilla levels cleared the world spawn: the Overworld's tick finds it again, in the new terrain.
    world_spawn_pending: bool,
    spawn_spiral: horizon_client::world_spawn::ChunkSpiral,
    /// The first place that search found whose ground could not be shown, taken when none is better.
    spawn_beside_failure: Option<[i32; 3]>,
    /// A new player's spawn search, while its candidates' chunks load.
    player_spawn: Option<horizon_client::world_spawn::PlayerSpawnFinder>,
    /// Joins waiting on a new player's spawn search
    /// (`ServerPlayer.adjustSpawnLocation`): connection, the finder held
    /// between tries, the entity snapshot for their placement, the world
    /// spawn feet the search started from, the renamed-join note, the feet
    /// once the search has chosen them (while the spawn area loads), and
    /// whether the feet are a returning player's saved place.
    pending_spawns: Vec<(
        u32,
        Option<horizon_client::world_spawn::PlayerSpawnFinder>,
        Vec<horizon_client::lan::entity::EntityState>,
        [f64; 3],
        Option<String>,
        Option<[f64; 3]>,
        bool,
    )>,
    /// Chunks a spawn search waits for, by the level that must load them,
    /// kept loading beside that level's own (taken by its `update_world`;
    /// another level's update leaves them for their own).
    spawn_wait: Vec<(Dim, (i32, i32))>,
    mobs: horizon_client::join_seq::JoinList<Mob>,
    /// The state each armor stand's network entry was last built as, for the stands nobody has
    /// touched since (`ArmorStand::sync_dirty`).
    stand_states:
        horizon_client::fast_hash::FxHashMap<u32, horizon_client::lan::entity::EntityState>,
    /// `mobs` by network id, for the packets that name one (`game/mobs/mob_index.rs`).
    mob_index: mob_index::MobIndex,
    creatures: creatures::Creatures,
    /// The block columns the arrows' boxes reach, for the pickup check (`lan_actions/pickups.rs`).
    arrow_columns: crate::game::lan_actions::ArrowColumns,
    sculk: sculk::SculkState,
    raiding: raids::Raiding,
    attack_ticks: i32,
    /// The main hand's item at the last player tick, whose attack damage and
    /// speed modifiers apply (`LivingEntity.detectEquipmentUpdates`): a hotbar
    /// swap just before an attack keeps them, with the new item's enchantments
    /// (attribute swapping).
    attack_item: Option<Arc<str>>,
    /// Whether the last-tick main-hand stack named by `attack_item` was broken
    /// at that tick: a broken stack's modifiers never apply
    /// (`collectEquipmentChanges`), so a between-turns read must gate on the
    /// last-tick stack, not the stack a swap since put in hand.
    attack_item_broken: bool,
    /// Mobs a player hurt (`LivingEntity.lastHurtByPlayer`), by player UUID.
    last_hurt_by_player: HashMap<u32, combat::PlayerCredit>,
    /// Leashed mobs a player killed, with the killer's UUID: the lead drops
    /// on the corpse's next tick (`Leashable.tickLeash`), for the mods. With
    /// the corpse's dimension: each level's tick prunes only its own.
    lead_killers: HashMap<u32, (u128, Dim)>,
    /// Animals a player fed into love (`Animal.loveCause`), with the guest it was by
    /// connection (None: the host). Breeding credits them, wherever they are.
    love_cause: HashMap<u32, Option<u32>>,
    /// Mobs whose death (`LivingEntity.die`) has been handled.
    /// Looked up per mob each tick: a fast hasher (never iterated).
    died: horizon_client::fast_hash::FxHashSet<u32>,
    /// Client-ticked block-entity animation state (`game/blocks/block_entity_anims.rs`).
    be_anims: horizon_client::block_entity_anim::BlockEntityAnims,
    /// Item being used (eaten): hotbar slot and ticks used.
    using: Option<(usize, u32)>,
    /// `getUseDuration` at the use's start, as a mod left it (`game/items/item_use.rs`).
    use_duration: i32,
    /// What that use began with (`useItem`) and whether a mod set its ticks left
    /// (`game/items/item_use.rs`).
    use_start: using_item::UseStart,
    /// The crossbow charge's start and middle loading sounds played (`game/items/crossbow.rs`):
    /// each charge plays each once, however far a mod's tick moved the charge at a time.
    crossbow_sounds: [bool; 2],
    /// Camera.oldFovModifier / fovModifier.
    /// `Camera` (eye height and field-of-view easing, view placement).
    view: horizon_client::camera::Camera,
    /// `FramerateLimiter` and its clock.
    limiter: horizon_client::window::FramerateLimiter,
    frame_clock: horizon_client::window::SystemClock,
    /// Hud.scopeScale (spyglass overlay size).
    scope_scale: f32,
    /// Duration of the last frame in ticks (GUI easing).
    frame_ticks: f32,
    title: Option<Title>,
    /// The save a native mod asked the title to open (`request_world`), taken by the title's next frame, which
    /// asks the player first.
    native_world_request: Option<native_world_request::Request>,
    /// The built-in screen a mod asked the title to open on its next frame.
    native_title_request: Option<native_title_request::PendingTitleRequest>,
    /// Armor slots: head, chest, legs, feet.
    armor: [Option<ItemStack>; 4],
    /// The off hand (Inventory slot 40, saved as slot 150; menu slot 564 here).
    offhand: Option<ItemStack>,
    /// The body and saddle slots (`EquipmentSlot.BODY`, `SADDLE`; Inventory
    /// slots 41 and 42, saved as 151 and 152). The hands and armor stay in
    /// the fields above. Nothing in the game reads these yet; they are kept
    /// for mods and saves.
    equipment: horizon_items::equipment::Equipment,
    /// `ItemStack.popTime` of the nine hotbar stacks, then the off hand: set to 5
    /// when a slot gains items, counted down each tick.
    hotbar_pop: [u8; 10],
    /// The hand an item use acts with (`InteractionHand`): the off hand only
    /// for its turn in `use_item` and while its item is being used.
    hand: Hand,
    /// The shield's item cooldown after an axe disabled it (ticks).
    shield_cooldown: u32,
    /// `Player.getCooldowns()`: the `use_cooldown` component's entries, what
    /// `itemDecorations` shades a slot by. A server's players have their own
    /// (`GuestPlay::cooldowns`), swapped in for their turn.
    cooldowns: horizon_client::cooldowns::Cooldowns,
    /// The source of a command run through /execute (the player otherwise).
    command_source: Option<commands::execute::Source>,
    /// The entity of an `anchored eyes` source and its eye height, read in the entity's own level.
    command_source_eyes: Option<(commands::Target, f64)>,
    /// Whether the current mob damage command names a shulker bullet as its projectile source.
    command_damage_by_shulker_bullet: bool,
    native_command_filter: bool,
    titles: titles::Titles,
    /// `Hud.toolHighlightTimer`: the selected item name.
    tool_highlight: horizon_client::hud_overlays::ToolHighlight,
    /// `Hud.autosaveIndicatorValue`.
    saving_indicator: horizon_client::hud_overlays::SavingIndicator,
    /// This game's world is autosaving this tick (`MinecraftServer.isSaving`).
    autosaving: bool,
    /// `MinecraftServer.ticksUntilAutosave`: the ticks left before the next
    /// autosave, counted down a tick at a time.
    ticks_until_autosave: i64,
    /// Autosaves that failed in a row since the last one that wrote the world: each is tried again
    /// `AUTOSAVE_RETRY_TICKS` later (game/world/levels.rs), and only some are logged.
    autosave_failures: u32,
    applied_modifiers: Vec<(String, String)>,
    /// `apply_equipment` has run for the player in place: its equipment
    /// modifiers (an empty set included, e.g. only a broken stack worn) are
    /// on the attributes, so `main_hand_attack_speed` reads the computed
    /// value instead of adding the held item's speed itself. Swapped per
    /// guest with `applied_modifiers`.
    equipment_modifiers_applied: bool,
    experience: Experience,
    orbs: horizon_client::join_seq::JoinList<ExperienceOrb>,
    orb_grid: item_entities::OrbGrid,
    xp_delay: u32,
    ordered: ordered_tick::OrderedTicks,
    /// The current server level's dispatches, including entities gone by the dump walk.
    #[cfg(feature = "state-digest")]
    state_dispatch: Option<RefCell<Vec<serde_json::Value>>>,
    level_up_sound: horizon_client::entities::LevelUpSound,
    /// The arm swing (`LivingEntity.SwingState`) and how many swings started.
    swing: horizon_client::first_person::SwingState,
    /// The first-person hand's drawing of the swing while a mod has a say in its duration
    /// (`first_person_swing_duration`): drawing only.
    drawn_swing: horizon_client::first_person::SwingState,
    swings_started: u32,
    swings_asked: u32,
    /// The host's own swings already broadcast to the LAN guests
    /// (`LivingEntity.swing` to the tracking players): `swings_started`
    /// minus this is what the next flush sends.
    host_swings_sent: u32,
    /// Swings of uses whose client predicts them (`SwingSource.PREDICTED`):
    /// a server does not send these back to the player who swung.
    predicted_swings: u32,
    /// How many blocks `BlockItem.place` has set, for whoever ran a use to tell a placement from
    /// a block the use changed.
    blocks_placed: u32,
    /// How the main and off hand swing for a click (`swing_arm`): their stacks'
    /// `interact_animation` during a right click, else the default. None during a
    /// guest's attack, whose Punch swings the arm.
    click_animations: Option<[horizon_client::first_person::SwingAnimation; 2]>,
    /// The first-person equip heights and the items the hands show (with
    /// the slot each came from).
    heights: horizon_client::first_person::HandHeights,
    /// The hands' lag behind the view (`LocalPlayer.xBob`, `yBob`); a new
    /// LocalPlayer (joining, respawning, changing dimension) starts at 0.
    sway: horizon_client::first_person::HandSway,
    visible_hands: [(usize, Option<ItemStack>); 2],
    /// Whether the main and off hand's slots were set to a new stack that
    /// the hand doesn't show yet (`Game::hand_stack_replaced`).
    hands_replaced: [bool; 2],
    hand_input: hand::HandInput,
    hand_strength: horizon_client::attack_strength::AttackStrength,
    settings: Settings,
    /// This player's touch layout (`horizon-touch.json`), loaded at client start.
    touch_settings: horizon_client_ui::touch::Settings,
    tutorial: tutorial::Tutorial,
    tutorial_toasts: Vec<tutorial::HintToast>,
    /// The `SystemToastId.NARRATOR_TOGGLE` toast, wherever the player is.
    narrator_toast: Option<horizon_client::toasts::SystemToast>,
    /// Per-mod holds that defer newly queued toasts until the last holder releases.
    toast_holds: native_hooks::ToastHolds,
    /// The toasts mods added (`ToastsClientHost::add_toast`).
    mod_toasts: native_hooks::ModToasts,
    /// The open screen's narration (`Screen`'s narration state and timing).
    narration: horizon_client::screen_narrator::ScreenNarrator,
    /// Where the options screen returns: true = title, false = pause menu.
    options_from_title: bool,
    dragging: bool,
    /// `ClientAvatarState`: walked distance and view bob.
    avatar: horizon_client::camera::AvatarBob,
    flash: u32,
    /// OptiFine custom sky layers' eased brightness (`custom_sky.rs`).
    custom_sky: custom_sky::CustomSkyView,
    /// `ClientLevel.rainSoundTime`: ticks of rain since the last rain sound.
    rain_sound_time: i32,
    /// Bolts that struck here and sky flashes they made, in total (`status`).
    lightning_seen: [u32; 2],
    /// The head of the bed while sleeping; the visual timer also survives waking.
    sleeping: Option<[i32; 3]>,
    sleep_timer: u32,
    /// The beds players sleep in that this game marked `occupied`, by level
    /// (game/blocks/beds.rs).
    player_beds: Vec<(Dim, [i32; 3])>,
    /// The level in place's `SleepStatus`: its active and sleeping players at the
    /// last announcement. Each parked level keeps its own (`levels.rs`).
    sleep_seen: (i64, i64),
    dim: Dim,
    world_root: PathBuf,
    carrier_retention_snapshot: Vec<(u128, u32)>,
    /// Offline-to-account UUID migration: loaded entities retain the old UUID until saved.
    owner_migration: Option<(u128, u128)>,
    /// The world's data packs' content tables, when it has packs (`None`
    /// keeps `Resources.rest`'s own in use).
    world_tables: Option<Arc<WorldTables>>,
    /// Server-owned loot and item snapshots, independent of client preloads.
    server_loot: horizon_client::structure_blocks::LootSnapshot,
    server_items: Option<Arc<Items>>,
    /// Movement and climbing state tables rebound against `server_items`
    /// (remote `ClientboundUpdateTagsPacket` overrides, matching `world_items!`).
    server_motion: Option<ServerMotionTables>,
    /// The world is superflat (`ServerLevel.isFlat`, for every dimension).
    world_flat: bool,
    /// The world is the Debug preset (`Level.isDebug`, for every dimension): its blocks
    /// cannot be changed and nothing ticks.
    world_debug: bool,
    /// A server's players on their way to another level, each waiting for
    /// the destination to load around them.
    server_trips: Vec<server_travel::Trip>,
    /// Players a command sends to another level, once it has run.
    level_teleports: Vec<server_travel::LevelTeleport>,
    /// The mob that the click in progress is on, and what it left behind when a reward function
    /// took it to another level (`mob_took_click`).
    clicked_mob: Option<(u32, Option<Box<vehicle_teleport::LeftMob>>)>,
    /// The entities that running command sources still name after they left their level.
    left_entities: commands::left_entities::LeftEntities,
    /// Teleports a command made inside a level, for `native_player_teleported`
    /// once the player's move has reached their client (`leave_guest`).
    teleport_notes: Vec<server_travel::TeleportNote>,
    /// A server's levels other than the one in place (game/world/levels.rs).
    levels: levels::Levels,
    /// Which pass of a server tick runs (`tick_server`): the first one reads
    /// the network, the last one ends the players' tick.
    level_pass: levels::Pass,
    /// Nether portals: the player's, items' and mobs' (game/blocks/nether_portal.rs).
    portals: nether_portal::Portals,
    /// The respawn point when it is not the world spawn or a bed: a respawn
    /// anchor (`game/blocks/respawn_anchor.rs`).
    respawn_config: Option<respawn_anchor::RespawnConfig>,
    /// The next enter_dimension call comes from an End portal.
    end_portal_travel: bool,
    /// The open WinScreen (game/interface/win.rs).
    win: Option<win::Win>,
    end: end::EndState,
    block_ticks: Ticks,
    tick_scratch: TickScratch,
    tick_chunks: horizon_client::tick_chunk_membership::TickChunkMembership,
    tickets: horizon_client::ticket_levels::ChunkTickets,
    /// The warm tier of a server level's terrain (`tier_terrain`).
    terrain_tiers: horizon_client::terrain_tiers::TerrainTiers,
    random_tick_sections: horizon_client::random_tick_sections::RandomTickSections,
    /// The chunks `postprocess_chunks` runs generation's marks on, kept per level.
    postprocess_ready: horizon_client::postprocess_ready::PostprocessReady,
    level_events: Vec<LevelEvent>,
    /// Blasts level writes queued (`LevelWriteHost::explode`), in the order queued. They
    /// go off when `process_level_events` plays the writes' events.
    queued_explosions: VecDeque<QueuedExplosion>,
    /// Falling models by state and selected-model slot list; cleared on pack/atlas replacement.
    falling_vertices: RefCell<FallingVertexCache>,
    /// Scratch for one falling model's slot list, reused across the blocks of a frame.
    falling_slots: RefCell<Vec<u32>>,
    /// `falling` by network id, for the packets that name one (`mob_index::IdIndex`).
    falling_index: mob_index::IdIndex,
    /// `tnts` by network id, likewise.
    tnt_index: mob_index::IdIndex,
    /// `dropped` by network id, likewise.
    dropped_index: mob_index::IdIndex,
    /// `orbs` by network id, likewise.
    orb_index: mob_index::IdIndex,
    falling: horizon_client::join_seq::JoinList<Box<FallingBlock>, false>,
    /// Blocks the server shows for a moment (`ClientboundAddTransientBlockPacket`).
    transient_blocks: transient_blocks::TransientBlocks,
    paintings: horizon_client::join_seq::JoinList<horizon_client::entities::Painting>,
    painting_variants: paintings::PaintingVariants,
    item_frames: horizon_client::join_seq::JoinList<horizon_client::entities::ItemFrame>,
    frame_model: frames::FrameModel,
    glow_frame_model: frames::FrameModel,
    /// The `map=true` frame variants.
    map_frame_model: frames::FrameModel,
    glow_map_frame_model: frames::FrameModel,
    armor_stands: horizon_client::join_seq::JoinList<horizon_client::entities::ArmorStand>,
    /// Every equipment slot as of the last equipment check (frost walker),
    /// in `EquipmentSlot` order.
    location_equipment: [Option<ItemStack>; 8],
    /// Leaving spectator runs the worn equipment's location-changed effects
    /// at once (`ServerPlayer.setGameMode`), even in the same block on the
    /// ground; swapped with each guest like `location_equipment`.
    force_location_effects: bool,
    /// `Cushion` decoration entities (game/entities/cushions.rs).
    cushions: horizon_client::join_seq::JoinList<horizon_client::entities::Cushion>,
    /// Entities of types Horizon does not simulate.
    others: horizon_client::join_seq::ResidentList<commands::OtherEntity>,
    armor_stand_assets: armor_stands::ArmorStandAssets,
    /// `WaypointStyleManager`.
    waypoint_styles: horizon_client::locator_bar::WaypointStyles,
    /// `ClientWaypointManager`: the locator bar's waypoints.
    waypoints: horizon_client::locator_bar::ClientWaypoints,
    /// The camera the last frame drew from (position, yaw, pitch, fov), for the locator bar.
    locator_camera: Option<([f64; 3], f32, f32, f32)>,
    native_camera_frame: Option<mod_api::Camera>,
    /// This frame's `resolve_player_skin` override on `player_model`, while it is active
    /// between its resolution and the restore after hand extraction.
    local_player_skin_override: Option<native_hooks::ActiveLocalPlayerSkin>,
    /// The yaw and pitch a native mod's camera drew the last frame from (`native_camera_pose`),
    /// none when it drew from vanilla's.
    posed_rotation: Option<(f32, f32)>,
    /// A mod asked for this frame's first-person hand under the posed view
    /// (`set_hand_follows_camera`).
    hand_follows_camera: std::cell::Cell<bool>,
    /// `view` was placed in first person, whatever the camera type is by now.
    view_first_person: bool,
    /// The roll, in degrees, a native mod's camera drew the last frame with (`native_camera_roll`),
    /// 0 when none rolled it.
    posed_roll: f32,
    /// Roll already resolved by `render_sequence_frame` for the next `render_frame` call so
    /// sequence validation and rendering share one `camera_roll` dispatch.
    sequence_frame_roll: Option<(f32, bool)>,
    /// Set by `render_sequence_frame` for its `sequence_scene` call: the frame about to be
    /// drawn, and whether mods are asked for its roll.
    sequence_frame_asks: Option<bool>,
    /// `LocalPlayer.postEffects`: the chains the server has the screen run
    /// (`ClientboundPostEffectsPacket`), in order.
    post_effects: Vec<String>,
    /// The game time (ticks and partial) of the last frame, for `PolyDeltaTime`.
    polytone_post_ticks: f64,
    /// `GameRenderer.spectatedEntityPostEffect` (`checkEntityPostEffect`).
    spectated_post_effect: Option<&'static str>,
    /// `GameRenderer.spectatedEntityEffectActive`: on when an effect is set, off when it is
    /// cleared, flipped by `key.toggleSpectatorShaderEffects` (F4).
    spectated_effect_active: bool,
    /// `Minecraft.cameraEntity` keeps the entity it was given after the level
    /// drops it: the last spectated camera resolved, by id, served while no
    /// list holds that id any more (`spectated_camera_snapshot`).
    spectated_camera_last: std::cell::Cell<Option<(u32, horizon_client::camera::CameraEntity)>>,
    /// `LocalPlayer.experienceDisplayStartTick`: (last progress, seen a change, tick).
    experience_display: (f32, bool, u64),
    /// The mods pinning the experience bar (`set_experience_bar_pinned`):
    /// calling-mod ids, counted only while the owner is an enabled mod.
    experience_bar_pins: Vec<&'static str>,
    boats: horizon_client::join_seq::JoinList<boats::Boat, false>,
    /// The boats a mob's lead can hang on, for this tick's mob ticks.
    leash_boats: Vec<(u32, horizon_client::mobs::leash::HolderState)>,
    /// The armor stands a mob's living-entity search can pick this tick
    /// ([`horizon_client::mobs::MobWorld::armor_stands`]), rebuilt with `leash_boats`.
    stand_targets: Vec<(u32, horizon_client::mobs::TargetInfo)>,
    /// Collidable mod-declared general entities for this tick's mob movement
    /// ([`horizon_client::mobs::MobWorld::solid_entities`]), rebuilt with `leash_boats`.
    solid_general_entities: Vec<(u32, Option<u32>, horizon_core::geometry::Aabb)>,
    /// The boats and minecarts for this tick's mob cramming
    /// ([`horizon_client::mobs::MobWorld::vehicles`]), brought up to date with `leash_boats`.
    vehicle_boxes: horizon_client::mobs::vehicle_boxes::VehicleBoxes,
    boat_models: boats::BoatModels,
    /// EndCrystalModel's baked layer.
    crystal_model: Option<horizon_client::mobs::Part>,
    /// CushionModel's baked layer.
    cushion_model: Option<horizon_client::mobs::Part>,
    /// Models drawn only once such an entity shows up (lead knots, wind charges...).
    entity_models: EntityModels,
    carts: horizon_client::join_seq::JoinList<minecarts::Minecart, false>,
    /// The boats and minecarts `native_vehicle_moved` follows (lan_vehicles.rs).
    watched_vehicles: Vec<lan_vehicles::WatchedVehicle>,
    /// Songs playing from jukeboxes (tracked sound handles).
    jukebox_sounds: HashMap<(i32, i32, i32), jukebox::PlayingSong>,
    bolts: Vec<lightning::Bolt>,
    maps: maps::Maps,
    /// The ender dragon fight (game/mobs/dragon.rs).
    fight: dragon::Fight,
    dragon: native_entity_refs::dragon_parts_table::DragonSet,
    crystals: horizon_client::join_seq::JoinList<dragon::Crystal>,
    breath_clouds: horizon_client::join_seq::ResidentList<dragon::Breath>,
    dragon_model: Option<horizon_client::mobs::Part>,
    /// Map textures waiting for the next HUD batch to upload them.
    map_patches: Vec<horizon_client::font::Patch>,
    /// Client mods' dynamic textures (`native_dynamic_textures`): standalone GPU textures keyed
    /// by id, with pending commands and shared GPU store.
    dynamic_textures: horizon_client::hud::dynamic_textures::DynamicTextures,
    /// Memoized entity render types bound to dynamic texture ids (`RenderAssets::entity_*`).
    dynamic_render_types:
        std::cell::RefCell<horizon_client::hud::dynamic_textures::DynamicRenderTypes>,
    /// Client mods' kept models (`native_kept_models`): `ModelPart` trees drawn by handle. They
    /// hold no texture, so they outlive resource reloads, renderers and worlds.
    kept_models: kept_models::KeptModels,
    name_tag_layouts: names::NameTagLayouts,
    text_displays: std::collections::HashMap<i32, text_displays::RemoteTextDisplay>,
    interactions: std::collections::HashMap<i32, interactions::RemoteInteraction>,
    /// The fence knots a server tracks to this client, by entity id, at their
    /// block (`LeashFenceKnotEntity`).
    remote_knots: HashMap<u32, [i32; 3]>,
    /// The entity ids a hosted server gives the knots its mobs hang on, by
    /// block, while a lead is tied there.
    knot_ids: HashMap<[i32; 3], u32>,
    text_display_vertices: usize,
    /// `text_display_geometry`'s blended texts, kept for their capacity.
    blended_texts: Vec<Vertex>,
    /// Player skin downloads, and which skin each atlas skin slot holds
    /// (least recently shown first).
    skin_downloads: RefCell<horizon_client::skins::Downloader>,
    /// `ProfileResolver.Cached`: `Dynamic` profiles (name- or id-only heads
    /// and mannequins) resolve through the services in the background.
    skin_profiles: RefCell<horizon_client::skins::Resolver>,
    player_preview_account: RefCell<gui_entity::PlayerPreviewAccount>,
    skin_slots: horizon_client::skins::SkinSlots,
    /// Cosmetics on players (game/cosmetics.rs), off by default.
    cosmetics: cosmetics::Cosmetics,
    /// 3D skin layers: each player's outer layer as one slab per painted
    /// texel, built once per (skin, slim) (`mobs::skin_layers`).
    skin_3d: RefCell<skin_models::SkinModels>,
    /// Runtime trim slots and the last completed preparation for this atlas.
    trim_slots: horizon_client::trims::TrimSlots,
    cart_models: minecarts::CartModels,
    /// The boat the player rides.
    riding: Option<u32>,
    /// Vehicles that gained a rider this tick whose `START_RIDING_TRIGGER` was
    /// not fired yet (`game/entities/boarding.rs`), for a guest's turn.
    started_riding: Vec<u32>,
    /// A rotation-only write (`/rotate`, `Entity.forceSetRotation`) to the player of this
    /// turn: `leave_guest` sends it as `ClientboundPlayerRotationPacket`, not a teleport.
    rotation_forced: bool,
    /// The mount the last `position_rider` put the player on, to tell the tick
    /// a seat is taken (`Entity.moveTo`, no camera sweep) from the ones that
    /// follow it (`positionRider`, interpolated as usual).
    posed_rider: Option<u32>,
    /// The vehicle the player's file names, waiting for it to be in the world
    /// (`ServerPlayer.loadAndSpawnParentVehicle`).
    pending_vehicle: Option<[i32; 4]>,
    /// The ender inventory (27 slots) and the ender chest showing it.
    ender_items: Vec<Option<ItemStack>>,
    ender_open: Option<((i32, i32, i32), Option<u64>)>,
    /// Block entity data of broken blocks waiting for their dropped item.
    pending: spill::Pending,
    /// Item entities spawned and block entities removed while the block
    /// behaviour ran (spilled contents, popped resources).
    spill: spill::Spill,
    /// The recipe book of the open screen (game/items/recipe_book.rs).
    recipe_ui: recipe_book::RecipeUi,
    /// The horse inventory (game/interface/mount_menu.rs).
    mount_menu: mount_menu::MountMenu,
    /// The player's fishing hook.
    hook: horizon_client::join_seq::ResidentSlot<fishing::Hook>,
    /// The other players' hooks a server tracks to this client.
    remote_hooks: Vec<fishing::RemoteHook>,
    /// The bobbers mods cast for entities that are not players (`entity_launch_fishing_hook`).
    npc_hooks: Vec<fishing::NpcHook>,
    tridents: horizon_client::join_seq::JoinList<trident::ThrownTrident>,
    rockets: horizon_client::join_seq::JoinList<fireworks::Rocket>,
    /// Ominous trial spawners' item spawners.
    ominous_spawners:
        horizon_client::join_seq::ResidentList<ominous_item_spawner::OminousItemSpawner>,
    creaking: creaking::CreakingState,
    /// Monster spawners' display mobs (`game/mobs/spawner.rs`).
    spawners: spawner::SpawnerState,
    /// Reused candidate buffers for natural spawning.
    spawn_scratch: natural_spawning::SpawnScratch,
    trident_model: Option<horizon_client::mobs::Part>,
    arrow_model: Option<horizon_client::mobs::Part>,
    bee_stinger_model: Option<horizon_client::mobs::Part>,
    tnts: horizon_client::join_seq::JoinList<tnt::PrimedTnt>,
    block_activity: BlockActivity,
    /// The open `host.transaction`s, innermost last (`transactions.rs`).
    transactions: transactions::OpenTransactions,
    /// Backing blocks whose contents notice is on the call stack, innermost last.
    contents_changing: Vec<(mod_api::LevelRef, BlockPos)>,
    /// The screen of a mod block's menu open on this client (`native_screen`).
    mod_screen: Option<native_hooks::OpenNativeScreen>,
    /// Open mod containers and their scheduled `ContainerOpenersCounter.recheckOpeners`
    /// tick, by level (`mod_container_opener_changed`, `tick_mod_container_viewers`).
    mod_container_viewers: HashMap<(&'static str, (i32, i32, i32)), (u32, i64)>,
    /// Where item entities are, while the block entities tick (hoppers).
    item_columns: Option<machines::ItemColumns>,
    /// The vehicle and item lists as the block entity pass in progress last looked at them.
    pass_stamps: Option<block_entity_ticks::PassStamps>,
    /// The item columns for one pass of the players' pickups
    /// (`tick_guests`), rebuilt after any write to the items (a pickup, a
    /// command, an explosion): see `item_columns`.
    pickup_columns: Option<machines::StampedItemColumns>,
    /// Where the mobs are, while the block entities tick (potent sulfur gas).
    pass_mobs: Option<potent_sulfur::PassMobs>,
    /// The potent sulfur tickers whose launch already ran this tick, among
    /// the moving pistons (`tick_moving_pistons`, in ticker join order), as
    /// `(ticker, game time)`: their block entity tick later in the pass does
    /// not launch them again. Cleared at the next `tick_moving_pistons`, so
    /// it holds at most one tick's launches.
    geyser_early_launches: Vec<((horizon_client::block_entities::Pos, u32), i64)>,
    /// Block-entity positions retained between ticks for client effects.
    spawner_tick_positions: Vec<horizon_client::block_entities::Pos>,
    trial_spawner_tick_positions: Vec<horizon_client::block_entities::Pos>,
    /// The `[[native.loop]]` slots' state, per published loop (`published_loops.rs`).
    loop_states: published_loops::LoopStates,
    creative_screen: resource_loader::GameCreative,
    creative_narration: creative_screen::CreativeNarration,
    slot_rules: slot_narration::SlotRules,
    creative_features: Arc<[String]>,
    /// `CreativeModeInventoryScreen.ignoreTextInput`: the chat key opened the
    /// search tab, so the letter it carries is not typed into the box.
    creative_ignore_text: bool,
    control: Option<horizon_client::control::Server>,
    /// The Agent Control setting the socket was last opened or closed for (`agent_settings`).
    agent_control_on: bool,
    /// When an agent's last command came.
    agent_last: Option<Instant>,
    frame_stats: horizon_client::control::FrameStats,
    /// This thread's and all threads' allocation counts at the last rendered frame.
    alloc_mark: Option<(
        horizon_threads::alloc_count::Counts,
        horizon_threads::alloc_count::Counts,
    )>,
    /// This play session's frame and tick times, for opt-in performance statistics.
    perf: horizon_client::telemetry::Session,
    /// Control replies waiting for a rendered frame or a benchmark deadline.
    pending_screenshot: Option<pending_screenshot::Pending>,
    /// `screenshot-sequence` while it runs.
    screenshot_sequence: Option<screenshot_sequence::Sequence>,
    /// `panorama`: the capture whose faces the renderer is drawing, those being written, and the
    /// tickets mods ask about (`runtime/panorama.rs`).
    panorama: Option<panorama::Capture>,
    panorama_writing: Vec<panorama::Writing>,
    panorama_tickets: panorama::Tickets,
    export: Option<export::Session>,
    native_export: native_export::NativeExport,
    visual_offset: i64,
    /// `render-capture DIR`: replied once the renderer wrote the scene.
    pending_render_capture: Option<std::sync::mpsc::Sender<String>>,
    /// A remote `signedit` whose `OpenSignEditor` has not arrived yet: the
    /// sign position, the control reply to send when it opens, and when the
    /// click was sent (the reply times out rather than hanging).
    pending_sign_edit: Option<(
        [i32; 3],
        std::sync::mpsc::Sender<String>,
        std::time::Instant,
    )>,
    pending_bench: Option<control::PendingBench>,
    /// Recent frame times for the performance overlay.
    frame_graph: horizon_client::perf_overlay::FrameGraph,
    /// Horizon's extras (minimap, auto-reconnect; mods' counters): `game/interface/extras.rs`.
    extras: extras::ExtrasState,
    /// The PvP & HUD options' state (`game/entities/pvp.rs`).
    pvp: pvp::PvpState,
    /// The server's legacy combat rule, latched once per server tick
    /// (`game/world/legacy_rules.rs`), so one hit sees one rule.
    legacy_combat: std::cell::Cell<bool>,
    /// Horizon mods (`game/modding/mods/mod.rs`), none running unless turned on.
    mods: mods::ModsState,
    /// The in-game browser's worker, separate from the cloneable reload inputs.
    mod_jobs: mod_browser::Jobs,
    /// Every item and recipe, for mods (`game/modding/native_recipes.rs`), made once.
    recipe_tables: native_recipes::RecipeTables,
    /// The item panel beside container screens (`game/modding/native_panel.rs`).
    panel: native_panel::Panel,
    /// Horizon's own shader pack, while one is picked (`game/modding/native_shaders.rs`).
    native_shaders: native_shaders::NativeShaders,
    /// Native client mods' claimed items, unpolled events and key mappings (game/modding/native_claimed_items.rs).
    native_input: native_claimed_items::ModInput,
    /// The native lifecycle bookkeeping.
    native_lifecycle: native_lifecycle::NativeLifecycle,
    /// The cell a deferred client block notification is currently showing to mods.
    client_block_notice: Cell<Option<([i32; 3], BlockStateId)>>,
    resident_entities: resident_state::ResidentEntities,
    /// The mobs lent to the hook calls running now, before they join a level
    /// (game/modding/native_unspawned_mob.rs).
    lent_mobs: RefCell<native_unspawned_mob::LentMobs>,
    /// Entities whose copies are held out of storage; their handles refuse until stored back.
    held_out: Vec<u32>,
    /// Native mods' config files this game loaded (game/modding/native_configs.rs).
    native_configs: native_configs::NativeConfigs,
    mod_phase: mod_api::__private::PhaseOwner,
    /// Private custom-book connection and placement state.
    native_net: native_net::NativeNet,
    /// The stock screen a mod screen replaced or covers, or `None` over the world.
    native_replaced_screen: Option<ReplacedScreen>,
    /// The mod whose own screen is open (`Screen::Mod`).
    native_mod_screen: Option<String>,
    /// The server menu `(window_id, generation)` a mod's sub-screen opened over
    /// (`mod_screen_open_over_menu`), so closing the sub-screen returns to its
    /// container screen without closing the menu.
    native_mod_screen_menu: Option<(i32, u64)>,
    /// The menu that screen was over when the server closed it, detached
    /// for its reads and title until the screen is removed
    /// (`remote::DetachedMenu`).
    mod_screen_detached_menu: Option<remote::DetachedMenu>,
    /// The pointer grab a mod asked for on its own screen, and the motion since.
    native_screen_pointer: native_hooks::ModScreenPointer,
    /// Meshed sections waiting for an upload budget (Horizon settings).
    pending_uploads: horizon_client::streaming::PendingUploads,
    upload_pace: upload_pace::UploadPace,
    /// This frame's view frustum, for culling entities and block entities.
    view_frustum: Option<horizon_client::gfx::JoinedFrusta>,
    occlusion: entity_culling::EntityOcclusion,
    async_particle_culler: RefCell<particle_culling::ParticleAsyncState>,
    /// A scripted flight from the control socket (`fly`).
    flight: Option<control::Flight>,
    /// A view-only camera pose from the control socket (`camera pose`).
    control_camera: Option<control::ControlCamera>,
    /// The view-only camera path built and played through the control socket.
    control_camera_path: control::ControlCameraPath,
    /// The running agent action from the control socket (game/runtime/agent/mod.rs).
    agent: agent::Agent,
    /// Widget commands waiting for the frame after a click (game/runtime/ui_control.rs).
    ui_wait: ui_control::UiWait,
    /// What happened, for `events` and `wait-for` (game/runtime/events.rs).
    events: events::Events,
    /// Who caused each input event: a person, an agent or the game (game/runtime/input_trace.rs).
    input_trace: input_trace::InputTrace,
    /// A repro recording, export or replay (game/runtime/repro.rs).
    repro: repro::Repro,
    /// The health history and client captures (game/profile_capture.rs).
    profile: profile_capture::Profile,
    /// `HORIZON_TICK_SCRIPT`'s scenario (game/world/tick_script.rs).
    tick_script: tick_script::TickScript,
    /// The overworld's last `sky_darken` and its inputs (time, rain, thunder).
    sky_darken_memo: std::cell::Cell<Option<((Dim, i64, u32, u32), i32)>>,
    /// The last water plane `water_plane` found, kept while none is in reach.
    water_plane_memo: std::cell::Cell<Option<f32>>,
    /// The camera's block and the second `water_plane` last scanned at.
    water_plane_scan: std::cell::Cell<Option<([i32; 3], i64)>>,
    /// What the boats' and minecarts' ticks know about the mobs: their box reach
    /// (`vehicle_mob_reach`) and a grid of their boxes (`mobs_meeting`).
    vehicle_mobs: boat_passengers::VehicleMobs,
    persist: persist::EntityMemory,
    /// Missing profession IDs already reported for this world session.
    missing_professions: HashSet<String>,
    entity_attachments: FxHashMap<u32, horizon_mod_runtime::attachments::Attachments>,
    entity_initialization: entity_initialization::EntityInitialization,
    /// Typed per-level membership follows dimensions, not the temporary world swap.
    attachment_indexes: attachment_index::Indexes,
    /// Connected to a server: the world comes from the network (game/network/remote/mod.rs).
    remote: Option<remote::Remote>,
    /// The local chat tree `chat_tree_for(None)` last built, kept so checking a submitted client
    /// command's level does not re-ask the mods on every submission.
    local_chat_tree: Option<horizon_client::command::Dispatcher>,
    /// The multiplayer server connected to last, and whether it is a Realm; the connection's
    /// lifecycle reaches the hooks through it (`last_server.rs`).
    last_server: horizon_client::last_server::LastServer,
    /// Replay playback (game/runtime/replay.rs).
    pub(super) replay: replay::Replay,
    /// This world is open to the network (game/lan.rs).
    lan: Option<lan::LanHost>,
    /// Single player's server thread, which `remote` is connected to.
    integrated: Option<integrated::Integrated>,
    /// The shapes of the open world's levels, from its dimension types.
    level_shapes: horizon_client::chunk::LevelShapes,
    /// This game is that server thread's (game/world/integrated.rs).
    serving: Option<integrated::Serving>,
    /// The integrated window's flags, shared into region games so a region can publish the
    /// F3 server values it holds.
    serving_flags: Option<Arc<integrated::Flags>>,
    /// The dedicated server's run in flight, for a worker's panic to stop and
    /// save it (game/interface/dedicated/mod.rs, `EmergencyStop`).
    emergency_save: Option<std::sync::Arc<dedicated::EmergencyStop>>,
    /// The open world is shared behind an invite code (game/network/friends.rs).
    #[cfg(feature = "friends")]
    friends: Option<friends::Sharing>,
    /// What friends may do, as the screen has it before sharing.
    #[cfg(feature = "friends")]
    friends_setup: Option<friends::Setup>,
    /// The Friends screen as last drawn, which a click is on.
    #[cfg(feature = "friends")]
    friends_drawn: Option<friends::View>,
    /// The Social Interactions screen and the players whose chat is hidden (game/network/social.rs).
    social: social::Social,
    world_options: Option<lan_screen::WorldOptions>,
    /// Chat Settings opened from RestrictionsScreen: Done returns to World Options.
    options_to_world_options: bool,
    command_block_screen: Option<command_blocks::CommandBlockScreen>,
    block_editor: Option<block_editor::BlockEditScreen>,
    /// `StructureTemplateManager.structureRepository`: the templates in memory
    /// by id, a miss included (game/administration/structure_blocks.rs).
    structure_templates: HashMap<String, Option<structure_blocks::TemplateEntry>>,
    structure_spawns: horizon_client::mobs::spawn_selection::StructureSpawns,
    /// The resolved batches and test functions of the open world.
    test_defs: test_instances::Tests,
    /// An empty registry after world open is authoritative, not a prepared-data lookup.
    test_defs_snapshot: bool,
    test_timelines: HashMap<Dim, (Vec<String>, Environment)>,
    /// `GameTestBlockHighlightRenderer.markers`: block, text, removal time.
    test_highlights: HashMap<(i32, i32, i32), (String, std::time::Instant)>,
    /// `GameTestTicker.SINGLETON`: the game tests running on this server.
    game_tests: game_tests::GameTests,
    /// KeyboardHandler's debug key state (game/interface/debug_keys.rs), the physical
    /// keys held, and the debug renderers F3+B and F3+G switch on.
    debug_keys: horizon_client::debug_keys::DebugKeys,
    /// The F3 overlay's charts (F3+2, F3+3).
    debug_charts: horizon_client::debug_chart::DebugCharts,
    /// `ClientPacketListener.debugSubscriber`: the remote debug
    /// subscriptions' values (game/network/remote/apply_packet.rs).
    debug_subscriber: horizon_client::debug_subscriber::DebugSubscriber,
    /// `Minecraft.debugEntries`: what the overlay and the debug renderers
    /// show (`debug-profile.json`, F3+F6).
    debug_entries: horizon_client::debug_entries::DebugEntries,
    /// `DebugOptionsScreen` while it is open (game/interface/debug_options.rs).
    debug_options: Option<debug_options::DebugOptionsUi>,
    /// `DebugEntryMemory`'s readings (game/interface/debug_lines.rs).
    memory_meter: std::cell::RefCell<horizon_client::debug_overlay::MemoryMeter>,
    /// Where the F3 screen's groups were last drawn (`DebugColumn.previousGroups`).
    debug_columns: RefCell<horizon_client::debug_layout::Columns>,
    /// The F3 overlay's vertices between rebuilds (`draw_debug_overlay_under`).
    debug_paint: RefCell<horizon_client::debug_overlay::PaintCache>,
    /// The F3 overlay's last reading of the refresh rate, and when it was taken.
    debug_refresh: std::cell::Cell<Option<(Instant, Option<u32>)>>,
    /// `Minecraft.gpuUtilization`, for the F3 line.
    gpu_utilization: horizon_client::perf_overlay::GpuUtilization,
    /// GPU Culling's Auto mode: what it has decided from the frames' CPU and GPU times.
    gpu_culling_auto: horizon_client::autotune::GpuCullingAuto,
    /// Dynamic Resolution: the scale it has the world at (`frame_autotune`).
    dynamic_resolution: horizon_client::dynamic_resolution::DynamicResolution,
    /// Logs a frame rate that fell far at unchanged settings.
    slowdown: frame_autotune::SlowdownWatch,
    /// The mobs `mob_geometry` drew last frame (`lastEntityRenderStateCount`).
    rendered_mobs: std::cell::Cell<usize>,
    distant_mobs: std::cell::RefCell<creatures::distant_mobs::DistantMobs>,
    /// Whether a native mod requested background blur for this frame (`apply_screen_blur`).
    screen_blur_requested: std::cell::Cell<bool>,
    /// This frame's `DrawContext::blur_region` calls, which are capped.
    blur_regions: native_hooks::BlurRegions,
    /// `ServerChunkCache.lastSpawnState` of each level: its spawnable chunks
    /// and each `MobCategory`'s count.
    spawn_counts: HashMap<Dim, (i32, [i32; 8])>,
    /// The natural spawning policy mods set on each level (`LevelRef::set_spawn_limits`,
    /// `set_spawn_flags`); a level with none spawns as vanilla. Kept while the world is open.
    spawn_policies: HashMap<mod_api::DimensionKey, natural_spawning::SpawnPolicy>,
    /// The passages mods registered in each level, and a client's copy (`native_passages.rs`).
    passages: native_passages::Passages,
    /// PauseScreen.showPauseMenu (false after F3+Escape).
    pause_menu: bool,
    pause_focus: Option<u8>,
    death_focus: Option<u8>,
    /// The screen ([`Game::key_screen`]) the menu focus belongs to. Another
    /// screen in front drops it, as `Gui.setScreen` drops the focus of the
    /// screen it leaves (`Screen.clearFocus`).
    focus_screen: u64,
    /// MultiPlayerGameMode.previousLocalPlayerMode (F3+N goes back to it).
    previous_mode: Option<horizon_client::command::args::GameMode>,
    gamemode_switcher: Option<horizon_client::game_mode_switcher::GameModeSwitcher>,
    /// The system clipboard (`KeyboardHandler.clipboardManager`).
    clipboard: horizon_client::clipboard::SystemClipboard,
    /// The game is handling a key, mouse or typed-text event, from the window or the
    /// control socket: the only time a mod reaches the clipboard (`with_user_input`).
    user_input: std::cell::Cell<bool>,
    /// Select All in the append-only text fields.
    text_selection: horizon_client::clipboard::AppendSelection,
    /// The world was saved for the application ending (`save_for_exit`).
    saved_for_exit: bool,
    /// A mod's read-only screen hook can queue the primary client's quit.
    client_quit: std::cell::Cell<ClientQuit>,
    /// Where a mod's screen hook moves the pointer next (`set_pointer`), in GUI pixels.
    pointer_request: std::cell::Cell<Option<(f32, f32)>>,
    pending_save: Option<saving::ClosingSave>,
    /// File paths dropped onto the window during the current event-loop pass,
    /// flushed once in `idle` (`about_to_wait`) to `screen_files_dropped`.
    pending_dropped_files: Vec<PathBuf>,
    /// Scheduled end of the server tick (`MinecraftServer.haveTime`).
    server_tick_deadline: Option<Instant>,
    /// The last world frame reached the swap chain. A window the compositor
    /// stops showing gets no frames, and the event loop must not spin on it.
    frame_drawn: bool,
    /// The world list's icon in progress (`GameRenderer.tryTakeScreenshotIfNeeded`):
    /// `None` without a local world, or once the save has its icon.png.
    world_icon: Option<WorldIcon>,
    /// The block a guest is acting on (game/network/lan_actions/interaction.rs).
    forced_hit: Option<Hit>,
    crosshair: client_targeting::Crosshair,
    /// Hotbar slot at pick time, before number keys change it.
    tick_selected: usize,
    /// What a mod put under the crosshair (`client_crosshair`), until the next pick.
    crosshair_answer: std::cell::Cell<Option<crosshair_answer::CrosshairAnswer>>,
    /// The part of a right click a guest's packet asks for (game/network/lan_actions/interaction.rs).
    guest_use: Option<GuestUse>,
    /// The last `use_hand` that ended the click did so with `FAIL`, which
    /// does not consume the action (handleUseItemOn's ANY_BLOCK_USE).
    use_failed: bool,
    /// The last `use_hand` ended with a mod block's own answer (`use_item_on` or
    /// `use_without_item` of a `BlockPart`), which the clicking client couldn't foresee.
    part_took_click: bool,
    block_use_original: Vec<(Hand, Option<ItemStack>)>,
    level_outbox: LevelOutbox,
    hub_outbox: HubOutbox,
    /// `LivingEntity.recentKineticEnemies`: when each player (a guest, or the
    /// window's own) last stabbed each entity this use.
    stabbed: HashMap<(Option<u32>, u32), i64>,
    /// The `stabbed` keys this use stabbed on a projectile: the spear_mobs
    /// trigger counts only living entities among the stabbed.
    stabbed_projectiles: HashSet<(Option<u32>, u32)>,
    /// End crystals are also excluded from the living-entity count.
    stabbed_crystals: HashSet<(Option<u32>, u32)>,
    /// The other players the acting player's spear can reach this turn,
    /// taken from the hub before it (`spear_players`).
    stab_players: Vec<spear_players::StabPlayer>,
    /// Spear stabs on players worked out in a guest's turn, landed once the
    /// hub is back (`land_player_stabs`).
    player_stabs: Vec<spear_players::StabBatch>,
    /// The movement a guest's client reported this tick
    /// (`ServerPlayer.getKnownMovement`), for their turn.
    known_movement: Vec3,
    /// `LivingEntity.lastKineticHitFeedbackTime` of the entities that felt a
    /// spear's hit (`spear::OWN` is this window's player), in game time.
    kinetic_feedback: HashMap<i32, i64>,
    lan_acting: Option<u32>,
    /// A mod asked for the command trees again (`native_refresh_commands`):
    /// the next server tick asks every mod for its commands and resends them.
    native_commands: native_server::NativeCommandState,
    /// The abilities of the server player whose turn it is (`as_guest`): their record's
    /// copy, which the turn reads and writes and `leave_guest` stores. None outside a turn.
    acting_abilities: Option<horizon_client::lan::abilities::PlayerAbilities>,
    /// Other players in the current guest turn, including borrowed ancestor bodies.
    lan_building_boxes: building_players::BuildingPlayers,
    /// A guest's `/save-all`: one entry per execution that asked for a save,
    /// with the feedback it decided while its source was current, saved once
    /// their turn ends (`run_guest_command`), their state back in their record.
    save_after_guest_turn: Vec<commands::DeferredSaveAll>,
    /// Guests whose records are displaced by nested player swaps, outer first.
    lan_guest_swaps: Vec<u32>,
    /// The outer dedicated command loan, which a synchronous function transfer may return
    /// and reborrow without discarding the command's immutable source.
    command_guest_turn: Option<Box<lan_actions::CommandGuestTurn>>,
    provenance_gone: Vec<lan_actions::Gone>,
    provenance_finished_guests: Vec<u32>,
    /// Outer vehicle(s) displaced by nested guest turns, outer first.
    lan_outer_ridings: Vec<Option<u32>>,
    /// The players whose place a guest took for a turn, outer first: a hit in that turn can
    /// still lend the body of the one who caused it (`outer_body_of!`).
    lan_outer_players: Vec<lan_actions::OuterPlayer>,
    /// Guests whose turn a panic inside its swap left open inside another turn: that turn's
    /// restore forgets them while their record is still displaced (`leave_guest`), and crash
    /// teardown keeps their last saved file (`keep_interrupted_players`).
    /// Cleared as each server tick starts: a panic something caught leaves a game that carried on.
    lan_interrupted_turns: Vec<u32>,
    /// Crash teardown left the integrated server's owner unplaced, or lost the hub: the save keeps
    /// the owner's player file, stats and advancements as last saved (`save_game_metadata`).
    keep_owner_files: bool,
    /// The integrated tick loop failed and began its crash stop (`stop_after_crash`): the stop
    /// the server's lifecycle runs after it is a crash's too, even if that one unwound.
    tick_loop_crashed: bool,
    /// Inside a server's stop: where each player is in its player phase (`StopSave`; a player
    /// not here is unsaved). The stop's fallback skips the saved, and the world's save after
    /// them writes no player file.
    stop_players: Option<HashMap<u128, lan::StopSave>>,
    /// Inside a server's stop: the players whose ender pearls the stop already took out of the
    /// world into their record. A retry or the fallback writes those, and doesn't take again.
    stop_pearls_taken: std::collections::HashSet<u128>,
    /// Live attachments and original snapshots retained during player replacement.
    player_state: original_player::PlayerState,
    /// The block the acting player is breaking (`break_block`): its destroy
    /// event, and the ones before it, are the player's own (`Level.levelEvent`
    /// with the player excluded); the events after it are not.
    lan_break_pos: Option<[i32; 3]>,
    /// Where a player's break puts the block's own drops instead of popping
    /// them (`PlayerRef::destroy_block` with `into_inventory`).
    break_collect: Option<Vec<ItemStack>>,
    /// The name of the guest `lan_acting` acts for (`Player.getName`).
    lan_acting_name: Option<String>,
    /// Their UUID (`Player.getUUID`).
    lan_acting_uuid: Option<u128>,
    /// Where the mods refused to prime TNT: the sound and game event the level
    /// queued right after the prime are dropped (`prime_tnt_event`).
    tnt_refused: Option<BlockPos>,
    /// Their permission level: an op's above 0 (`PlayerList.isOp`).
    lan_acting_permission: Option<u8>,
    /// The spawn protection radius that holds the acting guest back
    /// (`DedicatedServer.isUnderSpawnProtection` before the position test):
    /// None for an operator, without operators, or off a dedicated server.
    lan_acting_spawn_protection: Option<i32>,
    /// Their entity id, which the hub (often taken out of `lan` while they
    /// act) would otherwise have to be asked for.
    lan_acting_entity: Option<u32>,
    /// The host player's (UUID, entity id) while `lan_guest_views` swaps the
    /// host body out for a guest's view: the host is then in neither the
    /// guest list nor the body in place, so a hurt record naming the host
    /// by entity id resolves through this (`hurt_mob_who`). Set only
    /// around one guest view, restored after.
    guest_view_host: Option<([i32; 4], u32)>,
    /// Whether the player currently swapped into the game is connectionless.
    lan_acting_fake: bool,
    /// Whether the player currently swapped into the game is the hidden virtual operator.
    lan_acting_virtual_operator: bool,
    /// The acting guest has a delayed destroy standing: `ServerPlayerGameMode.tick` runs that
    /// branch instead of the dig's, so its dig sends no level event 2019 or 2020 this tick.
    lan_dig_events_held: bool,
    /// A fake player's `perform_action` in progress, and what it refused.
    fake_action: std::sync::Arc<native_server::FakeAction>,
    /// Command feedback to forward to a guest.
    chat_capture: Option<Vec<horizon_client::text::Text>>,
    /// Packets for the guest acting now, sent once its action returns.
    guest_packets: Vec<horizon_protocol::packets::play::Clientbound>,
    /// The acting guest's cooldowns, as (item, ticks): their packet needs the
    /// hub's item registry, which the guest's turn does not hold.
    guest_cooldowns: Vec<(Arc<str>, i32)>,
    /// The acting guest's own entity events (`ServerPlayer.connection.send`),
    /// sent with their entity id, which the guest's turn does not hold.
    guest_entity_events: Vec<i8>,
    /// The acting guest's equipment breaks (`onEquippedItemBroken`'s entity
    /// events), broadcast with their entity id once their turn ends.
    guest_equipment_breaks: Vec<i8>,
    /// `Level.playSound(player, …)` of the acting guest (event, position,
    /// volume, pitch and the `SoundSource` the vanilla caller names): sent to
    /// everyone near but that guest, whose own client plays it.
    guest_level_sounds: Vec<(String, [f64; 3], f32, f32, mod_api::SoundSource)>,
    /// `Player.playSound` of the acting guest (event, position, volume,
    /// pitch): `level.playSound(player, ...)` leaves the guest out, whose
    /// own client plays it.
    guest_player_sounds: Vec<(String, [f64; 3], f32, f32)>,
    /// Sounds bound to an entity this tick, for the players (`game/interface/level_sounds.rs`).
    bound_sounds: Vec<level_sounds::BoundSound>,
    /// `broadcastToAdmins` lines a guest's command queued, sent once it
    /// returns: the line, whether operators get it and whether the console
    /// logs it.
    admin_feedback: Vec<(horizon_client::text::Text, bool, bool)>,
    /// The server console is running a command: whether its feedback goes to
    /// the operators (`DedicatedServer.shouldInformAdmins`,
    /// `broadcast-console-to-ops`).
    console_broadcast: Option<bool>,
    /// The command the console is running came over RCON: its source is named `Rcon`
    /// (`RconConsoleSource.createCommandSourceStack`), not `Server`.
    rcon_source: bool,
    /// A dedicated server's operator, whitelist and ban lists, for `/op`,
    /// `/ban` and friends (`DedicatedPlayerList`).
    server_lists: Option<std::sync::Arc<std::sync::Mutex<dedicated::Lists>>>,
    /// The permission nodes and handler of the open server: gathered when it starts, dropped when it stops.
    permission_service: permission_service::PermissionService,
    /// The operator levels the built-in permission handler reads for the player a query asks
    /// about, and whether a query is being answered, so one asked again is refused as recursive.
    permission_query_state: native_permissions::QueryState,
    /// Boolean node answers kept per player for their command tree and what they see of players
    /// hidden by a node, until a resend or an operator change drops them.
    node_answers: node_answers::NodeAnswerCache,
    /// Players `player_hide_node` hid, by UUID, and the node that lets a viewer see them. Mirrored
    /// from `Hub::node_hidden` (shared across hubs via `SharedNames`).
    node_hidden: std::collections::HashMap<u128, mod_api::PermissionNode>,
    /// State of `/spectate`, `/posteffect`, `/debug`, `/waypoint` and friends.
    cmds: commands::extra::CommandExtras,
    /// The retained server reload listeners of the last successful reload.
    reload_resources: mod_api::RetainedListeners,
    ui: chat::UiState,
    combat: combat::CombatTracker,
    /// Each guest's own `CombatTracker`, out of `combat` between turns.
    guest_combat: horizon_client::fast_hash::FxHashMap<u32, combat::CombatTracker>,
    mount: mounts::MountState,
    stats: stats::Stats,
    score: scoreboard::ScoreState,
    fns: functions::FnState,
    bosses: bossbars::BossState,
    /// `Hud.bossOverlay`: the bars this window is showing.
    boss_overlay: horizon_client::boss_overlay::BossOverlay,
    exec: commands::execute::ExecState,
    rand_sequences: horizon_client::random_sequences::RandomSequences,
    /// `BrushableBlockEntity`'s brush counts of the blocks being brushed.
    brushing: brush::Brushing,
    border: horizon_client::worldborder::WorldBorder,
    /// `WorldBorderRenderer` and its render state.
    border_renderer: horizon_client::border_render::BorderRenderer,
    /// The camera's 16-block section when the wall was last invalidated.
    border_section: Option<[i32; 3]>,
    border_state: horizon_client::border_render::BorderRenderState,
    /// `Hud.tabList`: the player list's header, footer and heart states.
    tab_list: horizon_client::tab_list::TabList,
    subtitles: subtitle_hud::SubtitleState,
    adv: advancements::AdvState,
    restore_player_state: bool,
    stats_ui: stats_screen::StatsUi,
    adv_ui: advancements_screen::AdvUi,
    /// The Server Links screens' state (game/network/server_links.rs).
    links_ui: server_links::LinksUi,
    /// The report and bug report link an exception left for the disconnect screen
    /// (`DisconnectionDetails`, game/network/server_links.rs).
    disconnect_details: Option<server_links::DisconnectDetails>,
    camera_type: horizon_client::camera::CameraType,
    requested_camera_type: std::cell::Cell<Option<horizon_client::camera::CameraType>>,
    fangs: fangs::FangState,
    /// The local player as a model (third person, the inventory).
    player_model: Option<Mob>,
    /// Whether a player model may still carry a pose a mod set (`set_player_pose`) in an earlier
    /// frame: set while a mod listens, so the frame after the last listener left clears them once.
    /// Each window's own, since splitscreen windows share the thread.
    players_posed: bool,
    block_entity_tick_key: Option<block_entity_tick_items::Key>,
    block_entity_tick_items: Option<Box<block_entity_tick_items::Scope>>,
    /// Shapes a block entity published from inside its own tick (`block_entity_tick_shapes`).
    block_entity_tick_shapes: Option<Box<block_entity_tick_shapes::Scope>>,
    wasm_dispatch_failures: horizon_mod_runtime::dispatch_failures::DispatchFailures,
}
use horizon_gameplay::{dim::Dim, permission_service};

#[cfg(test)]
use game_device_recovery::alternate_after_loss;
use game_device_recovery::{DEVICE_RECOVERY_RETRY_DELAYS, recover_renderer_with_retry};
use game_gui_metrics::{GuiMetrics, GuiPointer};
#[cfg(target_os = "windows")]
use game_init::hwnd;
pub(super) use game_init::take_first_launch;
use game_init::{load_clouds, load_forcefield};
pub(crate) use game_init::{resolve_click_delays, run_with};
use game_level_bridge::{build_level_for_role, write_level_for_role};
use game_raycast::{
    camera_rotation, facing_offset, level_can_have_weather, pick_view_vector, player_arms, ray_box,
    rolled_camera, view_vector,
};
#[cfg(test)]
use game_raycast::{clip_start_source, outline_stop};
use game_render_frame::{ReloadOverlayFrame, configure_frame_timing};
use game_sleep::{MAX_SLEEP_TIMER, tick_sleep_timer};
use game_window_input::{HOTBAR_DIGITS, NUMERIC_KEYS};
use game_world_lifecycle::autosave_interval;
#[cfg(test)]
use game_world_lifecycle::reset_world_progress;

pub(crate) use closest_space::closest_space_nudge;
#[cfg(test)]
use inventory_input::drop_whole_stack;
pub use launch_api::{UsageError, exit_code};

use hud_render::{block_outline_drawn, debug_crosshair_drawn, is_game_master_block};
#[cfg(test)]
mod test_neighbourhood {
    //! Shared fixture step for tests that tick entities on prepared data.
    use super::*;

    impl Game<'_> {
        /// Loads the chunks within 2 columns of `(cx, cz)` that are not loaded yet.
        /// Entity ticking waits for every chunk in that 5x5 neighbourhood
        /// (`ChunkMap.prepareEntityTickingChunk`), so a fixture that ticks mobs,
        /// items or TNT in a chunk calls this after setting up its own chunks.
        pub(crate) fn load_ticking_neighbourhood(&mut self, cx: i32, cz: i32) {
            for z in cz - 2..=cz + 2 {
                for x in cx - 2..=cx + 2 {
                    if self.world.chunks.contains_key(&(x, z)) {
                        continue;
                    }
                    self.world.chunks.insert(
                        (x, z),
                        std::sync::Arc::new(horizon_client::chunk::Chunk::empty(x, z)),
                    );
                    // A chunk that is already registered keeps its ticks.
                    let _ = self
                        .block_ticks
                        .add_empty_chunk(horizon_core::position::ChunkPos::new(x, z));
                }
            }
        }
    }
}

/// A server's data load with no mods and no settings, for loaders under test.
#[cfg(test)]
fn test_server_load() -> horizon_world::native_load_context::LoadContext {
    use horizon_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs};
    LoadContext::new(
        DataLoadOrigin::ServerDataLoad,
        Arc::new(LoadInputs::new(Default::default(), Default::default())),
        [],
    )
}

#[cfg(test)]
#[path = "game/interface/tests/nested_orb_spawn_tests.rs"]
mod nested_orb_spawn_tests;

#[cfg(test)]
pub(crate) fn in_own_process(name: &str, body: impl FnOnce()) {
    const OWN_PROCESS: &str = "HORIZON_TEST_OWN_PROCESS";
    if std::env::var_os(OWN_PROCESS).is_some_and(|v| v == name) {
        return body();
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([name, "--exact", "--include-ignored", "--test-threads=1"])
        .env(OWN_PROCESS, name)
        .output()
        .unwrap();
    let report = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && report.contains("test result: ok. 1 passed;"),
        "{name} failed in its own process:\n{report}"
    );
}
#[cfg(test)]
#[path = "game/interface/tests/sign_chain_tests.rs"]
mod sign_chain_tests;

#[cfg(test)]
#[path = "game/interface/tests/sign_use_tests.rs"]
mod sign_use_tests;

#[cfg(test)]
#[path = "game/interface/tests/editbox_quirk_tests.rs"]
mod editbox_quirk_tests;

#[cfg(test)]
#[path = "game/interface/tests/camera_roll_tests.rs"]
mod camera_roll_tests;

#[cfg(test)]
#[path = "game/interface/tests/level_event_sound_share_tests.rs"]
mod level_event_sound_share_tests;

#[cfg(test)]
#[path = "game/interface/tests/loading_screen_keys_tests.rs"]
mod loading_screen_keys_tests;
