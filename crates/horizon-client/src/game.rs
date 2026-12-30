//! The playable game loop: streaming world, player simulation at 20 ticks/s,
//! block interaction, inventory and HUD.
use key_codes::{
    container_key_clones, drop_held_behind_dialog, follow_named_keymap, gameplay_has_keyboard,
    glfw_button, glfw_modifiers, keyboard_button,
};
use loading_screen::{
    App, Loading, leave_fullscreen_after, missing_resources, run_event_loop, unclean_start_recovery,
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
    /// The int providers a loot roll's `time_check` may name.
    int_providers: Arc<HashMap<String, serde_json::Value>>,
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
    mob_types: HashMap<String, Arc<MobType>>,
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
fn equipment_modifier_applies(group: &str, slot: &str) -> bool {
    group == slot
        || group == "any"
        || (group == "armor" && slot != "mainhand" && slot != "offhand")
        || (group == "hand" && (slot == "mainhand" || slot == "offhand"))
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
    sensing: Vec<BlockPos>,
    rest: Vec<BlockPos>,
    later: Vec<BlockPos>,
    /// Per-chunk section palettes holding an entity-sensing block, and a big
    /// dripleaf: with no such block in a section, the `entity_inside` sweep
    /// reads nothing there. Kept here (not per level) because the caches
    /// re-read a level whose chunks or reload changed under them.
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
    /// The items `tick_blocks` dropped while applying the entities' block
    /// contacts (a boat breaking a lily pad). Vanilla runs those in each
    /// entity's own tick (`applyEffectsFromBlocks`), inside the entity pass,
    /// so they too first tick on the next tick.
    contact_drops: std::ops::Range<u32>,
    particles: horizon_client::particles::ParticleEngine,
    /// `ItemPickupParticle`s: taken items, orbs and arrows flying to their collector.
    pickups: pickups::Pickups,
    /// Sign text being edited (`SignEditScreen`).
    sign_edit: Option<sign_edit::SignEditor>,
    /// An open book, book and quill or lectern screen.
    book: Option<books::BookScreen>,
    /// The last click on the book screen, for double clicks.
    book_last_click: Option<std::time::Instant>,
    /// Lecterns whose page-turn pulse is running (ticks left).
    lectern_pulses: Vec<((i32, i32, i32), i32)>,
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
    /// `Minecraft`'s attack handling, attack clicks since the last tick and
    /// the attack strength tickers the hand reads.
    clicks: horizon_client::first_person::Clicks<Option<ItemStack>>,
    attack_clicks: horizon_client::input_queue::ClickQueue,
    /// Use clicks since the last tick; `handleKeybinds` consumes them after the attack clicks.
    use_clicks: horizon_client::input_queue::ClickQueue,
    hand_strength: horizon_client::attack_strength::AttackStrength,
    settings: Settings,
    /// This player's touch layout (`horizon-touch.json`), loaded at client start.
    touch_settings: horizon_client_render::touch::Settings,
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
    hoppers: FxHashMap<(i32, i32, i32), machines::HopperState>,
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
    /// `Minecraft.hitResult` while the clicks of a tick act (game/network/remote/mod.rs
    /// `remote_handle_input`): picked once, so a creative break does not
    /// move the use that follows it past the broken block.
    tick_hit: std::cell::Cell<Option<Option<Hit>>>,
    /// The mob of that `hitResult`, picked with the item held at the pick
    /// (`LocalPlayer.raycastHitResult`: a spear's `attack_range`), before the
    /// tick's number keys change it.
    tick_mob: Option<Option<(usize, f64, [f64; 3])>>,
    /// The hotbar slot the tick's pick read, before its number keys selected another.
    tick_selected: usize,
    /// Number keys queued by mods via `ClientHost::click_mapping`: FIFO, 64 per drain, 1,024 max.
    hotbar_presses: horizon_client::input_queue::InputQueue<(u64, usize)>,
    /// Physical keyboard/gamepad hotbar number keys (`keyHotbarSlots[i].consumeClick`):
    /// `Minecraft.handleKeybinds` visits slots `0..9` in ascending order, at most once per slot
    /// per tick.
    physical_hotbar_presses: horizon_client::input_queue::HotbarQueue,
    /// Shared arrival order for physical and mod clicks.
    hotbar_seq: u64,
    physical_hotbar_stamps: [std::collections::VecDeque<u64>; 9],
    /// Set while a mod's `ClientHost::click_mapping` runs `key_pressed`: its number keys
    /// queue into `hotbar_presses` instead of `physical_hotbar_presses`.
    mod_hotbar_click: bool,
    /// Temporary override during `pick_tick_targets`' extended entity occlusion ray.
    entity_reach_override: std::cell::Cell<Option<f64>>,
    client_targeting: std::cell::Cell<mod_api::ClientTargeting>,
    /// What a mod put under the crosshair (`client_crosshair`), until the next pick.
    crosshair_answer: std::cell::Cell<Option<crosshair_answer::CrosshairAnswer>>,
    /// The part of a right click a guest's packet asks for (game/network/lan_actions/interaction.rs).
    guest_use: Option<GuestUse>,
    /// The last `use_hand` that ended the click did so with `FAIL`, which
    /// does not consume the action (handleUseItemOn's ANY_BLOCK_USE).
    use_failed: bool,
    block_use_original: Vec<(Hand, Option<ItemStack>)>,
    /// Level events of this tick for the guests, with their excluded source.
    lan_events: Vec<QueuedLevelEvent>,
    /// Jukebox level events 1010 (song name) and 1011 (`None`) for the guests;
    /// the song's network id is only known once the hub is in hand.
    lan_songs: Vec<([i32; 3], Option<String>)>,
    lan_cushion_breaks: Vec<(horizon_world::registry::BlockStateId, [f64; 3])>,
    /// Block events (position, b0, b1, state) and entity events (id, event) for the guests.
    lan_block_events: Vec<([i32; 3], i32, i32, u32)>,
    lan_entity_events: Vec<QueuedEntityEvent>,
    /// Successful crits (attacking guest, hit entity), queued while the hub is taken.
    lan_critical_hits: Vec<(Option<u32>, i32, bool)>,
    /// Spear stabs that landed (the stabbing guest), queued while the hub is
    /// taken: `broadcastEntityEvent(player, 2)`.
    lan_kinetic_hits: Vec<Option<u32>>,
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
    /// Global level events for every guest (`ServerLevel.globalLevelEvent`), with their level.
    lan_global_events: Vec<(&'static str, i32, [i32; 3], i32)>,
    /// `ContainerOpenersCounter`: how many players (the host and the guests)
    /// have each chest open.
    lid_openers: HashMap<(i32, i32, i32), i32>,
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

fn facing_offset(facing: &str) -> [i32; 3] {
    match facing {
        "north" => [0, 0, -1],
        "south" => [0, 0, 1],
        "west" => [-1, 0, 0],
        "east" => [1, 0, 0],
        "up" => [0, 1, 0],
        _ => [0, -1, 0],
    }
}
/// How far along `dir` (within `reach`) a ray from `eye` enters `b`.
fn ray_box(eye: [f64; 3], dir: [f64; 3], reach: f64, b: Aabb) -> Option<f64> {
    let (min, max) = (b.min_position(), b.max_position());
    let (lo, hi) = ([min.x, min.y, min.z], [max.x, max.y, max.z]);
    let (mut t0, mut t1) = (0.0f64, reach);
    for a in 0..3 {
        if dir[a].abs() < 1e-9 {
            if eye[a] < lo[a] || eye[a] > hi[a] {
                return None;
            }
            continue;
        }
        let (mut ta, mut tb) = ((lo[a] - eye[a]) / dir[a], (hi[a] - eye[a]) / dir[a]);
        if ta > tb {
            std::mem::swap(&mut ta, &mut tb);
        }
        t0 = t0.max(ta);
        t1 = t1.min(tb);
    }
    (t0 <= t1).then_some(t0)
}
/// `Entity.calculateViewVector`: float radians through `Mth.sin` and `Mth.cos`,
/// vanilla's 65536-entry table.
fn pick_view_vector(yaw: f32, pitch: f32) -> [f64; 3] {
    view_vector(yaw, pitch)
}
fn view_vector(yaw: f32, pitch: f32) -> [f64; 3] {
    let v = horizon_world::view_direction::view_vector(pitch, yaw);
    [v.x, v.y, v.z]
}
/// `Level.canHaveWeather`: sky light, no ceiling, and not the End (the one
/// level the rule names by id).
fn level_can_have_weather(sky_light: bool, has_ceiling: bool, is_end: bool) -> bool {
    sky_light && !has_ceiling && !is_end
}
/// `Camera.setRotation` (`rotationYXZ(π - yaw, -pitch, 0)`) for the player's
/// view, turned round in third-person front view (`Camera.update`).
fn camera_rotation(
    camera_type: horizon_client::camera::CameraType,
    yaw: f32,
    pitch: f32,
) -> glam::Quat {
    let (view_yaw, view_pitch) =
        if camera_type == horizon_client::camera::CameraType::ThirdPersonFront {
            (yaw + 180.0, -pitch)
        } else {
            (yaw, pitch)
        };
    glam::Quat::from_euler(
        glam::EulerRot::YXZ,
        std::f32::consts::PI - view_yaw.to_radians(),
        -view_pitch.to_radians(),
        0.0,
    )
}
/// `Camera.setRotation(yaw, pitch, roll)`'s last turn, `rotationYXZ`'s `-roll`, on a camera
/// rotation: what a mod's roll (`native_camera_roll`) does to what faces the camera. The
/// conjugate is `camera::view_roll(roll)` in front of the view.
fn rolled_camera(rotation: glam::Quat, roll: f32) -> glam::Quat {
    if roll == 0.0 {
        rotation
    } else {
        rotation * glam::Quat::from_rotation_z(-roll.to_radians())
    }
}
impl Game<'_> {
    /// The level in place, by the identifier it is actually named: a remote
    /// client's level as its server named it, else this game's dimension
    /// (`Dim::id` already names a custom dimension). `MobWorld.level` asks
    /// this, so a `GlobalPos` a mob records here keeps a custom level
    /// distinct from the overworld instead of aliasing it.
    fn level_key(&self) -> horizon_core::LevelKey {
        let level = self
            .remote
            .as_ref()
            .map(|r| r.level.as_str())
            .filter(|level| !level.is_empty())
            .unwrap_or_else(|| self.dim.id());
        horizon_core::LevelKey::parse(level)
            .ok()
            .filter(|key| !key.path().is_empty())
            .unwrap_or(horizon_core::LevelKey::OVERWORLD)
    }
    /// The level's dimension type: a mod's or a data pack's own when it has one, else the
    /// built-in level's.
    fn dimension_type(&self) -> &horizon_world::dimension_type::DimensionFacts {
        // A client of a server has the facts its server sent for the level, which are its own,
        // not the table the server's levels (in this process, for an integrated server) read.
        if let Some(facts) = self.remote.as_ref().and_then(|r| r.level_facts.as_deref()) {
            return facts;
        }
        // Else the level the server named, whether or not the client has the mod that
        // registered it (`self.dim` is then the Overworld).
        let level = self
            .remote
            .as_ref()
            .map(|r| r.level.as_str())
            .filter(|level| !level.is_empty())
            .unwrap_or_else(|| self.dim.id());
        self.dimension_facts_for(
            horizon_core::LevelKey::parse(level).unwrap_or(horizon_core::LevelKey::OVERWORLD),
        )
    }
    /// A client only knows its current level's type; other keys use built-in defaults.
    fn dimension_facts_for(
        &self,
        key: horizon_core::LevelKey,
    ) -> &horizon_world::dimension_type::DimensionFacts {
        use horizon_world::dimension_type::DimensionFacts;
        if let Some(remote) = &self.remote {
            if horizon_core::LevelKey::parse(&remote.level).ok() == Some(key)
                && let Some(facts) = remote.level_facts.as_deref()
            {
                return facts;
            }
            DimensionFacts::of_builtin_level(key)
        } else {
            DimensionFacts::of_level(key)
        }
    }
    fn dimension_type_of(
        &self,
        dim: Dim,
    ) -> &'static horizon_world::dimension_type::DimensionFacts {
        horizon_world::dimension_type::DimensionFacts::of_level(
            horizon_core::LevelKey::parse(dim.id()).unwrap_or(horizon_core::LevelKey::OVERWORLD),
        )
    }
    fn eye_position(&self) -> Option<[f64; 3]> {
        let p = self.player.as_ref()?;
        Some([
            p.position.x,
            p.position.y + f64::from(p.dimensions.eye_height),
            p.position.z,
        ])
    }
    /// The camera entity's eyes (`Minecraft.getCameraEntity().getEyePosition()`):
    /// the spectated entity's while a server camera holds another entity, the
    /// local player's otherwise — including a camera naming the player itself,
    /// which `remote_set_camera` clears back onto the player.
    fn camera_eye_position(&self) -> Option<[f64; 3]> {
        if let Some(e) = self.spectated_camera_snapshot() {
            let [x, y, z] = e.position;
            return Some([x, y + f64::from(e.eye_height), z]);
        }
        self.eye_position()
    }
    /// Where targeting starts and points: the eyes along the view. Every
    /// crosshair target (blocks, fluids, entities, mod raycasts) is found
    /// along this ray, so a tracked controller can stand in for it. It leads
    /// to the entity a mod aimed the crosshair at (`client_crosshair`).
    fn aim(&self) -> Option<([f64; 3], [f64; 3])> {
        let (eye, dir) = self.view_aim()?;
        Some((eye, self.crosshair_direction(eye).unwrap_or(dir)))
    }
    /// [`Self::aim`] along the view itself, whatever a mod aimed the crosshair at: the ray of
    /// an item that traces its own (`Item.getPlayerPOVHitResult`).
    fn view_aim(&self) -> Option<([f64; 3], [f64; 3])> {
        // Minecraft.pick: from the camera entity's eyes along its view
        // (LivingEntity.getViewYRot: the head's yaw).
        if let Some(e) = self.spectated_camera_snapshot() {
            let [x, y, z] = e.position;
            let eye = [x, y + f64::from(e.eye_height), z];
            return Some((eye, pick_view_vector(e.y_rot, e.x_rot)));
        }
        Some((self.eye_position()?, pick_view_vector(self.yaw, self.pitch)))
    }
    /// `Player.blockInteractionRange`: the block pick's and mining's reach.
    fn reach(&self) -> f64 {
        self.block_interaction_range()
    }
    /// Outline shapes that depend on more than the block state, as one box
    /// in block space: `LightBlock` and `ScaffoldingBlock.getShape` are a full
    /// block while the main hand holds the block's own item
    /// (`CollisionContext.isHoldingItem`), and `ShulkerBoxBlock.getShape`
    /// grows with the lid (`ShulkerBoxBlockEntity.getBoundingBox`).
    fn context_outline(
        &self,
        pos: [i32; 3],
        state: BlockStateId,
        player_context: bool,
        anims: &horizon_client::block_entity_anim::BlockEntityAnims,
    ) -> Option<[f64; 6]> {
        let name = &self.res.facts().get(state).name;
        if matches!(&**name, "minecraft:light" | "minecraft:scaffolding") {
            return (player_context && self.held().is_some_and(|s| *s.item == **name))
                .then_some([0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
        }
        if !self.res.behaviours().is_shulker_box(state) {
            return None;
        }
        // A ghost marked for targeting is drawn at rest, whatever lid the block it covers has.
        let progress = if self.world.targeted_ghost_at(pos) == Some(state) {
            0.0
        } else {
            anims.shulkers.get(&pos).map_or(0.0, |s| s.progress)
        };
        let facing = self
            .pack
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get("facing").cloned());
        let d = facing_offset(facing.as_deref().unwrap_or("up"));
        let mut b = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        for a in 0..3 {
            match d[a] {
                1 => b[a + 3] += 0.5 * f64::from(progress),
                -1 => b[a] -= 0.5 * f64::from(progress),
                _ => {}
            }
        }
        Some(b)
    }
    fn outline_context_kind(&self) -> horizon_world::collision_context::EntityContextKind {
        if self.spectated_camera_snapshot().is_some() {
            horizon_world::collision_context::EntityContextKind::Living
        } else {
            horizon_world::collision_context::EntityContextKind::Player
        }
    }
    /// A block's outline boxes in world space (`getShape` plus the random offset).
    fn outline_boxes(&self, pos: [i32; 3]) -> Vec<[f64; 6]> {
        self.outline_boxes_in_context(&self.world, &self.be_anims, pos, true)
    }
    fn outline_boxes_in_context(
        &self,
        world: &World,
        anims: &horizon_client::block_entity_anim::BlockEntityAnims,
        pos: [i32; 3],
        player_context: bool,
    ) -> Vec<[f64; 6]> {
        self.outline_boxes_iter(
            world,
            world.block(pos[0], pos[1], pos[2]),
            anims,
            pos,
            player_context,
        )
        .collect()
    }
    /// The declared outline uses vanilla's inside-ray test and interaction override.
    fn clip_declared_outline(
        &self,
        state: BlockStateId,
        pos: [i32; 3],
        origin: [f64; 3],
        dir: [f64; 3],
        reach: f64,
    ) -> Option<Hit> {
        use std::borrow::Cow;
        let facts = self.res.facts().get(state);
        let cached = self.collision.cached_shapes();
        let shape = cached.context_outline_shape(state, self.outline_context_kind());
        // A published outline is used as built, exactly where it was published: no offset.
        let published = self.published_shapes(state, pos);
        let boxes: Cow<'_, [Aabb]> = if let Some(published) = published {
            Cow::Borrowed(published.outline_shape().boxes())
        } else if let Some(shape) = shape {
            Cow::Borrowed(shape.boxes())
        } else if let Some(b) = self.context_outline(pos, state, true, &self.be_anims) {
            Cow::Owned(vec![Aabb::new(
                Vec3::new(b[0], b[1], b[2]),
                Vec3::new(b[3], b[4], b[5]),
            )])
        } else {
            Cow::Owned(
                facts
                    .outline
                    .iter()
                    .map(|b| Aabb::new(Vec3::new(b[0], b[1], b[2]), Vec3::new(b[3], b[4], b[5])))
                    .collect(),
            )
        };
        let offset = if facts.outline_offset && published.is_none() {
            self.pack
                .context
                .tables
                .offset(state, pos[0], pos[2])
                .unwrap_or([0.; 3])
        } else {
            [0.; 3]
        };
        let offset = Vec3::new(offset[0], offset[1], offset[2]);
        let interaction: Cow<'_, [Aabb]> = if let Some(shape) = cached.interaction_shape(state) {
            Cow::Borrowed(shape.boxes())
        } else {
            let facing = self
                .pack
                .assets
                .registry
                .state(state)
                .and_then(|s| s.properties.get("facing"))
                .map(String::as_str);
            Cow::Owned(
                interaction_shapes::boxes(&facts.name, facing)
                    .into_iter()
                    .map(|b| Aabb::new(Vec3::new(b[0], b[1], b[2]), Vec3::new(b[3], b[4], b[5])))
                    .collect(),
            )
        };
        let start = Vec3::new(origin[0], origin[1], origin[2]);
        let end = Vec3::new(
            origin[0] + dir[0] * reach,
            origin[1] + dir[1] * reach,
            origin[2] + dir[2] * reach,
        );
        let hit = horizon_world::interaction_shapes::clip_with_interaction_override(
            boxes.iter().map(|b| b.move_by(offset)),
            interaction.iter().copied(),
            start,
            end,
            BlockPos::new(pos[0], pos[1], pos[2]),
        )?;
        Some(Hit::from_block_hit(pos, &hit))
    }
    /// Voxel traversal against non-air, non-fluid blocks, clipped against
    /// each block's outline shape (`BlockGetter.clip` with `ClipContext.Block.OUTLINE`).
    fn pick(&self) -> Option<Hit> {
        // A guest of a hosted world acts on the block their client targeted.
        if let Some(hit) = self.forced_hit {
            return Some(hit);
        }
        if let Some(hit) = self.crosshair_answer_hit() {
            return hit;
        }
        if let Some(hit) = self.tick_hit.get() {
            return hit;
        }
        let (origin, dir) = self.aim()?;
        // GameRenderer.pick: the block ray runs out to the larger of the two
        // interaction ranges; filterHitResult then drops a hit past the block's.
        let block_reach = self.block_interaction_range();
        let entity_reach = self.entity_interaction_range();
        self.clip_targeting_ray(origin, dir, block_reach.max(entity_reach))
            .filter(|hit| {
                let distance: [f64; 3] = std::array::from_fn(|i| hit.point[i] - origin[i]);
                distance.iter().map(|v| v * v).sum::<f64>() <= block_reach.powi(2)
            })
    }
    /// The first block outline hit within `reach` along the unit `dir`.
    fn clip_ray(&self, origin: [f64; 3], dir: [f64; 3], reach: f64) -> Option<Hit> {
        self.clip_ray_fluids(origin, dir, reach, false)
    }
    /// Skip the shared push-out query for spectators and passengers.
    fn closest_space_nudge(&self, mod_boxes: &[Aabb]) -> [Option<f64>; 2] {
        match self.player.as_ref() {
            Some(p) if !p.spectator && self.riding.is_none() => {
                closest_space_nudge(p, &self.world, self.mob_suffocation(), mod_boxes)
            }
            _ => [None; 2],
        }
    }
    /// What the window decides for its player's body every tick: the look
    /// (Player.travel steers sprint-swimming by the pitch), Auto Jump (LocalPlayer.sendPosition), the slowdown of an
    /// item in use (LocalPlayer.modifyInput), the helmet's Respiration
    /// (decreaseAirSupply), the wings, leather boots on powder snow
    /// (PowderSnowBlock.canEntityWalkOnPowderSnow), freeze-immune wear
    /// (LivingEntity.canFreeze), the dimension's FAST_LAVA, the sleeping
    /// pose and blindness (Player.isMobilityRestricted, which stops a sprint).
    pub(crate) fn sync_player_body(&mut self, mod_boxes: &[Aabb]) {
        let glider = self.glider_worn();
        let sleeping = self.sleeping.is_some();
        let item_in_use = self
            .using
            .and_then(|(slot, _)| {
                if slot == shield::OFFHAND_SLOT {
                    self.offhand.as_ref()
                } else {
                    self.inventory.get(slot)?.as_ref()
                }
            })
            .map(|s| s.use_slowdown(self.items().get(&s.item)));
        let item_use_speed = item_in_use.map(|(speed, _)| speed);
        let item_use_slows_sprint = item_in_use.is_some_and(|(_, slows)| slows);
        let respiration = self.armor[0]
            .as_ref()
            .map_or(0, |s| s.enchantment_level("minecraft:respiration") as i32);
        let leather_boots = worn_boots::leather_boots(&self.armor);
        let freeze_immune = self.wears_freeze_immune();
        let burn_immune = self.wears_burn_from_stepping_immunity();
        let breathes_under_water = self.player_breathes_under_water();
        let nudge = self.closest_space_nudge(mod_boxes);
        let fast_lava = self.dimension_type().fast_lava;
        let blind = self.potions.effects.get("blindness").is_some();
        let Some(player) = self.player.as_mut() else {
            return;
        };
        player.nudge = nudge;
        player.mobility_restricted = blind;
        player.yaw = self.yaw;
        player.pitch = self.pitch;
        player.auto_jump_enabled = self.settings.auto_jump;
        player.item_use_speed = item_use_speed;
        player.item_use_slows_sprint = item_use_slows_sprint;
        player.respiration = respiration;
        player.glider = glider;
        // A client of a server, the window's own integrated one included, takes
        // the glide's end from the server's flag alone (`DATA_SHARED_FLAGS_ID`,
        // applied by the SetEntityData handler): vanilla's LocalPlayer never
        // ends a glide itself.
        player.server_owns_glide = self.remote.is_some();
        let _ = player.set_sleeping(sleeping);
        player.leather_boots = leather_boots;
        player.freeze_immune = freeze_immune;
        player.burn_from_stepping_immune = burn_immune;
        player.breathes_under_water = breathes_under_water;
        player.fluids.fast_lava = fast_lava;
    }
    /// Joins an item only after drop hooks have seen its constructor's motion.
    fn add_item_entity_prepared(
        &mut self,
        mut stack: ItemStack,
        position: [f64; 3],
        velocity: Option<[f64; 3]>,
        pickup_delay: u32,
        random: Option<spill::ItemRandom>,
    ) -> Option<(u32, [f64; 3])> {
        // `ExplorationMapFunction.run` searches from the roll's ORIGIN: the broken block or
        // the entity, which is where its drop appears.
        if !self.search_loot_maps(&mut stack, Some(position)) {
            return None;
        }
        let (id, velocity) =
            self.try_push_item_entity(stack, position, velocity, pickup_delay, random)?;
        self.join_item_entity(id, position);
        Some((id, velocity))
    }
    /// The block entity at `pos` saved with its id and position
    /// (`saveWithFullMetadata`), or the saved one Horizon keeps as loaded:
    /// what a broken block's loot sees as `LootContextParams.BLOCK_ENTITY`.
    fn loot_block_entity(&self, pos: [i32; 3], block: &str) -> Option<horizon_core::nbt::Tag> {
        let key = (pos[0], pos[1], pos[2]);
        let Some(entity) = self.world.block_entities.get(&key) else {
            return spill::saved_entity(&self.world, pos);
        };
        // The model encode alone drops the fields Horizon keeps outside it (a
        // container's `components`/`lock`, another type's unmodelled keys);
        // merge the tag it was loaded with back in, as a chunk save does.
        let source = self.world.block_entity_source(key);
        Some(horizon_client::save::full_block_entity_data(
            key,
            entity,
            block,
            source,
            self.world.block_name(key),
            self.world.block_lock(key),
        ))
    }
    /// `CampfireBlock.isSmokeyPos` at `pos` from this game's own readers:
    /// a loot place is captured for every roll, so it must not build a
    /// `MobWorld` (and its mob/team view) to ask.
    pub(in crate::game) fn smokey_at(&self, pos: [i32; 3]) -> bool {
        horizon_client::beehive::smokey_with_source(
            pos,
            |x, y, z| &self.res.facts().get(self.world.block(x, y, z)).name,
            |x, y, z, key| {
                self.pack
                    .assets
                    .registry
                    .state(self.world.block(x, y, z))
                    .and_then(|s| s.properties.get(key))
                    .map(String::as_str)
            },
            |tag, block| {
                self.items()
                    .block_tags
                    .get(tag)
                    .is_some_and(|s| s.contains(block))
            },
            |x, y, z| {
                let mut scene = horizon_client::collisions::SceneCollisions {
                    world: &self.world,
                    binding: self.collision,
                    subject: None,
                };
                self.collision
                    .collision_shape_with_context(
                        &mut scene,
                        self.world.block(x, y, z),
                        horizon_core::position::BlockPos::new(x, y, z),
                        &horizon_world::collision_context::CollisionContext::empty(false),
                    )
                    .map(|shape| {
                        let offset = Vec3::new(f64::from(x), f64::from(y), f64::from(z));
                        shape.boxes().iter().map(|b| b.move_by(offset)).collect()
                    })
                    .unwrap_or_default()
            },
            |x, y, z| self.mod_smokey_source(x, y, z),
        )
    }
    /// Where a loot roll at `origin` happens, for a mod's own loot kinds:
    /// the block entity it may copy from, the block and light facts at the
    /// origin (`LocationPredicate`), and this level as
    /// `LootContext.getLevel` gives it (`Level.isRaining`: rain above 0.2;
    /// `isThundering`: thunder above 0.9; neither where `canHaveWeather` is
    /// false: a level with a ceiling or no sky light, or the End).
    fn loot_place_at(
        &self,
        origin: [f64; 3],
        block_entity: Option<horizon_core::nbt::Tag>,
    ) -> horizon_world::loot::LootPlace {
        self.loot_place_with_block(origin, block_entity, None)
    }
    /// `loot_place_at` for the roll of a block that is gone from the world
    /// (broken, blown up): `at_state` is the state it had, which the origin's
    /// block facts report in place of what the level holds there now.
    fn loot_place_with_block(
        &self,
        origin: [f64; 3],
        block_entity: Option<horizon_core::nbt::Tag>,
        at_state: Option<BlockStateId>,
    ) -> horizon_world::loot::LootPlace {
        let (rain, thunder) = self.world.weather.levels(1.0);
        // Level.canHaveWeather: sky light, no ceiling and not the End.
        let weather =
            self.world.shape.sky_light && !self.world.shape.has_ceiling && self.dim != Dim::End;
        // `BlockEntity.collectComponents` for a block predicate's `components`.
        let block_entity_components = block_entity.as_ref().map(|tag| {
            horizon_core::nbt::Tag::Compound(crate::block_entity_item::collected_components(tag))
        });
        let pos = origin.map(|v| v.floor() as i32);
        // `Level.isLoaded`: outside the build height or in an unloaded chunk
        // there is no block, light or fluid to read; those facts stay unset
        // so a predicate asking for them fails instead of reading the air and
        // full light an absent chunk falls back to. A caller that passes the
        // state a block broke with keeps it.
        let loaded = self.world.is_loaded_at(pos[0], pos[1], pos[2]);
        // A broken block's own drops still name it after the removal, so the
        // caller passes the state it broke; every other roll reads the block
        // it started on.
        let state = at_state.or_else(|| loaded.then(|| self.world.block(pos[0], pos[1], pos[2])));
        let facts = state.map(|state| self.res.facts().get(state));
        let packed = loaded.then(|| self.world.light(pos[0], pos[1], pos[2]));
        // `Level.getFluidState` at the origin: a known block with no
        // fluid is the captured empty fluid; no known block (unloaded,
        // no supplied state) leaves it uncaptured so a fluid predicate
        // fails there, as `FluidPredicate` does unloaded.
        let fluid = facts.map(|facts| match facts.fluid {
            crate::blocks::Fluid::Water => "minecraft:water".to_owned(),
            crate::blocks::Fluid::Lava => "minecraft:lava".to_owned(),
            _ => "minecraft:empty".to_owned(),
        });
        horizon_world::loot::LootPlace {
            origin: Some(origin),
            block_entity,
            block_entity_components,
            level: Some(horizon_world::loot::LootLevel {
                dimension: self.dim.id().to_owned(),
                game_time: self.world.game_time,
                day_time: self.world.day_time,
                raining: weather && rain > 0.2,
                thundering: weather && thunder > 0.9,
                clocks: self.loot_clocks(),
                int_providers: world_providers!(self).shared_ints(),
            }),
            // `Level.getBiome` at ORIGIN: the chunk holds the biome even
            // outside the build height, so only a missing chunk has none.
            biome: self
                .world
                .chunks
                .get(&(pos[0] >> 4, pos[2] >> 4))
                .map(|chunk| {
                    world_biomes!(self)
                        .name(chunk.biome(pos[0], pos[1], pos[2]))
                        .to_owned()
                }),
            block: state.map(|state| horizon_world::loot::LootBlockState {
                name: self.res.facts().get(state).name.to_string(),
                properties: self
                    .pack
                    .assets
                    .registry
                    .state(state)
                    .map(|s| s.properties.clone())
                    .unwrap_or_default(),
            }),
            // Level.getMaxLocalRawBrightness: block light, or sky light less
            // the sky darkening.
            light: packed.map(|packed| {
                let sky = i32::from(packed >> 4);
                i32::from(packed & 15).max(sky - self.sky_darken())
            }),
            can_see_sky: packed.map(|packed| packed >> 4 >= 15),
            fluid,
            // Read from the block at the origin (or the state a broken
            // block left): captured exactly where `state` was read.
            fluid_captured: state.is_some(),
            // `StructureManager.getStructureAt` / `getStructureWithPieceAt`
            // at the origin: which structures' start boxes reach it, and
            // whether one of their pieces covers it too.
            structures: loaded.then(|| {
                self.structures_reaching(pos)
                    .into_iter()
                    .map(|(name, piece)| horizon_world::loot::LootStructure { name, piece })
                    .collect()
            }),
            // `CampfireBlock.isSmokeyPos` at the origin's block, as the
            // advancement predicate view reads it.
            smokey: loaded.then(|| self.smokey_at(pos)),
        }
    }
    /// `Block.getDrops` for a block a player breaks: the block's loot table
    /// with the player as `this`, drawing from its server random sequence
    /// (`LootContext.Builder.create`), else the level random. The roll's
    /// origin is the block's centre and `block_entity` the entity it had, with `implicit` the
    /// components a mod block entity added (`mod_entity_components`) before it was removed.
    fn block_loot_at(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        held: Option<&ItemStack>,
        block_entity: Option<horizon_core::nbt::Tag>,
        implicit: Option<horizon_core::nbt::Compound>,
    ) -> Vec<ItemStack> {
        let dynamic = self.pending.dynamic(pos, &self.items().component_defaults);
        let mut place =
            self.loot_place_with_block(pos.map(|v| f64::from(v) + 0.5), block_entity, Some(state));
        api_values::add_implicit_components(&mut place.block_entity_components, implicit);
        let (_, entity) = self.native_clicker();
        let mut drops = horizon_world::loot::with_native_loot_place(place, || {
            let roll = horizon_client::items::BlockLootRoll {
                held,
                dynamic: &dynamic,
                breaker: true,
                ..Default::default()
            };
            self.roll_block_loot(pos, state, Some(entity as u32), roll)
        });
        let player = self.native_acting_id();
        self.native_block_loot(pos, state, Some(player), held, None, &mut drops);
        drops
    }
    /// `Player.drop`: the statistics and a thrown item entity in front of the player.
    pub(super) fn player_drop(&mut self, thrown: ItemStack) -> Option<u32> {
        if thrown.count == 0 || &*thrown.item == "minecraft:air" {
            return None;
        }
        let eye = self.eye_position()?;
        // LivingEntity.drop: every drop swings the main hand, a menu's
        // THROW and a creative tab's drop included.
        self.swing_hand(Hand::Main, SwingAnimation::DEFAULT);
        // ServerPlayer.drop: the drop statistics, only when an item entity came of it.
        let (item, count) = (thrown.item.clone(), thrown.count as i32);
        let dropped = self.throw_from_eyes(thrown, eye, false, true)?;
        self.award_stat("dropped", &item, count);
        self.award_custom_stat("drop", 1);
        Some(dropped)
    }
    /// `Player.drop(stack, false, thrown_from_hand)`: the stack thrown from the eyes along the
    /// view, the main hand swinging for every drop (`LivingEntity.drop`; `PREDICTED` only keeps
    /// the swing from being sent back to the player who made it). `thrown_from_hand` names the
    /// player as the thrower, as the drop key does. The item's id, none for an empty stack or a
    /// toss a mod canceled.
    pub(super) fn drop_stack_from_eyes(
        &mut self,
        stack: ItemStack,
        thrown_from_hand: bool,
    ) -> Option<u32> {
        if stack.count == 0 || &*stack.item == "minecraft:air" {
            return None;
        }
        self.swing_hand(Hand::Main, SwingAnimation::DEFAULT);
        let eye = self.eye_position()?;
        self.throw_from_eyes(stack, eye, false, thrown_from_hand)
    }
    /// The UUID of the player acting: the guest whose turn it is, else the host.
    pub(super) fn acting_player_uuid(&mut self) -> [i32; 4] {
        match self.lan_acting_uuid {
            Some(guest) => horizon_client::lan::playerdata::uuid_ints(guest),
            None => self.level.ensure_player_uuid(),
        }
    }
    /// `Entity.doWaterSplashEffect` for a dropped item. The client draws the
    /// bubble and splash particles (`Level.addParticle` is empty on a server).
    /// The server plays `entity.generic.splash` (`Entity.playSound`); a
    /// client's `playSeededSound` ignores that call.
    pub(super) fn apply_item_splash(&mut self, splash: horizon_client::entities::ItemSplash) {
        use horizon_client::entities::ItemSplash;
        let client = self.options.execution_role.is_client();
        match splash {
            ItemSplash::Sound { at, volume, pitch } if !client => {
                self.audio
                    .play("minecraft:entity.generic.splash", Some(at), volume, pitch);
            }
            ItemSplash::Particle {
                bubble,
                at,
                velocity,
            } if client => {
                use horizon_client::particles::{ParticleOptions, ParticleType};
                let kind = if bubble {
                    ParticleType::Bubble
                } else {
                    ParticleType::Splash
                };
                self.particles
                    .add(&ParticleOptions::simple(kind), at, velocity);
            }
            _ => {}
        }
    }
    /// `Block.fallOn` for item `id`, which fell `distance` onto the block at `on`
    /// (`Entity.checkFallDamage`): a mod block's `fall_on` Part hears it, through the same
    /// `block_contact::fall` as a player's and a mob's landing. An item takes no fall damage.
    /// Nothing is lent or built unless a Part of that block listens.
    fn item_fall_on(&mut self, id: u32, on: horizon_core::position::BlockPos, distance: f64) {
        let state = self.world.block(on.x, on.y, on.z);
        if !horizon_client::block_contact::fall_listens(state) {
            return;
        }
        let mut lent = horizon_client::health::LentLevel::take(&mut self.world);
        // A native fall_on Part can unwind. Keep the persistent level carrier
        // outside the callback's temporary views, and return its progressed state
        // before propagating the original panic. This does not restore the item batch.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut level = horizon_client::health::DamageLevel::lent(
                &self.world,
                self.pack.assets.registry,
                &mut lent,
                Some(world_items!(self)),
                Some(&self.pack.block_registries),
                &self.damage_hooks,
            );
            let contact = horizon_client::block_contact::Contact {
                entity: id as i32,
                kind: "minecraft:item",
                state,
                position: on,
            };
            let _ = horizon_client::block_contact::fall(&mut level, contact, distance, 0.0);
        }));
        lent.give_back(&mut self.world);
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
    }
    /// The item entities `tick_dropped_items` took out, back in the level,
    /// before those its hooks spawned meanwhile (`addFreshEntity` appends).
    /// They keep their join numbers; the spawned ones got theirs on joining.
    fn put_back_dropped(&mut self, items: horizon_client::join_seq::JoinList<ItemEntity>) {
        self.dropped.restore(
            items,
            horizon_client::join_seq::RestoreOrder::SurvivorsFirst,
        );
    }
    /// Run vanilla block behaviour against the world through `LevelAccess`.
    fn with_level<R>(
        &mut self,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        self.with_level_players(true, f)
    }
    /// [`with_level`](Self::with_level) for a question about the level alone (the weather, a biome, the
    /// blocks) that reads no entity and writes nothing: the guests of the level are not listed (their boxes,
    /// fire places, hooks and open menus stay empty). The rain check of every player each tick asked through
    /// `with_level`, which walked every guest several times for each player.
    pub(super) fn with_level_alone<R>(
        &mut self,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        self.with_level_players(false, f)
    }
    /// `with_level` for a placement from `stack`, which the mod blocks asked whether they may be
    /// replaced (`can_be_replaced`) then see. It is copied only when one of them listens.
    pub(super) fn with_placed_stack<R>(
        &mut self,
        stack: &ItemStack,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        let placed = mod_api::__private::has_part_hook(mod_api::HookId::CanBeReplaced)
            .then(|| stack.clone());
        self.with_level(|behaviours, level, ticks| {
            level.placed_stack = placed;
            f(behaviours, level, ticks)
        })
    }
    /// Read-only `GameLevel` view for dry-run queries (such as `LevelRef::state_for_placement`):
    /// shares `GameLevel` construction with [`with_level`](Self::with_level), but skips entity/trigger/
    /// container snapshots and `ensure_stateful_entity_table`, passes `&GameLevel` and `&Ticks` shared,
    /// and never drains queued spills, LAN particles, or native sounds.
    pub(super) fn with_level_dry<R>(
        &mut self,
        f: impl FnOnce(&Behaviours, &GameLevel<'_>, &Ticks) -> R,
    ) -> R {
        let open_containers: Vec<(i32, i32, i32)> = Vec::new();
        let golem_chests: Vec<(i32, i32, i32)> = Vec::new();
        self.with_level_inner(
            LevelViewSnapshots {
                player_box: None,
                guest_boxes: Default::default(),
                building_player_boxes: None,
                player_collision: None,
                cart_boxes: Vec::new(),
                arrow_boxes: Vec::new(),
                fire_players: Vec::new(),
                trigger_hooks: Vec::new(),
                trigger_extras: Vec::new(),
                open_containers: &open_containers,
                golem_chests: &golem_chests,
            },
            |behaviours, level, ticks| f(behaviours, level, ticks),
        )
        .0
    }
    fn with_level_players<R>(
        &mut self,
        players: bool,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        self.ensure_stateful_entity_table();
        // Spectators ignore block triggers (Entity.isIgnoringBlockTriggers).
        let spectator = self.spectator();
        let triggers_blocks = !spectator && !self.current_staff_vanished();
        let player_box = self.player.as_ref().filter(|_| triggers_blocks).map(|p| {
            let w = f64::from(p.dimensions.width) / 2.0;
            (
                [p.position.x - w, p.position.y, p.position.z - w],
                [
                    p.position.x + w,
                    p.position.y + f64::from(p.dimensions.height),
                    p.position.z + w,
                ],
            )
        });
        let player_collision = self.player.as_ref().filter(|_| !spectator).map(|p| {
            let main_hand = self.inventory.get(self.selected).and_then(Option::as_ref);
            PlayerCollision {
                y: p.position.y,
                descending: p.velocity.y < 0.0,
                fall_distance: p.fall_distance,
                main_hand_item: main_hand.map_or_else(
                    || Arc::from("minecraft:air"),
                    |stack| Arc::clone(&stack.item),
                ),
                main_hand_count: main_hand.map_or(0, |stack| stack.count as i32),
                leather_boots: worn_boots::leather_boots(&self.armor),
            }
        });
        let cart_boxes = self
            .carts
            .iter()
            .map(|c| {
                let bounds = c.bounds();
                (
                    bounds.min_position().components(),
                    bounds.max_position().components(),
                )
            })
            .collect();
        let arrow_boxes = self
            .creatures
            .projectiles
            .iter()
            .filter(|p| p.arrow.is_some())
            .map(|p| p.position)
            .chain(self.tridents.iter().map(|t| t.position))
            .map(|at| {
                let b = horizon_client::arrows::arrow_bounds(at);
                (b.min_position().components(), b.max_position().components())
            })
            .collect();
        let (guest_boxes, guest_fire, guest_hooks, guest_containers) = if players {
            self.lan_level_guests()
        } else {
            Default::default()
        };
        let building_player_boxes = (players && self.lan_acting.is_some())
            .then(|| self.lan_building_boxes.boxes(self.dim, self.lan.as_ref()));
        let fire_players: Vec<[f64; 3]> = self
            .player
            .iter()
            .filter(|_| triggers_blocks)
            .map(|p| [p.position.x, p.position.y, p.position.z])
            .chain(guest_fire)
            .collect();
        let mut trigger_hooks: Vec<(Aabb, bool)> = fishing::hook_in(&self.hook, self.dim)
            .into_iter()
            .map(|h| (h.bounds(), h.applies_block_effects()))
            .collect();
        trigger_hooks.extend(guest_hooks);
        // EntityType.LIGHTNING_BOLT: 0 x 0.
        let trigger_extras: Vec<Aabb> = self
            .bolts
            .iter()
            .map(|b| {
                let at = Vec3::new(b.at[0], b.at[1], b.at[2]);
                Aabb::new(at, at)
            })
            .collect();
        // `ContainerOpenersCounter.getEntitiesWithContainerOpen`: the players
        // whose menu still holds a container of the block at a position. A
        // double chest answers for both halves (`ChestBlockEntity$1` takes a
        // `CompoundContainer`), and a spectator's menu counts for nothing.
        let mut open_containers: Vec<(i32, i32, i32)> = Vec::new();
        for key in self
            .container
            .into_iter()
            .filter(|_| triggers_blocks)
            .chain(guest_containers)
        {
            open_containers.push(key);
            if let Some(other) = self.chest_other_half(key) {
                open_containers.push(other);
            }
        }
        // CopperGolem.hasContainerOpen: the chest a golem opened, and its other half.
        let mut golem_chests: Vec<(i32, i32, i32)> = Vec::new();
        for &key in self.world.chest_openers.keys() {
            golem_chests.push(key);
            golem_chests.extend(self.chest_other_half(key));
        }
        let (result, client_block_changes) = self.with_level_inner(
            LevelViewSnapshots {
                player_box,
                guest_boxes,
                building_player_boxes,
                player_collision,
                cart_boxes,
                arrow_boxes,
                fire_players,
                trigger_hooks,
                trigger_extras,
                open_containers: &open_containers,
                golem_chests: &golem_chests,
            },
            f,
        );
        for (pos, old, new) in client_block_changes {
            self.deferred_client_block_changed(pos, old, new);
        }
        self.flush_spill();
        if self.lan.is_some() {
            self.flush_lan_particles();
            self.flush_native_sounds();
        }
        result
    }
    fn with_level_inner<R>(
        &mut self,
        snapshots: LevelViewSnapshots<'_>,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> (R, Vec<(BlockPos, BlockStateId, BlockStateId)>) {
        let darken = self.sky_darken();
        let (rain, thunder) = self.weather_levels(1.0);
        let dimension = self.dim.level();
        let rules = self.level_rules();
        let native_authoritative = self.native_authoritative();
        // The selection `level_environment_in` makes, by field so the level
        // below can still borrow the world mutably: a server's own stack for
        // a remote level, else any active test timelines or bound world
        // environment for this dimension's type, else the built-in environment.
        let type_id = &self.dimension_type_of(self.dim).id;
        let environment = match &self.remote {
            Some(remote) => remote.level_environment.as_ref().map(|own| &own.base),
            None => self
                .test_timelines
                .get(&self.dim)
                .map(|(_, env)| env)
                .or_else(|| {
                    self.world_tables
                        .as_ref()?
                        .bound
                        .environment(self.dim.id(), type_id)
                }),
        }
        .unwrap_or_else(|| match self.dim {
            Dim::Overworld => self.res.environment(),
            Dim::Extra(_) => horizon_client::environment::Environment::for_level(
                self.dim.id(),
                self.res.environment(),
            ),
            Dim::Nether => self.res.nether_environment(),
            Dim::End => self.res.end_environment(),
        });
        // The clocks a timeline layer may read: the active and End clocks and
        // every clock this world has met, at this tick's totals.
        let mut clock_times: Vec<(&str, i64)> =
            Vec::with_capacity(self.ui.command_clocks.len() + 2);
        let active = if self.ui.active_clock.is_empty() {
            // `OVERWORLD_CLOCK` (game/interface/chat.rs).
            "minecraft:overworld"
        } else {
            &self.ui.active_clock
        };
        clock_times.push((active, self.named_clock_time(active)));
        clock_times.push((
            "minecraft:the_end",
            self.named_clock_time("minecraft:the_end"),
        ));
        for name in self.ui.command_clocks.keys() {
            clock_times.push((name, self.named_clock_time(name)));
        }
        let other_entities = entity::entity_lists_of!(self, without_carts);
        let state_transforms = self.state_transforms();
        let mut level = GameLevel {
            provenance_mint: provenance_mint::MintHost::new(self.lan.as_ref(), self.dim),
            cake_probe: false,
            cake_requested: std::cell::Cell::new(false),
            cake_answer: None,
            placed_stack: None,
            api_level: self.level(self.dim.id()),
            command_block_transition: None,
            positions: piston_carry_state::PositionState {
                gateways: &mut self.be_anims.gateway_servers,
                hoppers: &mut self.hoppers,
            },
            border: self.border.geometry(),
            redstone_experiments: self
                .level
                .enabled_features
                .iter()
                .any(|feature| feature == "minecraft:redstone_experiments"),
            exploits: self.exploits,
            cart_boxes: snapshots.cart_boxes,
            item_frames: &self.item_frames,
            carts: &mut self.carts,
            arrow_boxes: snapshots.arrow_boxes,
            other_entities,
            crystals: &self.crystals,
            trigger_hooks: snapshots.trigger_hooks,
            trigger_extras: snapshots.trigger_extras,
            world: &mut self.world,
            client_random: self.particles.level_random(),
            facts: self.res.facts(),
            collision: self.collision,
            events: &mut self.level_events,
            queued_explosions: &mut self.queued_explosions,
            dimension,
            darken,
            environment,
            clock_times,
            int_providers: world_providers!(self).shared_ints(),
            raining: rain > 0.2,
            thundering: thunder > 0.9,
            enabled_features: self
                .remote
                .as_ref()
                .map_or(&self.level.enabled_features, |remote| &remote.features),
            player_box: snapshots.player_box,
            guest_boxes: snapshots.guest_boxes,
            building_player_boxes: snapshots.building_player_boxes,
            player_collision: snapshots.player_collision,
            biomes: world_biomes!(self),
            seed: self.level.seed,
            behaviours: self.res.behaviours(),
            items: world_items!(self),
            synced_tags: self
                .remote
                .as_ref()
                .map(|r| horizon_protocol::registry::SyncedNames {
                    builtin: &r.builtin,
                    dynamic: &r.registries,
                }),
            recipes: world_recipes!(self),
            // A client rolls no loot (LootTable.getRandomItems needs a
            // ServerLevel): it doesn't load the tables on its game thread.
            loot: if self.remote.is_some() {
                None
            } else {
                self.server_loot.get()
            },
            registry: self.pack.assets.registry,
            block_registries: &self.pack.block_registries,
            block_tables: native_block_states::BlockTables {
                registry: self.pack.assets.registry,
                block_registries: &self.pack.block_registries,
                facts: self.res.facts(),
                behaviours: self.res.behaviours(),
                items: world_items!(self),
                tag_items: world_tag_items!(self),
                motion: self.motion,
                collision: self.collision,
                suffocation: match &self.world_tables {
                    Some(t) => &t.suffocation,
                    None => self.res.suffocation(),
                },
                mob_data: self.res.rest.get().map(|rest| &rest.mob_data),
                mob_types: self.res.rest.get().map(|rest| &rest.mob_types),
                stations: match &self.world_tables {
                    Some(t) => &t.stations,
                    None => self.res.stations(),
                },
                profession_declarations: self.mods.profession_declarations.get().map(Vec::as_slice),
                state_transforms,
            },
            rules,
            difficulty: i32::from(self.ui.difficulty),
            fire_players: snapshots.fire_players,
            rand_sequences: &mut self.rand_sequences,
            pending: &mut self.pending,
            spill: &mut self.spill,
            tickets: self.tickets.levels(),
            command_harness_scheduled_tick_range: self.command_harness_scheduled_tick_range,
            random_tick_sections: &mut self.random_tick_sections,
            lid_openers: &mut self.lid_openers,
            open_containers: snapshots.open_containers,
            golem_chests: snapshots.golem_chests,
            client_side: self.remote.is_some(),
            client_block_changes: Vec::new(),
            native_authoritative,
            native_player: self.lan_acting_uuid,
            native_player_entity: self.lan_acting_entity.map(|id| id as i32),
            debug: self.world_debug,
            native_sounds: &mut self.creatures.lan_sounds,
            loop_context: &self.loop_context,
            native_particles: &mut self.creatures.lan_particles,
            sound_seeds: self.lan.as_ref().map(|host| &host.hub),
            drop_tool: None,
            drop_entity: None,
            drop_breaker_at: None,
            drop_into: None,
        };
        let result = f(self.res.behaviours(), &mut level, &mut self.block_ticks);
        (result, level.client_block_changes)
    }
    /// [`with_level`](Self::with_level) for a callback that does something only at a block of `class`
    /// (a bell's, a big dripleaf's or a target block's projectile hit: each answers `false` or `None` at
    /// any other block, which is `R::default()`). The block is read first, and the level (with every
    /// player of it listed, each time) is built only when the block is of that class. Where the call is
    /// left out, what `with_level` does around its callback is done all the same: the stateful entity
    /// table before, the spill and the queued particles and sounds after.
    pub(super) fn with_level_at_class<R: Default>(
        &mut self,
        pos: [i32; 3],
        class: horizon_world::level::classes::Class,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        #[cfg(test)]
        let build_always = BUILD_LEVEL_AT_ANY_BLOCK.get();
        #[cfg(not(test))]
        let build_always = false;
        if !build_always {
            let state = self.world.block(pos[0], pos[1], pos[2]);
            if !self.res.behaviours().data(state).is(class) {
                self.skip_level_call();
                return R::default();
            }
        }
        self.with_level(f)
    }
    /// What [`with_level`](Self::with_level) does besides building the level and running the callback.
    fn skip_level_call(&mut self) {
        self.ensure_stateful_entity_table();
        self.flush_spill();
        if self.lan.is_some() {
            self.flush_lan_particles();
            self.flush_native_sounds();
        }
    }
    pub(super) fn native_block_ignite_allowed(
        &mut self,
        pos: BlockPos,
        cause: &'static str,
    ) -> bool {
        self.with_level(|_, level, _| level.allow_block_ignite(pos, cause))
    }
    pub(super) fn native_cauldron_level_change_allowed(
        &mut self,
        pos: BlockPos,
        from: i32,
        to: i32,
        reason: &'static str,
    ) -> bool {
        self.with_level(|_, level, _| level.allow_cauldron_level_change(pos, from, to, reason))
    }
    /// Level.setBlock(pos, state, UPDATE_ALL) with neighbour/shape updates.
    fn level_set(&mut self, pos: [i32; 3], state: BlockStateId) -> Result<()> {
        self.level_set_with_flags(pos, state, level_flags::UPDATE_ALL)
    }
    /// Level.setBlock with the caller's update flags.
    fn level_set_with_flags(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        flags: i32,
    ) -> Result<()> {
        self.with_level(|b, level, ticks| {
            b.set_block(
                level,
                ticks,
                BlockPos::new(pos[0], pos[1], pos[2]),
                state,
                flags,
            );
        });
        self.process_level_events()
    }
    /// `BlockState.canSurvive(level, pos)` for `state` at `pos` in the level in
    /// place: the rule a placement checks before `level_set` (a sapling on
    /// grass, a torch on a wall), with a mod block's own `native_can_survive`
    /// hook. False for an invalid state, an unloaded or out-of-height
    /// position, and on a client.
    ///
    /// This is the non-closure equivalent of `with_level(|b, level, ticks|
    /// b.can_survive(level, ticks, pos, state))`, for a wasm mod whose
    /// internals view cannot send a closure.
    // A wasm mod's staged internals table calls this; nothing in Horizon does.
    #[allow(dead_code)]
    fn level_can_survive(&mut self, pos: [i32; 3], state: BlockStateId) -> bool {
        if !self.is_logical_server()
            || !self.world.loaded(pos[0], pos[2])
            || !self.world.shape.contains_y(pos[1])
            || self.pack.assets.registry.state(state).is_none()
        {
            return false;
        }
        self.with_level(|b, level, ticks| {
            b.can_survive(level, ticks, BlockPos::new(pos[0], pos[1], pos[2]), state)
        })
    }
    fn attack_block(&mut self, pos: [i32; 3]) -> Result<()> {
        let note = self.with_level(|b, level, ticks| {
            b.attack_block(level, ticks, BlockPos::new(pos[0], pos[1], pos[2]))
        });
        // NoteBlock.attack awards the statistic.
        if note {
            self.award_custom_stat("play_noteblock", 1);
        }
        self.process_level_events()
    }
    /// `DistanceManager`'s tickets of the level in place, from every player in
    /// it (the local player, LAN guests, a server's players; a spectator the
    /// rule skips holds none), its forced chunks and its portal tickets. A game
    /// with neither a server nor a player (the headless fixtures) ticks
    /// everywhere.
    /// A server's terrain in two tiers (terrain_tiers.rs): the columns of its level
    /// that simulation can't reach (no chunk within one of them is `FULL` or better on the
    /// simulation track) pack their block words, a few a tick, and unpack when it can again.
    /// `HORIZON_TERRAIN_TIERS=0` keeps every column as it is.
    fn tier_terrain(&mut self) {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let flags = self
            .serving
            .as_ref()
            .map(integrated::Serving::debug_flags)
            .or_else(|| self.serving_flags.clone());
        let integrated = flags.is_some();
        if !(integrated || self.is_dedicated_server() || self.regions.worker)
            || !*ON.get_or_init(|| std::env::var("HORIZON_TERRAIN_TIERS").as_deref() != Ok("0"))
        {
            return;
        }
        let levels = self.tickets.levels();
        let reach = |x: i32, z: i32| {
            (-1..=1).any(|dz| {
                (-1..=1).any(|dx| {
                    levels.simulation_level(x.saturating_add(dx), z.saturating_add(dz))
                        <= horizon_client::ticket_levels::FULL
                })
            })
        };
        // Splitscreen's players are several windows and a swap reaches one: the sections
        // they hold are left as they are.
        let windows = self.lan.as_ref().map_or(0, |host| {
            host.hub
                .guests
                .iter()
                .filter(|g| g.address == horizon_client::lan::conn::MEMORY_ADDRESS && !g.is_fake())
                .count()
        });
        let split_players = flags
            .as_ref()
            .is_some_and(|flags| flags.has_split_players());
        let swaps = (integrated && windows <= 1 && !split_players)
            .then(|| &*horizon_client::lan::handoff::SWAPS);
        self.terrain_tiers
            .tick(self.ticks, &mut self.world.chunks, reach, swaps);
    }
    fn update_chunk_tickets(&mut self) {
        let rule = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SPECTATORS_GENERATE_CHUNKS);
        let view_distance = self.settings.render_distance.clamp(2, 32);
        let mut viewed = self.viewed_tickets();
        let mut players = Vec::new();
        // Even a skipped spectator must keep the headless tick-everywhere fallback off.
        let mut any_player = self.player.is_some();
        if let Some(host) = &mut self.lan {
            // A region can inherit a guest before its first network visibility sync.
            host.hub.sync_shared_names();
            for guest in host
                .hub
                .guests
                .iter()
                .filter(|g| host.hub.here(g) && !g.is_fake())
            {
                any_player = true;
                // A mod's view centre supplements the player's own ticket.
                let centers = std::iter::once(guest.ticket_chunk()).chain(guest.view_center);
                if host.staff_vanished(guest.uuid) {
                    viewed.extend(centers.map(|center| {
                        horizon_client::ticket_levels::ViewedTicket {
                            center,
                            radius: view_distance + 1,
                            ticking: false,
                        }
                    }));
                } else if game_mode::loads_chunks(rule, guest.spectator()) {
                    players.extend(centers);
                }
            }
            for bot in host.fake_chunk_loaders(&host.hub.config.dimension, rule) {
                any_player = true;
                players.push(bot.at);
            }
        }
        if let Some(p) = &self.player
            && !self.acting_view_only()
            && game_mode::loads_chunks(rule, self.spectator())
        {
            players.push((
                (p.position.x.floor() as i32) >> 4,
                (p.position.z.floor() as i32) >> 4,
            ));
        }
        let sources = (!self.options.execution_role.is_client() || any_player).then(|| {
            let mut forced = Vec::with_capacity(self.streaming.forced.len());
            let mut compact = Vec::with_capacity(self.streaming.compact_forced.len());
            for &c in &self.streaming.forced {
                if let Some(&cf) = self.streaming.compact_forced.get(&c) {
                    if cf.also_vanilla {
                        forced.push(c);
                    }
                    if cf.compact_1x1 {
                        compact.push(horizon_client::ticket_levels::CompactTicket {
                            center: c,
                            radius: 0,
                        });
                    }
                    if cf.compact_3x3 {
                        compact.push(horizon_client::ticket_levels::CompactTicket {
                            center: c,
                            radius: 1,
                        });
                    }
                } else {
                    forced.push(c);
                }
            }
            horizon_client::ticket_levels::Sources {
                players,
                forced,
                compact,
                // Filled from the `PORTAL` tickets by `update`.
                portal: Vec::new(),
                // EnderDragonFight.tick: while a player watches the fight, the arena holds a
                // `DRAGON` ticket of radius 9 at (0, 0), so its island ticks out to 7 chunks
                // whatever the watcher's simulation distance. The fight is where the type has one.
                dragon: (self.dimension_type().has_ender_dragon_fight
                    && self.fight.arena_watched())
                .then_some((0, 0)),
                viewed,
                view_distance,
                // As written: DistanceManager.getPlayerTicketLevel floors the level, not the
                // distance (the integrated server raises its window's option to 2 itself).
                simulation_distance: self.settings.simulation_distance,
            }
        });
        // The levels' changes are kept only for a listener, so that a tick
        // with none looks at no chunk.
        self.tickets.record_changes(
            self.is_logical_server()
                && mod_api::__private::listened(mod_api::HookId::ChunkTicketLevelUpdated),
        );
        // An aliased level's levels are by stored chunk.
        self.tickets.set_alias(self.world.chunks.alias());
        self.tickets.update(sources);
        self.run_chunk_ticket_level_updates();
    }
    /// `ServerLevel.startTickingChunk`: a loaded chunk's saved ticks are
    /// scheduled from the game time at which it becomes a ticking chunk
    /// (block ticking, with its neighbours loaded). Chunks become ticking
    /// between ticks in vanilla: before this tick's clock advanced.
    fn start_ticking_chunks(&mut self) {
        let levels = self.tickets.levels();
        let world = &self.world;
        let started = self
            .tick_chunks
            .start_ticking(|(x, z)| levels.loaded_ticking(x, z) && ticking_chunk(world, x, z));
        let time = self.world.game_time - 1;
        for (x, z) in started {
            let pos = horizon_core::position::ChunkPos::new(x, z);
            self.block_ticks.blocks.unpack_chunk(pos, time);
            self.block_ticks.fluids.unpack_chunk(pos, time);
        }
    }

    /// Copies the moving-piston block entities into the world, where the
    /// collision queries and the renderer read them.
    ///
    /// A client runs this for every block change that ends a piston's move,
    /// so it stays linear in the pistons moving: a clock of a thousand pistons
    /// ends two thousand moves at once.
    fn sync_moving_pistons(&mut self) {
        use horizon_client::fast_hash::FxHashSet;
        let previous = std::mem::take(&mut self.world.moving_pistons);
        let current: Vec<_> = self
            .block_ticks
            .moving_pistons
            .iter()
            .map(|(p, piston)| ([p.x, p.y, p.z], piston.shape_state()))
            .collect();
        // The positions drawn by `current` or `fallback` so far.
        let mut drawn: FxHashSet<[i32; 3]> = current.iter().map(|(p, _)| *p).collect();
        let mut fallback: Vec<_> = previous
            .into_iter()
            .filter(|(pos, _)| !drawn.contains(pos))
            .collect();
        drawn.extend(fallback.iter().map(|(p, _)| *p));
        // A finished piston stays drawn until the chunk mesh shows the block
        // it placed, however many ticks that takes. Pistons share a few
        // sections, so each section is asked once.
        let older = std::mem::take(&mut self.world.moving_piston_fallback);
        let mut pending: FxHashMap<(i32, i32, i32), bool> = FxHashMap::default();
        for (pos, piston) in older {
            if drawn.contains(&pos) {
                continue;
            }
            let Some(section) = self.section_of(pos) else {
                continue;
            };
            if *pending
                .entry(section)
                .or_insert_with(|| self.section_mesh_pending_in(section))
            {
                drawn.insert(pos);
                fallback.push((pos, piston));
            }
        }
        self.world.moving_piston_fallback = fallback;
        self.world.moving_pistons = current;
    }
    /// The food effect of one slice, shared by the server and the predicting client.
    fn eat_cake_slice(food: &mut horizon_world::food::FoodData) {
        food.eat(2, 0.1);
    }

    /// Side effects reported by the behaviour library, in vanilla order.
    fn process_level_events(&mut self) -> Result<()> {
        // Blasts a level write queued go off first, as `LevelRef::explode` sets them off
        // now that the write is done: the blocks they break queue their own level events
        // below. A blast queued by one of these blasts' writes runs after it, in order.
        // One refused here (a stale source, refused settings) explodes nothing.
        // Blasts are popped one at a time from the front, never taken as a detached
        // batch: a blast's writes can reenter this through a nested `level_set`, and
        // a nested drain must still run blasts queued earlier (still in this queue)
        // before one queued during the blast now running.
        while let Some(blast) = self.queued_explosions.pop_front() {
            let _ = self.level_explode(
                blast.level,
                blast.source,
                blast.center,
                blast.radius,
                blast.fire,
                blast.interaction,
                blast.settings,
            );
        }
        let events = std::mem::take(&mut self.level_events);
        self.lan_record_events(&events);
        dispense_fixture::record_events(&events);
        for event in events {
            // Only the client plays an event: the integrated server's `Game` raises the same ones and
            // sends them on, so a mod would hear each twice in single player.
            if let LevelEvent::LevelEvent { id, pos, data, .. } = &event
                && self.options.execution_role.is_client()
                && mod_api::__private::listened(mod_api::HookId::ClientLevelEvent)
            {
                self.native_client_level_event(mod_api::__private::ClientLevelEventCall {
                    event: *id,
                    pos: *pos,
                    data: *data,
                });
            }
            // `ServerLevel.levelEvent` only sends the event: each client plays
            // its sound from `LevelEventHandler.levelEvent`, and every event
            // reached the guests above (`lan_record_events`). What the handler
            // plays here is this `Game`'s own copy, kept out of the capture so
            // the guests don't also get it as a sound packet.
            let shared = match event {
                LevelEvent::LevelEvent { .. } => self.audio.capture.as_ref().map(Vec::len),
                _ => None,
            };
            match event {
                LevelEvent::LevelEvent {
                    id: 2001,
                    pos,
                    data,
                    ..
                } => {
                    // LevelEventHandler: destroy particles and the block's
                    // break sound (none for air).
                    let state = BlockStateId(data as u32);
                    let p = [pos.x, pos.y, pos.z];
                    self.destroy_particles(p, state);
                    self.play_break_sound(p, state);
                }
                LevelEvent::LevelEvent {
                    id: 3006,
                    pos,
                    data,
                    ..
                } => self.sculk_charge_event(pos, data),
                LevelEvent::LevelEvent { id: 3007, pos, .. } => self.shriek_event(pos),
                // LevelEventHandler 1010 and 1011: a jukebox's song starts
                // (`playJukeboxSong`) or stops, and the parrots nearby dance or stop.
                LevelEvent::LevelEvent {
                    id: 1010,
                    pos,
                    data,
                    ..
                } => self.jukebox_song_event([pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent { id: 1011, pos, .. } => {
                    self.jukebox_stop_event([pos.x, pos.y, pos.z])
                }
                // LevelEventHandler 2019 and 2020: the crack on a face of the
                // block being mined, with its hit sound for 2020.
                LevelEvent::LevelEvent {
                    id: id @ (2019 | 2020),
                    pos,
                    data,
                    ..
                } => {
                    let face = horizon_core::geometry::Direction::ALL[data.clamp(0, 5) as usize];
                    self.breaking_block_effects([pos.x, pos.y, pos.z], face.normal(), id == 2020);
                }
                LevelEvent::LevelEvent {
                    id: 3008,
                    pos,
                    data,
                    ..
                } => self.brush_complete_event([pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent { id: 2004, pos, .. } => {
                    self.spawner_burst([pos.x, pos.y, pos.z])
                }
                // LevelEventHandler 1505: the growth particles, then the sound.
                LevelEvent::LevelEvent {
                    id: 1505,
                    pos,
                    data,
                    ..
                } => {
                    self.growth_particles(pos, data);
                    let at = [pos.x, pos.y, pos.z].map(|v| f64::from(v) + 0.5);
                    self.audio
                        .play("minecraft:item.bone_meal.use", Some(at), 1.0, 1.0);
                }
                LevelEvent::LevelEvent {
                    id: 2015,
                    pos,
                    data,
                    ..
                } => self.dragon_egg_particles([pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent {
                    id: 2016,
                    pos,
                    data,
                    ..
                } => self.shulker_teleport_particles([pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent {
                    id: 2017,
                    pos,
                    data,
                    ..
                } => self.consume_teleport_particles([pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent {
                    id: 2018,
                    pos,
                    data,
                    ..
                } => self.enderman_teleport_particles([pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent { id: 2003, pos, .. } => {
                    self.eye_break_particles([pos.x, pos.y, pos.z]);
                }
                LevelEvent::LevelEvent {
                    id: 2013,
                    pos,
                    data,
                    ..
                } => self.smash_dust(pos, data),
                // LevelEventHandler 2002 and 2007: a potion's splash.
                LevelEvent::LevelEvent {
                    id: 2002,
                    pos,
                    data,
                    ..
                } => self.potion_splash_particles(pos, data, false),
                LevelEvent::LevelEvent {
                    id: 2007,
                    pos,
                    data,
                    ..
                } => self.potion_splash_particles(pos, data, true),
                LevelEvent::LevelEvent {
                    id: id @ 3002..=3005,
                    pos,
                    data,
                    ..
                } => self.block_particle_event(id, pos, data),
                LevelEvent::LevelEvent {
                    id: 1500,
                    pos,
                    data,
                    ..
                } => self.composter_fill_event(pos, data == 1),
                // LevelEventHandler 1504: the stalactite's drip particle.
                LevelEvent::LevelEvent { id: 1504, pos, .. } => self.dripstone_drip_particle(pos),
                // LevelEventHandler 2006: the dragon fireball's burst.
                LevelEvent::LevelEvent {
                    id: 2006,
                    pos,
                    data,
                    ..
                } => self.dragon_fireball_burst(pos, data),
                // LevelEventHandler 2009: a wet sponge drying.
                LevelEvent::LevelEvent { id: 2009, pos, .. } => {
                    self.puffs_above_block(pos, horizon_client::particles::ParticleType::Cloud)
                }
                // LevelEventHandler 2011 and 2012: a bee growing a crop, a
                // turtle egg laid.
                LevelEvent::LevelEvent {
                    id: 2011 | 2012,
                    pos,
                    data,
                    ..
                } => self.turtle_egg_particles(pos, data),
                // LevelEventHandler 2014: a straw bed destroyed, with no sound.
                LevelEvent::LevelEvent {
                    id: 2014,
                    pos,
                    data,
                    ..
                } => self.destroy_particles([pos.x, pos.y, pos.z], BlockStateId(data as u32)),
                // EnderDragonFight.spawnNewGateway: an always-visible burst
                // and a sound at the gateway for every nearby player.
                LevelEvent::LevelEvent { id: 3000, pos, .. } => {
                    let at = [
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ];
                    self.particles.add_with(
                        &horizon_client::particles::ParticleOptions::simple(
                            horizon_client::particles::ParticleType::ExplosionEmitter,
                        ),
                        at,
                        [0.0; 3],
                        true,
                        true,
                    );
                    let random = self.particles.level_random();
                    let pitch = (1.0 + (random.next_float() - random.next_float()) * 0.2) * 0.7;
                    self.audio.play_unshared(
                        "minecraft:block.end_gateway.spawn",
                        Some(at),
                        10.0,
                        pitch,
                    );
                }
                // LevelEventHandler 3009: a sniffer egg cracking.
                LevelEvent::LevelEvent { id: 3009, pos, .. } => {
                    self.sniffer_egg_crack_particles(pos)
                }
                LevelEvent::LevelEvent {
                    id: id @ 3011..=3021,
                    pos,
                    data,
                    ..
                } => self.trial_level_event(id, [pos.x, pos.y, pos.z], data),
                // LevelEventHandler 1000-1004, 1018 and 1049-1051 (dispenser,
                // crafter, blaze and wind charge sounds), 2000 and 2010 (smoke
                // shot out of a dispenser's or crafter's front). Horizon's
                // server plays these with `dispenser_event` itself, so they
                // arrive as level events only from another server: kept out
                // of a host's capture, as the guests play the event.
                LevelEvent::LevelEvent {
                    id: id @ (1000 | 1001 | 1002 | 1004 | 1018 | 1049 | 1050 | 1051 | 2000 | 2010),
                    pos,
                    data,
                    ..
                } => {
                    let capture = self.audio.capture.take();
                    self.dispenser_event(id, (pos.x, pos.y, pos.z), data);
                    self.audio.capture = capture;
                }
                // LevelEventHandler 2008: one explosion at the block's centre
                // (the dying dragon's puffs).
                LevelEvent::LevelEvent { id: 2008, pos, .. } => self.particles.add(
                    &horizon_client::particles::ParticleOptions::simple(
                        horizon_client::particles::ParticleType::Explosion,
                    ),
                    [
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ],
                    [0.0; 3],
                ),
                // LevelEvent.SOUND_PORTAL_TRAVEL: LevelEventHandler.levelEvent
                // plays SimpleSoundInstance.forLocalAmbience (ambient, no
                // position). EndPortalBlock.entityInside travels through
                // TeleportTransition.PLAY_PORTAL_SOUND, which sends 1032 to
                // the traveling player. The packet's position is BlockPos.ZERO,
                // so a positional play would not be heard; at None is the
                // relative sound, and it is not captured for other players.
                LevelEvent::LevelEvent { id: 1032, .. } => {
                    let pitch = self.particles.level_random().next_float() * 0.4 + 0.8;
                    self.audio.play_on(
                        horizon_client::sound_engine::AMBIENT,
                        "minecraft:block.portal.travel",
                        None,
                        0.25,
                        pitch,
                    );
                }
                LevelEvent::LevelEvent { id, pos, .. } => {
                    let c = Some([
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ]);
                    let sound = match id {
                        1503 => Some(("minecraft:block.end_portal_frame.fill", 1.0)),
                        1501 => Some(("minecraft:block.lava.extinguish", 0.5)),
                        1009 => Some(("minecraft:block.fire.extinguish", 0.5)),
                        1502 => Some(("minecraft:block.redstone_torch.burnout", 0.5)),
                        1033 => Some(("minecraft:block.chorus_flower.grow", 1.0)),
                        1034 => Some(("minecraft:block.chorus_flower.death", 1.0)),
                        1045 => Some(("minecraft:block.pointed_dripstone.land", 2.0)),
                        1052 => Some(("minecraft:block.sulfur_spike.land", 2.0)),
                        1055 => Some(("minecraft:block.icicle.land", 2.0)),
                        1046 => Some((
                            "minecraft:block.pointed_dripstone.drip_lava_into_cauldron",
                            2.0,
                        )),
                        1047 => Some((
                            "minecraft:block.pointed_dripstone.drip_water_into_cauldron",
                            2.0,
                        )),
                        // A zombie at a wooden and an iron door, and through a wooden one.
                        1019 => Some(("minecraft:entity.zombie.attack_wooden_door", 2.0)),
                        1020 => Some(("minecraft:entity.zombie.attack_iron_door", 2.0)),
                        1021 => Some(("minecraft:entity.zombie.break_wooden_door", 2.0)),
                        1026 => Some(("minecraft:entity.zombie.infect", 2.0)),
                        1027 => Some(("minecraft:entity.zombie_villager.converted", 2.0)),
                        1030 => Some(("minecraft:block.anvil.use", 1.0)),
                        1029 => Some(("minecraft:block.anvil.destroy", 1.0)),
                        1031 => Some(("minecraft:block.anvil.land", 0.3)),
                        1042 => Some(("minecraft:block.grindstone.use", 1.0)),
                        1044 => Some(("minecraft:block.smithing_table.use", 1.0)),
                        // LevelEvent.SOUND_PAGE_TURN (a lectern's page).
                        1043 => Some(("minecraft:item.book.page_turn", 1.0)),
                        // LevelEvent.SOUND_PHANTOM_BITE: a phantom's bite.
                        1039 => Some(("minecraft:entity.phantom.bite", 0.3)),
                        // LevelEvent.SOUND_SPLASH_POTION and its instant twin.
                        1053 | 1054 => Some(("minecraft:entity.splash_potion.break", 1.0)),
                        // A ghast's warning and fireball, the dragon's fireball.
                        1015 => Some(("minecraft:entity.ghast.warn", 10.0)),
                        1016 => Some(("minecraft:entity.ghast.shoot", 10.0)),
                        1017 => Some(("minecraft:entity.ender_dragon.shoot", 10.0)),
                        // The wither breaking blocks and shooting a skull.
                        1022 => Some(("minecraft:entity.wither.break_block", 2.0)),
                        1024 => Some(("minecraft:entity.wither.shoot", 2.0)),
                        1025 => Some(("minecraft:entity.bat.takeoff", 0.05)),
                        1035 => Some(("minecraft:block.brewing_stand.brew", 1.0)),
                        // Zombie to drowned, husk to zombie, skeleton to stray.
                        1040 => Some(("minecraft:entity.zombie.converted_to_drowned", 2.0)),
                        1041 => Some(("minecraft:entity.husk.converted_to_zombie", 2.0)),
                        1048 => Some(("minecraft:entity.skeleton.converted_to_stray", 2.0)),
                        // Zombie to frostbite and back, drowned to zombie.
                        1056 => Some(("minecraft:entity.zombie.converted_to_frostbite", 2.0)),
                        1057 => Some(("minecraft:entity.frostbite.converted_to_zombie", 2.0)),
                        1058 => Some(("minecraft:entity.drowned.converted_to_zombie", 2.0)),
                        // The dragon's growl as its respawn starts.
                        3001 => Some(("minecraft:entity.ender_dragon.growl", 64.0)),
                        _ => None,
                    };
                    if let Some((name, volume)) = sound {
                        let pitch = match id {
                            1009 => {
                                2.6 + (self.world.random.next_float()
                                    - self.world.random.next_float())
                                    * 0.8
                            }
                            // LevelEventHandler draws these from the client
                            // level's random, before 1501's and 1502's smoke.
                            1501 | 1502 => {
                                let r = self.particles.level_random();
                                2.6 + (r.next_float() - r.next_float()) * 0.8
                            }
                            1039 | 1045 | 1046 | 1047 | 1052..=1057 => {
                                // LevelEventHandler draws these from the client
                                // level's random, not the server's.
                                self.particles.level_random().next_float() * 0.1 + 0.9
                            }
                            1029 | 1030 | 1042 | 1043 | 1044 => {
                                self.world.random.next_float() * 0.1 + 0.9
                            }
                            1015 | 1016 | 1017 | 1020 | 1022 | 1024 | 1025 | 1026 | 1027 | 1040
                            | 1041 | 1048 | 1058 => {
                                let r = self.particles.level_random();
                                (r.next_float() - r.next_float()) * 0.2 + 1.0
                            }
                            3001 => 0.8 + self.particles.level_random().next_float() * 0.3,
                            1019 | 1021 => {
                                (self.world.random.next_float() - self.world.random.next_float())
                                    * 0.2
                                    + 1.0
                            }
                            _ => 1.0,
                        };
                        if matches!(
                            id,
                            1015 | 1016
                                | 1017
                                | 1019
                                | 1020
                                | 1021
                                | 1022
                                | 1024
                                | 1025
                                | 1035
                                | 1040
                                | 1041
                                | 1048
                                | 3001
                                | 1026
                                | 1027
                                | 1029
                                | 1030
                                | 1039
                                | 1045
                                | 1052..=1058 | 1501 | 1503
                        ) {
                            // Clients play these sounds from their level events;
                            // capturing it also sends a duplicate sound packet.
                            self.audio.play_unshared(name, c, volume, pitch);
                        } else {
                            self.audio.play(name, c, volume, pitch);
                        }
                    }
                    // LevelEventHandler draws smoke after the sound.
                    match id {
                        1501 => self.puffs_above_block(
                            pos,
                            horizon_client::particles::ParticleType::LargeSmoke,
                        ),
                        1502 => self.torch_burnout_smoke(pos),
                        1503 => self.end_portal_frame_smoke(pos),
                        _ => {}
                    }
                }
                LevelEvent::OperatorSignText { pos } => {
                    let key = (pos.x, pos.y, pos.z);
                    // The sign stays in the world meanwhile: its own lines may read it.
                    if let Some(mut entity) = self.world.block_entities.get(&key).cloned() {
                        self.resolve_loaded_sign([pos.x, pos.y, pos.z], &mut entity);
                        self.world.block_entities.insert(key, entity);
                        self.world.mark_dirty((pos.x >> 4, pos.z >> 4));
                    }
                }
                LevelEvent::ContainerLootTable { pos, tag } => {
                    let key = (pos.x, pos.y, pos.z);
                    if let Some(mut entity) = self.world.block_entities.remove(&key) {
                        self.take_loot_table(key, &tag, &mut entity);
                        self.world.block_entities.insert(key, entity);
                        self.world.mark_dirty((pos.x >> 4, pos.z >> 4));
                    }
                }
                // A prime the mods refused is silent: no fuse sound, no game event.
                LevelEvent::Sound { pos, ref sound, .. }
                    if self.tnt_refused == Some(pos)
                        && &**sound == "minecraft:entity.tnt.primed" => {}
                LevelEvent::GameEvent {
                    pos,
                    event: "minecraft:prime_fuse",
                    ..
                } if self.tnt_refused == Some(pos) => self.tnt_refused = None,
                LevelEvent::Sound {
                    pos,
                    sound,
                    volume,
                    pitch,
                } => {
                    let c = [
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ];
                    let name = if sound.contains(':') {
                        sound.to_string()
                    } else {
                        format!("minecraft:{sound}")
                    };
                    self.audio.play(&name, Some(c), volume, pitch);
                }
                // Handled as the behaviour emits it (GameLevel::emit).
                LevelEvent::DropResources { pos, state } => {
                    self.with_level(|_, level, _| level.drop_resources_now(pos, state));
                }
                LevelEvent::FallingBlock {
                    pos,
                    state,
                    hurt_per_distance,
                } => {
                    let data = self.res.behaviours().data(state);
                    let mut damage = horizon_client::falling_block::Damage::falling(
                        data.is(horizon_world::level::classes::Class::Anvil),
                        data.is(horizon_world::level::classes::Class::Brushable),
                    );
                    if let Some(per_distance) = hurt_per_distance {
                        damage.hurt_entities = true;
                        damage.per_distance = per_distance;
                    }
                    let p = Vec3::new(
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y),
                        f64::from(pos.z) + 0.5,
                    );
                    self.add_falling_block(state, pos, p, Vec3::ZERO, damage, true);
                }
                LevelEvent::Player { pos, effect, .. } => match effect {
                    PlayerEffect::OpenMenu => self.open_block_effect_menu([pos.x, pos.y, pos.z]),
                    PlayerEffect::Sleep if self.beds_destroy_on_use([pos.x, pos.y, pos.z]) => {
                        self.destroy_bed_on_use([pos.x, pos.y, pos.z])?
                    }
                    PlayerEffect::Sleep => self.try_sleep([pos.x, pos.y, pos.z]),
                    PlayerEffect::GiveItem(item) => {
                        if let Some(rest) = self.add_stack_to_inventory(ItemStack::new_arc(item, 1))
                        {
                            self.pop_resource([pos.x, pos.y, pos.z], rest);
                        }
                    }
                    // Popped as the behaviour emits it (GameLevel::emit).
                    PlayerEffect::DropItem(_) => {}
                    PlayerEffect::EatCake => {
                        self.award_custom_stat("eat_cake_slice", 1);
                        if let Some(player) = self.player.as_mut() {
                            Self::eat_cake_slice(&mut player.health.food);
                        }
                    }
                    PlayerEffect::RespawnAnchor => {
                        self.respawn_anchor_used([pos.x, pos.y, pos.z])?
                    }
                    PlayerEffect::InteractLoot(_) => {}
                },
                LevelEvent::PrimeTnt { pos, rot } => self.prime_tnt_event(pos, rot),
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "feature_block_entity",
                } => {
                    let key = (pos.x, pos.y, pos.z);
                    // A later edit may have removed the entity before this event drained.
                    if self.world.block_entities.contains_key(&key)
                        && self
                            .res
                            .facts()
                            .get(self.world.block(pos.x, pos.y, pos.z))
                            .name
                            == self.res.facts().get(state).name
                    {
                        self.update_spawner_display(key);
                        self.block_entity_updated(key);
                        self.container_changed(key);
                    }
                }
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "dispense",
                } => self.dispense_from(pos, state)?,
                LevelEvent::BlockEvent {
                    pos, kind: "golem", ..
                } => self.check_golem_spawn([pos.x, pos.y, pos.z])?,
                LevelEvent::BlockEvent {
                    pos,
                    kind: "wither",
                    ..
                } => self.check_wither_spawn([pos.x, pos.y, pos.z])?,
                LevelEvent::BlockEvent {
                    pos,
                    kind: "command_block",
                    ..
                } => self.command_block_tick(pos),
                LevelEvent::BlockEvent {
                    pos,
                    kind: "structure_block",
                    ..
                } => self.structure_block_neighbor_changed((pos.x, pos.y, pos.z)),
                LevelEvent::BlockEvent {
                    pos,
                    kind: "test_block",
                    ..
                } => self.test_block_neighbor_changed((pos.x, pos.y, pos.z)),
                LevelEvent::BlockEvent {
                    pos,
                    kind: "test_block_tick",
                    ..
                } => self.reset_test_block((pos.x, pos.y, pos.z)),
                LevelEvent::BlockEvent {
                    pos,
                    kind: "brushable",
                    ..
                } => self.brushable_tick([pos.x, pos.y, pos.z]),
                LevelEvent::BlockEvent {
                    pos, kind: "hatch", ..
                } => {
                    // FrogspawnBlock.hatchFrogspawn: 2-5 tadpoles.
                    let at = [
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ];
                    self.audio
                        .play("minecraft:block.frogspawn.hatch", Some(at), 1.0, 1.0);
                    let count = 2 + self.world.random.next_int_bound(4).unwrap_or(0);
                    for _ in 0..count {
                        // getRandomTadpolePositionOffset: 0.2..0.8 inside the block.
                        let r = &mut self.world.random;
                        let off = |r: &mut horizon_core::random::LegacyRandom| {
                            f64::from(r.next_float()) * 0.6 + 0.2
                        };
                        let (dx, dz) = (off(r), off(r));
                        let spawn = [
                            f64::from(pos.x) + dx,
                            f64::from(pos.y) - 0.5,
                            f64::from(pos.z) + dz,
                        ];
                        let _ = self.spawn_mob(
                            "minecraft:tadpole",
                            spawn,
                            true,
                            creatures::SpawnSite::Plain,
                        );
                    }
                }
                LevelEvent::BlockEvent {
                    pos,
                    kind: "hatch_sniffer",
                    ..
                } => self.hatch_sniffer([pos.x, pos.y, pos.z]),
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "hatch_turtles",
                } => self.hatch_turtles([pos.x, pos.y, pos.z], state),
                LevelEvent::BlockEvent {
                    pos,
                    kind: "portal_spawn",
                    ..
                } => self.portal_spawn([pos.x, pos.y, pos.z]),
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "spawn_ghastling",
                } => self.spawn_ghastling([pos.x, pos.y, pos.z], state),
                LevelEvent::GameEvent {
                    pos,
                    event,
                    state,
                    sourceless,
                } => self.sculk_level_event(pos, event, state, sourceless),
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "shrieker_respond",
                } => self.shrieker_block_event(pos, state),
                LevelEvent::BlockEntityEvent {
                    pos,
                    a,
                    b,
                    run_local: true,
                    ..
                } => self.block_entity_event([pos.x, pos.y, pos.z], a, b),
                // NoteBlock.triggerEvent: a NOTE particle above, coloured by
                // the note (`note / 24.0` in the x speed).
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "note_particle",
                } => self.note_particle(pos, state),
                // EyeblossomBlock.Type.spawnTransformParticle.
                LevelEvent::TrailParticle {
                    pos,
                    target,
                    color,
                    duration,
                } => self.trail_particle(pos, target, color, duration),
                // NoteBlock.getCustomSoundId: the skull above's note block sound,
                // played at volume 3 (vanilla's pitch for a head is 1).
                LevelEvent::BlockEvent {
                    pos,
                    kind: "note_custom_sound",
                    ..
                } => {
                    if let Some(BlockEntity::Skull(skull)) =
                        self.world.block_entities.get(&(pos.x, pos.y + 1, pos.z))
                        && let Some(sound) = skull.note_block_sound.as_deref()
                    {
                        let at = [
                            f64::from(pos.x) + 0.5,
                            f64::from(pos.y) + 0.5,
                            f64::from(pos.z) + 0.5,
                        ];
                        // NoteBlock: a custom-head sound still plays on
                        // SoundSource.RECORDS whatever its sound id is.
                        let records = horizon_client::settings::SOUND_SOURCES
                            .iter()
                            .position(|n| *n == "record")
                            .unwrap_or(0);
                        self.audio.play_on(records, sound, Some(at), 3.0, 1.0);
                    }
                }
                // `level.addParticle`: only the local player's own click draws it.
                LevelEvent::BlockEvent {
                    kind: "candle_smoke",
                    ..
                } if self.lan_acting.is_some() => {}
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "candle_smoke",
                } => self.candle_smoke([pos.x, pos.y, pos.z], state),
                // The block at `pos` has just replaced `state`: Block.pushEntitiesUp.
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "push_entities_up",
                } => self.push_entities_up(pos, state),
                LevelEvent::GrowTree { .. }
                | LevelEvent::PlaceFeature { .. }
                | LevelEvent::BlockEntityEvent {
                    run_local: false, ..
                }
                | LevelEvent::BlockEvent { .. } => {}
            }
            if let (Some(len), Some(capture)) = (shared, self.audio.capture.as_mut()) {
                capture.truncate(len);
            }
        }
        Ok(())
    }
    /// Menus opened by PlayerEffect::OpenMenu.
    fn open_block_effect_menu(&mut self, pos: [i32; 3]) {
        if self.fake_blocks(mod_api::FakeEffect::Menu) {
            return;
        }
        let name = self
            .res
            .facts()
            .get(self.world.block(pos[0], pos[1], pos[2]))
            .name
            .clone();
        let key = (pos[0], pos[1], pos[2]);
        if self.chest_menu_blocked(key, &name) {
            // The use still succeeds, but no menu, stat or piglin anger.
            return;
        }
        // `ShulkerBoxBlock.useWithoutItem` asks for the lid's room before
        // `openMenu`, so a box that cannot open never reaches the lock.
        let shulker_block = self.world.block(pos[0], pos[1], pos[2]);
        if storage::is_shulker_box(self.res.behaviours(), shulker_block)
            && !self.shulker_can_open(pos)
        {
            return;
        }
        // `BaseContainerBlockEntity.createMenu`: a lock the opener cannot
        // unlock refuses the menu with vanilla's action bar and sound. The
        // block's `useWithoutItem` goes on regardless of what `openMenu`
        // returned: it awards the open stat and angers the piglins that see it.
        match self.refuse_locked_container(key, &name) {
            None => {}
            Some(storage::ContainerRefusal::CarrierFence) => return,
            Some(storage::ContainerRefusal::Locked) => {
                if let Some(stat) = storage::open_stat(&name).or_else(|| {
                    stations::station_open_stat(
                        &name,
                        self.res
                            .behaviours()
                            .is_anvil(self.world.block(key.0, key.1, key.2)),
                    )
                }) {
                    self.award_custom_stat(stat, 1);
                }
                if self.guarded_by_piglins(&name) {
                    self.anger_piglins(true);
                }
                return;
            }
        }
        if &*name == "minecraft:lectern" {
            self.open_lectern(pos, true);
            return;
        }
        if horizon_client::command_block::Mode::of_block(&name).is_some() {
            self.open_command_block(key);
            return;
        }
        // The game master blocks' screens open on the player's own client
        // (`TestInstanceBlock.useWithoutItem`: `level.isClientSide()` ->
        // `player.openTestInstanceBlock(be)`, and the structure, jigsaw and
        // test blocks likewise); the server has nothing to open. A remote
        // client already opened it by prediction, and a LAN guest's client
        // opens its own, so only the integrated local player opens here.
        if matches!(
            &*name,
            "minecraft:structure_block"
                | "minecraft:jigsaw"
                | "minecraft:test_block"
                | "minecraft:test_instance_block"
        ) {
            if self.remote.is_none() && self.lan_acting.is_none() {
                self.open_block_editor_if_editable(key);
            }
            return;
        }
        // SignBlock.useWithoutItem: the text editor, not a container.
        let block = self.world.block(pos[0], pos[1], pos[2]);
        if self.res.facts().get(block).sign_form().is_some() {
            self.use_sign_empty_hand(pos);
            return;
        }
        if &*name == "minecraft:crafting_table" {
            self.use_table_grid(pos);
        } else if &*name == "minecraft:ender_chest" {
            self.open_ender_chest(key);
            // EnderChestBlock.useWithoutItem
            self.award_custom_stat("open_enderchest", 1);
            self.anger_piglins(true);
            if self.container_opener_event(key, true) {
                self.container_edge(key, true, None);
            }
            if self.container != Some(key) {
                return;
            }
        } else if matches!(&*name, "minecraft:beacon" | "minecraft:enchanting_table")
            && self.open_station(pos, &name, true)
        {
            // Station menus whose block has a block entity, not a container.
            self.world.block_entities.get_or_insert_with(key, || {
                BlockEntity::for_block(&name).unwrap_or(BlockEntity::Chest(Vec::new()))
            });
        } else if let Some(entity) = BlockEntity::for_block(&name) {
            self.world.block_entities.get_or_insert_with(key, || entity);
            horizon_client::spans::time("open_loot", || self.unpack_opened_loot(key, &name));
            let centre = [
                f64::from(key.0) + 0.5,
                f64::from(key.1) + 0.5,
                f64::from(key.2) + 0.5,
            ];
            horizon_client::spans::time("open_maps", || {
                self.resolve_container_maps(key, centre);
            });
            self.container = Some(key);
            self.open_container_slots = Some((key, self.open_container_size()));
            if self.container_opener_event(key, true) {
                if self.mod_menu_at(key).is_none() {
                    self.container_edge(key, true, None);
                } else {
                    self.container_edge_sound(key, true);
                }
            }
            if let Some(stat) = storage::open_stat(&name) {
                self.award_custom_stat(stat, 1);
            }
            // Opening a piglin-guarded container angers the piglins who see it.
            if self.guarded_by_piglins(&name) {
                self.anger_piglins(true);
            }
            // A game-event listener can remove this container synchronously.
            // Don't put its inventory back over the screen left by removal.
            if self.container != Some(key) {
                return;
            }
        } else if self.open_mod_menu(key) {
            horizon_client::spans::time("open_loot", || self.unpack_opened_loot(key, &name));
            self.container = Some(key);
            if self.container_opener_event(key, true) {
                self.container_edge_sound(key, true);
            }
        } else if self.open_station(pos, &name, true) {
            // Workstation menus: game/blocks/stations.rs.
        } else {
            self.message = Some((
                format!(
                    "{} is not available yet",
                    name.trim_start_matches("minecraft:").replace('_', " ")
                ),
                Instant::now(),
            ));
            return;
        }
        // Guest hand-offs count only after the menu is installed.
        if self.container == Some(key) && self.lan_acting.is_none() && !self.spectator() {
            self.mod_container_opener_changed(key, true, Some(horizon_client::mobs::Who::Player));
            if self.container != Some(key) {
                return;
            }
        }
        self.set_screen(Screen::Inventory);
        self.capture(false);
        self.right = false;
    }
    /// `DecoratedPotBlock.playerWillDestroy`: a pot mined with an item in
    /// `breaks_decorated_pots`, unless an enchantment prevents shattering, is
    /// cracked first (flags 260), so it shatters into its sherds.
    fn crack_mined_pot(&mut self, pos: [i32; 3], state: BlockStateId) -> BlockStateId {
        let registry = &self.pack.assets.registry;
        let Some(mut pot) = registry
            .state(state)
            .filter(|s| s.name == "minecraft:decorated_pot")
            .cloned()
        else {
            return state;
        };
        let Some(held) = self.held() else {
            return state;
        };
        let breaks = self
            .res
            .items()
            .item_tags
            .get("minecraft:breaks_decorated_pots")
            .is_some_and(|t| t.contains(&*held.item));
        let enchantments = &self.stations().enchantments;
        // `EnchantmentHelper.hasTag`.
        let kept = held
            .all_enchantments()
            .iter()
            .any(|(e, _)| enchantments.in_tag("minecraft:prevents_decorated_pot_shattering", e));
        if !breaks || kept {
            return state;
        }
        pot.properties.insert("cracked".into(), "true".into());
        let Ok(cracked) = registry.resolve(&pot) else {
            return state;
        };
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        self.with_level(|b, level, ticks| b.set_block(level, ticks, at, cracked, 260));
        cracked
    }
    /// The checks and `break_block` hook of `ServerPlayerGameMode.destroyBlock`
    /// (`CommonHooks.fireBlockBreak`): `Ok(Some((state, exp_to_drop)))` when the break may
    /// proceed, `Ok(None)` when a check or a `break_block` listener refused it. A real break
    /// (`real_break`) takes a held debug stick's click and prepares part break experience; a veto
    /// ask answers the same refusal without selecting a property on the held stack, firing
    /// `exp_drop`, or advancing the level RNG.
    pub(in crate::game) fn break_block_allowed(
        &mut self,
        pos: [i32; 3],
        real_break: bool,
    ) -> Result<Option<(horizon_world::registry::BlockStateId, Option<u32>)>> {
        // DebugStickItem.canDestroyBlock: a left click selects a property and
        // never destroys the block.
        if !self.debug_stick_can_destroy(pos, real_break)? {
            return Ok(None);
        }
        // ServerPlayerGameMode.destroyBlock.
        if self.block_action_restricted(pos) {
            return Ok(None);
        }
        if !self
            .res
            .items()
            .can_destroy_block(self.held(), self.creative)
        {
            return Ok(None);
        }
        // ServerPlayerGameMode.destroyBlock (and MultiPlayerGameMode.destroyBlock
        // on the client): a GameMasterBlock stays when the player cannot use
        // game master blocks (Player.canUseGameMasterBlocks).
        let state = self.world.block(pos[0], pos[1], pos[2]);
        if !self.can_use_game_master_blocks()
            && is_game_master_block(&self.res.facts().get(state).name)
        {
            return Ok(None);
        }
        // Native mods, once the game allowed the break: a canceled one keeps
        // the block, and a guest's acknowledgement puts it back in its world.
        let mut canceled = false;
        let mut exp_to_drop = None;
        if real_break {
            self.native_break_block(pos, state, &mut canceled, &mut exp_to_drop);
        } else {
            self.native_break_block_veto(pos, state, &mut canceled);
        }
        if canceled {
            return Ok(None);
        }
        Ok(Some((state, exp_to_drop)))
    }
    fn break_block_as_player(&mut self, pos: [i32; 3]) -> Result<bool> {
        let Some((state, exp_to_drop)) = self.break_block_allowed(pos, true)? else {
            return Ok(false);
        };
        let broken = state;
        let facts = self.res.facts().get(state).clone();
        let held = self.held().cloned();
        let key = (pos[0], pos[1], pos[2]);
        // `ShulkerBoxBlock.getDrops` unpacks a loot-table box with the
        // breaking player (`RandomizableContainer.unpackLootTable`): luck,
        // this-entity and the generate-loot trigger. Other containers
        // unpack playerless on break, and a creative break never drops.
        let loot_player = (!self.creative && storage::is_shulker_box_name(&facts.name))
            .then(|| self.breaking_player())
            .flatten();
        self.unpack_loot(container_loot::LootTarget::Block(key), loot_player);
        let loot_entity = if self.creative {
            None
        } else {
            self.loot_block_entity(pos, &facts.name)
        };
        // `BlockEntity.collectImplicitComponents`, asked while the block entity still stands.
        let implicit = loot_entity
            .as_ref()
            .and_then(|_| self.mod_entity_components(pos));
        let live = self.live_block_entity(key, &facts.name);
        if let Some((entity, _)) = &live {
            self.pending
                .record_from(&self.world, pos, entity, &facts.name);
        } else if let Some(tag) = spill::saved_entity(&self.world, pos) {
            self.pending.record_saved(pos, &tag);
        }
        let hive = match self.world.block_entities.get(&key) {
            Some(BlockEntity::Beehive(h)) => self.hive_state(pos).map(|s| ((**h).clone(), s)),
            _ => None,
        };
        let filled_hive = hive
            .as_ref()
            .is_some_and(|(h, (honey, _))| !h.bees.is_empty() || honey.is_some_and(|l| l > 0));
        let creative = self.creative;
        // `DoublePlantBlock.playerWillDestroy` drops before the removal, while
        // its loot table still finds the other half; its `playerDestroy` drops
        // nothing more.
        let double_plant = !creative
            && self
                .res
                .behaviours()
                .data(state)
                .is(horizon_world::level::classes::Class::DoublePlant);
        let plant_drops =
            double_plant.then(|| self.block_loot_at(pos, state, held.as_ref(), None, None));
        // The block's parts first, then playerWillDestroy and Level.removeBlock.
        let (removed, state, harvest) =
            self.player_destroy_block_removal(pos, state, &facts, held.as_ref(), filled_hive);
        if !creative {
            // The stack as the removal left it: a listener may have swapped it.
            let held = self.held().cloned();
            // `ServerPlayerGameMode.destroyBlock` calls `mineBlock` for a block already
            // gone too, also when a `break_block` listener took it. A block a mod's part
            // kept is still there.
            let there = self.world.block(pos[0], pos[1], pos[2]);
            let gone = matches!(
                &*self.res.facts().get(there).name,
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            );
            if removed || gone {
                self.mine_block_with_held(&facts.name, facts.hardness);
            }
            if removed && harvest {
                // Block.playerDestroy: the mined statistic, the exhaustion and the drops.
                self.award_stat("mined", &facts.name, 1);
                if let Some(p) = self.player.as_mut() {
                    p.cause_food_exhaustion(0.005);
                }
                let stacks = plant_drops.unwrap_or_else(|| {
                    self.block_loot_at(pos, state, held.as_ref(), loot_entity, implicit)
                });
                let silk = held
                    .as_ref()
                    .is_some_and(|h| h.enchantment_level("minecraft:silk_touch") > 0);
                // `BeehiveBlock.playerDestroy`: `EnchantmentHelper.hasTag`
                // for `#prevents_bee_spawns_when_mining`, which a data pack
                // may add enchantments to beyond silk touch.
                let prevent_bee_spawns = held.as_ref().is_some_and(|h| {
                    self.stations()
                        .enchantments
                        .has_tag(h, "minecraft:prevents_bee_spawns_when_mining")
                });
                // Block.dropResources: the item entities, then spawnAfterBreak's
                // experience, with the mods' say between the two.
                let breaker = Some(self.native_acting_id());
                let dropped = self.player_block_dropped(
                    (pos, state),
                    (breaker, held.as_ref(), live),
                    (stacks, exp_to_drop),
                );
                let canceled = dropped.canceled;
                if let Some(kept) = self.break_collect.as_mut() {
                    kept.extend(dropped.items.into_iter().map(|item| item.stack));
                    if dropped.experience > 0 {
                        self.spawn_orbs(pos.map(|v| f64::from(v) + 0.5), dropped.experience);
                    }
                } else {
                    self.spawn_block_drops(pos, dropped);
                }
                // BeehiveBlock.playerDestroy: a preventing enchantment keeps
                // the bees in, so the trigger counts them; otherwise they
                // are out already.
                if let Some((hive, (honey, facing))) = hive {
                    let bees = if prevent_bee_spawns {
                        hive.bees.len() as i64
                    } else {
                        0
                    };
                    if !prevent_bee_spawns {
                        self.hive_broken_by_player(pos, hive, honey, facing);
                    }
                    self.trigger_bee_nest_destroyed(broken, held.as_ref(), bees);
                }
                // InfestedBlock.spawnAfterBreak: its silverfish comes out unless the
                // tool has silk touch (#prevents_infested_spawns) or blocks don't drop.
                if facts.name.starts_with("minecraft:infested_")
                    && !silk
                    && !canceled
                    && self
                        .ui
                        .rules
                        .bool_at(horizon_client::gamerules::vanilla::BLOCK_DROPS)
                {
                    let at = [
                        f64::from(pos[0]) + 0.5,
                        f64::from(pos[1]),
                        f64::from(pos[2]) + 0.5,
                    ];
                    if let Some(id) = self.spawn_mob(
                        "minecraft:silverfish",
                        at,
                        false,
                        creatures::SpawnSite::Plain,
                    ) {
                        self.mob_poof(id);
                    }
                }
                // TurtleEggBlock.playerDestroy: after the drops, one egg of a
                // mined stack is taken and the rest stay.
                horizon_threads::work::clear_work();
                self.with_level(|b, level, ticks| {
                    b.turtle_egg_destroyed_by_player(
                        level,
                        ticks,
                        BlockPos::new(pos[0], pos[1], pos[2]),
                        broken,
                    );
                });
            }
            // IceBlock.playerDestroy: the ice melts back into water (the
            // #prevents_ice_melting tool tag holds only silk touch).
            let prevents_melting = held
                .as_ref()
                .is_some_and(|h| h.enchantment_level("minecraft:silk_touch") > 0);
            if removed {
                horizon_threads::work::clear_work();
                self.with_level(|b, level, ticks| {
                    b.ice_destroyed_by_player(
                        level,
                        ticks,
                        BlockPos::new(pos[0], pos[1], pos[2]),
                        broken,
                        prevents_melting,
                    );
                });
            }
        }
        // A mod's box that no drop carried (a wrong tool, a box whose item places
        // no shulker box) spills its contents. A creative break's box item has
        // them already (`drop_creative_shulker`).
        if removed && !(creative && spill::places_shulker_box(self.res.items(), &facts.item)) {
            for stack in self.pending.take_leftover(pos, &facts.name) {
                match self.break_collect.as_mut() {
                    Some(kept) => kept.push(stack),
                    None => self.pop_resource(pos, stack),
                }
            }
        }
        self.pending.clear(pos);
        self.process_level_events()?;
        Ok(removed)
    }
    /// The `ItemStack.interactLivingEntity` fallback in `Player.interactOn`,
    /// currently for native Mob entries after the entity's own action passed.
    fn item_interact_mob(&mut self, target: Option<InteractTarget>) -> bool {
        if self.spectator() || !mod_api::__private::has_part_hook(mod_api::HookId::ItemInteractMob)
        {
            return false;
        }
        let Some(index) = self.mob_interaction_target(target) else {
            return false;
        };
        let mob = &self.mobs[index];
        if mob.removed || !mob.alive() {
            return false;
        }
        let (entity, kind) = (
            mob.id as i32,
            horizon_client::command::args::normalize(&mob.kind.id),
        );
        let Some(stack) = self.held().filter(|stack| stack.count > 0).cloned() else {
            return false;
        };
        let mut result = None;
        self.native_item_interact_mob(self.hand, entity, &kind, &stack, &mut result);
        result.is_some_and(|answer| self.interaction_consumed(answer))
    }
    /// `ItemStack.applyAfterUseComponentSideEffects`: a used stack with a
    /// `use_cooldown` component starts its entry (`UseCooldown.apply`). A
    /// server's guest also gets `ClientboundCooldownPacket`
    /// (`ServerItemCooldowns.onCooldownStarted`), queued for their turn's end.
    pub(super) fn apply_use_cooldown(&mut self, stack: &ItemStack) {
        let default = self
            .res
            .items()
            .get(&stack.item)
            .and_then(|i| i.use_cooldown.clone());
        let Some(component) = horizon_client::cooldowns::component(stack, default.as_ref()) else {
            return;
        };
        let group = horizon_client::cooldowns::group(stack, default.as_ref());
        let mut cancel = false;
        if let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone()) {
            self.native_player_item_cooldown(
                player,
                &name,
                &stack.item,
                component.ticks(),
                &mut cancel,
            );
        }
        if !cancel {
            self.add_cooldown(group, component.ticks());
        } else if self.lan_acting.is_some() {
            // The guest's client started the cooldown itself; 0 ends it there.
            self.guest_cooldowns.push((group, 0));
        }
    }
    /// `ItemCooldowns.addCooldown` (a guest also gets the packet).
    pub(super) fn add_cooldown(&mut self, group: Arc<str>, ticks: i32) {
        self.cooldowns.add(Arc::clone(&group), ticks);
        if self.lan_acting.is_some() {
            self.guest_cooldowns.push((group, ticks));
        }
    }
    fn tick_mining(&mut self) -> Result<()> {
        if self.destroy_delay > 0 {
            self.destroy_delay -= 1;
        }
        if !self.left || self.screen != Screen::Playing || self.dialog_open() {
            self.mining = None;
            return Ok(());
        }
        let Some(hit) = self.pick() else {
            self.mining = None;
            return Ok(());
        };
        // Local-only guards: guests check restrictions on START/destroyBlock, not on tick.
        if self.lan_acting.is_none()
            && (self.block_action_restricted(hit.pos)
                || !self
                    .res
                    .items()
                    .can_destroy_block(self.held(), self.creative))
        {
            self.mining = None;
            return Ok(());
        }
        if self.creative && self.lan_acting.is_none() {
            if self.destroy_delay == 0 {
                self.break_block(hit.pos)?;
                self.destroy_delay = 5;
            }
            return Ok(());
        }
        if self.destroy_delay > 0 {
            return Ok(());
        }
        if self.mining.as_ref().is_none_or(|m| m.pos != hit.pos) {
            self.attack_block(hit.pos)?;
            self.mining = Some(Mining {
                pos: hit.pos,
                progress: 0.0,
                per_tick: 0.0,
                ticks: 0,
            });
        }
        let state = self.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
        // An unbreakable block counts its destroy ticks without a swing, unless a
        // block part answers its dig: the answer replaces the whole rule, hardness
        // included, so an answered dig there runs the normal path below.
        let answered = if self.res.facts().get(state).hardness < 0.0 {
            self.destroy_progress_answered(hit.pos)
        } else {
            None
        };
        if self.res.facts().get(state).hardness < 0.0 && answered.is_none() {
            // The server still counts its destroy ticks on an unbreakable block.
            let m = self.mining.as_mut().ok_or("mining")?;
            m.per_tick = 0.0;
            m.ticks += 1;
            let (pos, ticks) = (m.pos, m.ticks);
            self.destroy_progress_event(pos, hit.face, ticks);
            return Ok(());
        }
        let progress = match answered {
            Some(progress) => progress,
            None => self.destroy_progress(hit.pos),
        };
        self.swing_arm();
        let m = self.mining.as_mut().ok_or("mining")?;
        m.per_tick = progress;
        m.progress += progress;
        m.ticks += 1;
        // An instant break at START sends no destroy events.
        if m.progress < 1.0 || m.ticks > 1 {
            let (pos, ticks) = (m.pos, m.ticks);
            self.destroy_progress_event(pos, hit.face, ticks);
        }
        let m = self.mining.as_mut().ok_or("mining")?;
        // ServerPlayerGameMode breaks a player's block at once only when it is instant (START's
        // insta-mine); otherwise it waits for the client's STOP_DESTROY_BLOCK
        // (`guest_stop_digging`), never breaking it on its own count. Breaking it here would
        // take the block from under the player's crack before the player's client predicts the
        // break, so it gets neither particles nor sound.
        if m.progress >= 1.0 && (self.lan_acting.is_none() || m.ticks == 1) {
            let pos = m.pos;
            self.mining = None;
            self.break_block(pos)?;
            self.destroy_delay = 5;
        }
        Ok(())
    }
    /// A column whose surface is a full solid, non-fluid, non-leaf block open to the sky.
    fn land_column(&self, x: i32, z: i32) -> Option<i32> {
        if self.dim == Dim::Nether {
            // Below the bedrock ceiling: a solid floor with two air blocks above.
            for y in (32..120).rev() {
                let floor = self.res.facts().get(self.world.block(x, y - 1, z));
                if floor.full_collision
                    && floor.fluid == Fluid::None
                    && self.res.facts().is_air(self.world.block(x, y, z))
                    && self.res.facts().is_air(self.world.block(x, y + 1, z))
                {
                    return Some(y);
                }
            }
            return None;
        }
        let mut y = self.world.top_y() - 1;
        while y > self.world.bottom_y() {
            let s = self.world.block(x, y, z);
            if !self.res.facts().is_air(s) {
                let f = self.res.facts().get(s);
                let ok = f.full_collision
                    && f.fluid == Fluid::None
                    && !f.name.contains("leaves")
                    && f.hardness >= 0.0;
                return ok.then_some(y + 1);
            }
            y -= 1;
        }
        None
    }
    /// Landing rules (farmland trampling, turtle eggs) wrote or removed the block
    /// raw: finish `Level.setBlock`'s neighbour updates, so a crop on trampled
    /// farmland breaks. The local player's and every server player's landings.
    /// The level events they send go out too: a turtle egg's break particles
    /// and sound (`decreaseEggs`' 2001, `Level.destroyBlock`'s for the last).
    ///
    /// A mod hears the change first (`native_entity_change_block_pre`, Bukkit's
    /// `EntityChangeBlockEvent`): cancelling puts the block back and skips the
    /// updates and the events, so nothing the change would have caused happens -
    /// the crop on trampled farmland stays, because breaking it is the
    /// neighbour update below and not a write of its own.
    ///
    /// The game event the rule posts comes back for the caller to post with the
    /// landing player in place (`post_landing_vibration`).
    fn landing_block_updates(
        &mut self,
        player: Option<u128>,
        event: &horizon_client::landing::FallEvent,
    ) -> Option<LandingVibration> {
        use horizon_client::landing::FallEvent;
        use horizon_world::block_landing::LandingEvent;
        let mut vibration = None;
        if let FallEvent::BrittleIceStep { position } = *event {
            if let Err(error) = self.brittle_ice_step(position) {
                log::warn!("Horizon: brittle ice step: {error}");
            }
            return None;
        }
        // The block the landing changed, what it replaced, and what it became.
        let (position, from, to, flags) = match *event {
            FallEvent::Write {
                position,
                from,
                state,
                flags,
            } => (position, from, state, flags as i32),
            FallEvent::Destroy {
                position, state, ..
            } => {
                // `Level.destroyBlock`: BLOCK_DESTROY with no source, after the
                // write (`TurtleEggBlock.decreaseEggs`' last egg).
                vibration = Some(LandingVibration {
                    event: "minecraft:block_destroy",
                    position,
                    state,
                    from_entity: false,
                });
                (position, state, self.air_state(), level_flags::UPDATE_ALL)
            }
            // `FarmlandBlock.turnToBaseBlock`'s BLOCK_CHANGE from the entity that
            // trampled it, and `TurtleEggBlock.decreaseEggs`' BLOCK_DESTROY
            // (`Context.of(state)`, no source): the write is already applied.
            FallEvent::BlockEvent {
                kind,
                position,
                state,
                with_entity,
            } => {
                // A cancelled change put the block back: nothing happened.
                let current = self.world.block(position.x, position.y, position.z);
                let cancelled = match kind {
                    LandingEvent::BlockChange => current != state,
                    LandingEvent::BlockDestroy => current == state,
                };
                if cancelled {
                    return None;
                }
                return Some(LandingVibration {
                    event: match kind {
                        LandingEvent::BlockChange => "minecraft:block_change",
                        LandingEvent::BlockDestroy => "minecraft:block_destroy",
                    },
                    position,
                    state,
                    from_entity: matches!(kind, LandingEvent::BlockChange) && with_entity,
                });
            }
            FallEvent::LevelEvent {
                event,
                position,
                data,
            } => {
                self.level_event_at(event, [position.x, position.y, position.z], data);
                return None;
            }
            _ => return None,
        };
        if self.landing_change_cancelled(player, position, from, to) {
            self.world
                .set(position.x, position.y, position.z, from)
                .ok();
            return None;
        }
        if matches!(event, FallEvent::Destroy { .. }) {
            self.level_event_at(2001, [position.x, position.y, position.z], from.0 as i32);
        }
        self.with_level(|b, level, ticks| b.notify_written(level, ticks, position, flags));
        vibration
    }
    /// Post a landing's block game event (`FarmlandBlock.turnToBaseBlock`'s
    /// BLOCK_CHANGE, `TurtleEggBlock.decreaseEggs`' BLOCK_DESTROY) as the player
    /// whose landing it was, who must be in place (`as_guest`). A sculk sensor, a
    /// calibrated sensor and a warden hear it.
    fn post_landing_vibration(&mut self, vibration: LandingVibration) {
        let at = [
            vibration.position.x,
            vibration.position.y,
            vibration.position.z,
        ];
        let who = vibration
            .from_entity
            .then_some(horizon_client::mobs::Who::Player);
        self.post_block_game_event(vibration.event, at, who, Some(vibration.state));
    }
    /// `Blocks.AIR.defaultBlockState`: what a landing's destroy leaves.
    fn air_state(&self) -> BlockStateId {
        self.pack
            .assets
            .registry
            .default_state("minecraft:air")
            .unwrap_or(BlockStateId(0))
    }
    /// Whether a mod cancelled a landing's block change
    /// (`native_entity_change_block_pre`): asked with the two blocks' names and
    /// the player whose landing it was (`None` when no player did it).
    fn landing_change_cancelled(
        &mut self,
        player: Option<u128>,
        position: BlockPos,
        from: BlockStateId,
        to: BlockStateId,
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::EntityChangeBlockPre) {
            return false;
        }
        let mut cancel = false;
        self.native_entity_change_block_pre(native_hooks::EntityChangeBlockPreCall {
            player,
            entity: None,
            kind: "minecraft:player",
            pos: [position.x, position.y, position.z],
            from,
            to,
            cancel: &mut cancel,
        });
        cancel
    }
    fn tick(&mut self) -> Result<()> {
        if self.agent.hold_server {
            return Ok(());
        }
        self.abort_open_transactions();
        // A logical server has no window to lead and never follows another server.
        if !self.is_logical_server() {
            // Screen and other shared-host hooks can only stage payloads; publish them now.
            self.flush_shared_payloads();
            horizon_client::spans::time("ct_lead", || self.tick_client_lead())?;
            if self.remote.is_some() {
                return self.with_residency_tick(Self::tick_remote);
            }
            // No connection: a client with no level of its own to simulate.
            // The frame loop does not tick at all here (the title screen);
            // the authoritative ticks below are a logical server's alone
            // (`tick_server`'s first level), never the window's.
            return Ok(());
        }
        self.tick_first_level()
    }
    /// One level's authoritative tick: effects, the world's entities and
    /// blocks, and the network hub. A logical server's alone (the first
    /// level through `tick_first_level`, the rest from `tick_server`); a
    /// connected client's copies of the window's own ticks live on the
    /// remote path (`tick_remote_level_body`, `tick_remote_player_body`).
    fn tick_world(&mut self, running: bool) -> Result<()> {
        let began = Instant::now();
        // Entities added since the last tick join the level before it ticks.
        span("mods_joins_flush", || self.native_joins_flush(false, 0));
        span("share_spawn_conditions", || self.share_spawn_conditions());
        horizon_client::mobs::sulfur_cube::set_tnt_explodes(
            self.ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::TNT_EXPLODES),
        );
        self.update_chunk_tickets();
        horizon_client::spans::time("tier_terrain", || self.tier_terrain());
        self.score_destroyed_entities();
        // Prime sculk trackers before any entity moves this tick (see
        // `sculk_prime_if_listening`): a listener that arrived between
        // ticks baselines start-of-tick state, so this tick's movement
        // events are posted, not folded into the baseline.
        self.sculk_prime_if_listening();
        horizon_client::spans::time("tick_effects", || self.tick_effects(running));
        // Player.tick's ItemCooldowns.tick for the window's player (a
        // server's players count theirs down in `tick_guests`).
        self.shield_cooldown = self.shield_cooldown.saturating_sub(1);
        self.cooldowns.tick();
        horizon_client::spans::time("tick_using", || self.tick_using());
        // The player's digging comes in with its packets, before the level
        // ticks; ServerLevel.tick then runs the scheduled and random block
        // ticks before any entity, so what they drop or spawn (dispensed
        // items, popped crops) moves on the tick it appears, as in vanilla.
        // On the server thread the window is a hub guest: drain its packets
        // here too, before falling-block schedules run (#4510).
        horizon_client::spans::time("tick_local_hand", || self.tick_local_hand())?;
        horizon_client::spans::time("postprocess_chunks", || self.postprocess_chunks())?;
        let mut sent = None;
        let mut after_regions = Instant::now();
        if running {
            let started = self.regions.prof.add(region_profile::Step::Pre, began);
            horizon_client::spans::time("tick_lan_packets", || self.tick_lan_packets());
            self.regions.prof.add(region_profile::Step::Net, started);
            // With the parallel tick on, the level's blocks and entities tick by regions on threads of
            // their own (`regions.rs`); the phases below run on what this thread still holds (the data no
            // region owns: chunks outside every region, a fight's dragon, mobs of a level not split).
            horizon_client::spans::time("tick_regions", || self.tick_world_regions())?;
            after_regions = Instant::now();
            sent = horizon_client::spans::time("tick_blocks", || self.tick_blocks())?;
            // What the blocks spawned (a dispensed minecart, a lit TNT, a
            // placed boat) joins before the entities tick.
            span("mods_joins_flush", || self.native_joins_flush(false, 0));
            span("lan_mark_synced", || self.lan_mark_synced());
            // `ServerLevel.addDuringTeleport`: arrivals from an earlier-ticked
            // level must join before both entity-pass cutoffs, so they tick
            // here in the same server tick.
            span("portal_arrivals", || self.tick_portal_arrivals());
            // `EntityTickList.forEach`: what joined before the entity pass
            // (function summons, dropped or dispensed items) ticks in it;
            // what joins during it waits for the next tick
            // (`ensureActiveIsNotIterated`). Primed TNT and falling blocks
            // keep their own packet cutoff (`ordered.announced`, #10063).
            self.ticked_entities_through = self.next_entity;
        }
        // ChunkMap still ticks while /tick freeze holds block/entity ticks.
        if !running {
            self.land_frozen_level();
            // Retry any landed region save obligation or crossed-entity resave that failed earlier.
            self.retry_pending_landed_saves();
            span("save_chunks_eagerly", || self.save_chunks_eagerly());
        }
        self.begin_ordered_ticks();
        // Set beside the early stands below, read again after the mobs.
        let mut late_stands = std::collections::HashSet::new();
        if running {
            horizon_client::spans::time("tick_paintings", || self.tick_paintings());
            horizon_client::spans::time("tick_item_frames", || self.tick_item_frames());
            self.tick_explicit_knots();
            self.tick_summoned_eyes();
            span("vehicle_portals", || self.handle_vehicle_portals());
            self.ordered_before(ordered_tick::Batch::ArmorStands)?;
            // Stands an earlier-joined shulker can reach wait for the mobs
            // below, so its lid push lands before they travel, as in
            // vanilla's join-order tick (`ServerLevel.tick`'s
            // `entityTickList.forEach`); the rest tick here, ahead of a
            // later shulker's push.
            late_stands = self.late_armor_stand_joins();
            self.ordered.hold_after_late_stands(&late_stands);
            horizon_client::spans::time("tick_armor_stands", || {
                self.tick_armor_stands_if(|a| !late_stands.contains(&a.join))
            })?;
            horizon_client::spans::time("tick_cushions", || self.tick_cushions());
            self.ordered_before(ordered_tick::Batch::Boats)?;
            horizon_client::spans::time("tick_boats", || self.tick_ordered_boats())?;
            self.ordered_before(ordered_tick::Batch::Carts)?;
            horizon_client::spans::time("tick_carts", || self.tick_ordered_carts())?;
            self.tick_vehicle_watch();
            horizon_client::spans::time("tick_lecterns", || self.tick_lecterns());
            horizon_client::spans::time("tick_maps", || self.tick_maps());
            self.tick_lodestone_compasses();
            horizon_client::spans::time("tick_bolts", || self.tick_bolts());
            horizon_client::spans::time("tick_fishing", || self.tick_fishing());
            self.ordered_before(ordered_tick::Batch::Tridents)?;
            horizon_client::spans::time("tick_tridents", || self.tick_tridents());
            self.ordered_before(ordered_tick::Batch::Rockets)?;
            horizon_client::spans::time("tick_rockets", || self.tick_rockets());
            horizon_client::spans::time("tick_ominous_item_spawners", || {
                self.tick_ominous_item_spawners()
            });
        }
        if running {
            horizon_client::spans::time("entity_portals", || {
                self.handle_entity_portals();
                self.handle_end_gateway_portals();
            });
            self.items_before_mobs()?;
            // Merged, burnt, despawned or picked up.
            span("mods_leaves_flush", || self.native_leaves_flush());
            span("mods_joins_flush", || self.native_joins_flush(false, 0));
            horizon_client::spans::time("touch_arrows", || self.touch_arrows());
        }
        horizon_client::spans::time("spawn_loaded_entities", || self.spawn_loaded_entities());
        // The players' ender pearls whose chunks have loaded, after the chunks' own entities.
        self.land_waiting_ender_pearls();
        // The ride the player's file names, once the vehicle is in the world.
        self.restore_root_vehicle();
        if running {
            self.ordered_before(ordered_tick::Batch::Mobs)?;
            horizon_client::spans::time("tick_mobs", || self.tick_mobs())?;
            let late_cut = self.ordered.late_stand_cut();
            // The stands an earlier shulker can reach travel now, behind its
            // lid push (delivered with the mobs' events above); stands that
            // joined during the tick wait for the next one, as in vanilla.
            // Each stand ticks at its own join, with the ordered entities that
            // joined before it drained first.
            let mut late_joins: Vec<_> = late_stands.iter().copied().collect();
            late_joins.sort_unstable();
            let born = self.ordered.born;
            let mut moved_stands = Vec::new();
            for join in late_joins {
                let cut = join.min(self.ordered.general_min());
                self.ordered_before_cut(cut)?;
                let moved = horizon_client::spans::time("tick_armor_stands_late", || {
                    self.tick_armor_stands_if(|a| a.join == join && a.join < born)
                })?;
                moved_stands.extend(moved);
            }
            if !moved_stands.is_empty() {
                // `positionRider` for the late stands' passengers: the
                // mobs' seating ran before these stands travelled, so a
                // rider would sit where its stand stood last tick. Only
                // the moved stands' passengers are re-seated (their
                // chains included) — a second full seating pass would
                // re-run the boat seats, which are not idempotent.
                self.position_stand_riders(&moved_stands);
            }
            if late_cut < horizon_client::join_seq::JoinSeq::MAX {
                let late_projectile_min = self
                    .creatures
                    .projectiles
                    .iter()
                    .filter(|p| p.join >= late_cut)
                    .map(|p| p.join)
                    .min()
                    .unwrap_or(horizon_client::join_seq::JoinSeq::MAX);
                let cut = late_projectile_min.min(self.ordered.general_min());
                self.ordered_before_cut(cut)?;
                horizon_client::spans::time("tick_projectiles_late", || {
                    self.tick_projectiles_until(
                        late_cut,
                        horizon_client::join_seq::JoinSeq::MAX,
                        false,
                    )
                })?;
            }
            // Dead, despawned or gone into a hive.
            span("mods_leaves_flush", || self.native_leaves_flush());
            horizon_client::spans::time("recheck_golem_openers", || self.recheck_golem_openers());
            span("mod_viewers", || self.tick_mod_container_viewers());
            // The mobile kinds' entities that joined before the earliest
            // general row still to tick go first, in join order; then the
            // general rows (arismoko/horizon#792), then the mobile kinds' remainder.
            self.ordered_before(ordered_tick::Batch::General)?;
            horizon_client::spans::time("tick_general", || self.tick_general())?;
            // Any remaining ordered entities, including late item turns.
            self.finish_ordered_ticks()?;
            horizon_client::spans::time("tick_experience", || self.tick_experience());
            // Merged, despawned or picked up.
            span("mods_leaves_flush", || self.native_leaves_flush());
            horizon_client::spans::time("entity_portals", || {
                self.find_entity_portals();
                self.resolve_arrivals();
            });
        }
        // The rest of the tick's spawns join, and what left is told of.
        span("mods_joins_flush", || self.native_joins_flush(false, 0));
        span("mods_leaves_flush", || self.native_leaves_flush());
        // ServerLevel.tick broadcasts the changed blocks after the scheduled and
        // random ticks (`tick_blocks`), before the block events, the entities
        // and the block entities: what those change goes out with the next
        // tick's. A piston's moved block reaches the clients once their own
        // copy of it finished moving, so a slow tick rate shows it slide
        // (#8430).
        if let (Some(sent), Some(log)) = (sent, self.world.block_log.as_mut()) {
            self.world.block_log_held = log.split_off(sent.min(log.len()));
        }
        let before_lan = self
            .regions
            .prof
            .add(region_profile::Step::Leftover, after_regions);
        horizon_client::spans::time("tick_lan", || self.tick_lan(false));
        let after_lan = self.regions.prof.add(region_profile::Step::Lan, before_lan);
        let held = std::mem::take(&mut self.world.block_log_held);
        if let Some(log) = self.world.block_log.as_mut() {
            log.extend(held);
        }
        span("tick_friends", || self.tick_friends());
        horizon_client::spans::time("tick_sleep", || self.tick_sleep());
        span("sleep_status", || self.announce_sleep_status());
        span("sleep_status", || self.free_left_beds());
        if running {
            horizon_client::spans::time("tick_end", || self.tick_end())?;
            horizon_client::spans::time("end_gateways", || {
                self.find_end_gateway_portals();
                self.resolve_end_gateway_arrivals()
            })?;
            span("end_gateways", || self.keep_gateway_destinations());
        }
        if running {
            // Primed TNT and falling blocks that joined since the spawn packets.
            self.run_ordered_ticks(horizon_client::join_seq::JoinSeq::MAX, true)?;
            span("late_wind_pushes", || self.apply_late_wind_pushes());
        }
        // Everything that has joined has had its spawn packet and, if it joined
        // before the entity passes (TNT a piston or repeater primed), its first
        // tick in the late pass above (#10063).
        self.ordered.announced = horizon_client::join_seq::JoinSeq::upcoming();
        if running {
            horizon_client::spans::time("tick_moving_pistons", || self.tick_moving_pistons())?;
            horizon_client::spans::time("tick_block_entities", || self.tick_block_entities())?;
            horizon_client::spans::time("tick_sculk_entities", || self.tick_sculk_entities());
            horizon_client::spans::time("tick_sculk_blocks", || self.tick_sculk_blocks())?;
        }
        if running {
            // The bells' and conduits' server tickers (not while paused or frozen).
            // The client copies' anims tick on the remote path instead.
            horizon_client::spans::time("tick_block_entity_servers", || {
                self.tick_block_entity_servers()
            });
            // A conduit's hurt teleports an enderman now (`Enderman.hurtServer`).
            span("settle_hurt_teleports", || self.settle_hurt_teleports())?;
            horizon_client::spans::time("tick_particles", || self.tick_particles());
        }
        // ServerLevel.tick's `entityManager.tick()`, frozen or not, after every
        // block entity ticker (the bells, conduits and gateways above too): the
        // chunks loaded before this pass have their entities loaded from the next.
        self.world.entities_pending.clear();
        if running {
            // MinecraftServer.tickServer: GameTestTicker.SINGLETON.tick().
            span("tick_game_tests", || self.tick_game_tests());
        }
        // ServerBossEvent broadcasts, after this level's entities have ticked.
        span("publish_boss_bars", || self.publish_boss_bars());
        if running {
            horizon_client::spans::time("lan_note_joined", || self.lan_note_joined());
        }
        self.take_vehicle_baselines();
        self.regions.prof.add(region_profile::Step::Late, after_lan);
        Ok(())
    }
    /// The title remains the no-level sentinel while a screen of the game's own
    /// or a mod's own screen covers it: debug options, a link confirmation asked
    /// from the options, or a mod screen. Only UI dispatch ignores it; world
    /// loading and simulation still see it.
    fn title_input_active(&self) -> bool {
        self.title.is_some()
            && !matches!(
                self.screen,
                Screen::DebugOptions | Screen::ConfirmLink | Screen::Mod
            )
    }
    /// `EditBox.keyPressed` on the title screens' caret fields: Backspace,
    /// Delete, the arrows, Home and End, word-stepping on
    /// `hasControlDownWithQuirk`.
    fn title_caret_key(&mut self, key: KeyCode) {
        let (ctrl, shift) = (self.has_control_down_with_quirk(), self.has_shift_down());
        if let Some(t) = self.title.as_mut() {
            t.field_key(key, ctrl, shift);
        }
    }

    /// The crafting table at `pos` opens: its 3x3 takes `craft_grid`, and the local player's 2x2
    /// waits in `parked_inventory_grid` until `close_container`.
    fn use_table_grid(&mut self, pos: [i32; 3]) {
        if self.craft_size == 2 && self.lan_acting.is_none() && self.remote.is_none() {
            self.craft_grid[..4].swap_with_slice(&mut self.parked_inventory_grid);
        }
        self.craft_size = 3;
        self.craft_table = Some(pos);
    }

    /// The cursor and the crafting grid go back to the acting player's inventory, or to the ground
    /// when it is full (`AbstractContainerMenu.removed`, `clearContainer`).
    fn return_menu_items(&mut self) {
        let mut returned: Vec<ItemStack> = self.carried.take().into_iter().collect();
        returned.extend(self.craft_grid.iter_mut().filter_map(Option::take));
        for stack in returned {
            if let Some(rest) = self.add_stack_to_inventory(stack)
                && let Some(eye) = self.eye_position()
            {
                // AbstractContainerMenu.dropOrPlaceInInventory: `drop(stack, false)`.
                self.throw_from_eyes(rest, eye, false, false);
            }
        }
    }

    /// `return_menu_items`; behind a crafting table, the local player's 2x2 comes back.
    fn leave_grid(&mut self) {
        self.return_menu_items();
        if self.craft_size == 3 && self.lan_acting.is_none() {
            self.craft_grid[..4].swap_with_slice(&mut self.parked_inventory_grid);
        }
        self.craft_size = 2;
        self.craft_table = None;
    }

    pub(super) fn close_container(&mut self) {
        // `Gui.setScreen` clears the old screen's focus before it goes: the
        // key that closed the container (Tab bound to the inventory) has
        // already moved the focus, and it must not outlive the screen.
        self.pad_clear_focus();
        self.mod_browser_closed();
        self.reset_inventory_clicks();
        self.close_station();
        self.mount_closed();
        self.recipe_ui.reset_screen();
        if self.remote.is_some() {
            return self.remote_close_container();
        }
        self.leave_grid();
        self.open_container_slots = None;
        if let Some(key) = self.container.take() {
            // A cart's or chest boat's items go back to it.
            self.close_cart_container(key);
            let last = self.container_opener_event(key, false);
            if self.mod_menu_at(key).is_some()
                || self
                    .mod_container_viewers
                    .contains_key(&(self.dim.id(), key))
            {
                if last {
                    self.container_edge_sound(key, false);
                }
                if self.lan_acting.is_none() && !self.spectator() {
                    self.mod_container_opener_changed(
                        key,
                        false,
                        Some(horizon_client::mobs::Who::Player),
                    );
                }
            } else if last {
                self.container_edge(key, false, None);
            }
            self.world.mark_dirty((key.0 >> 4, key.2 >> 4));
        }
        self.close_ender_chest();
    }

    /// `Camera.setRotation`: the camera's orientation, turned round in
    /// third-person front view.
    pub(super) fn camera_orientation(&self) -> glam::Quat {
        let rotation = match self.posed_rotation {
            // The frame's camera, already turned round in front view.
            Some((yaw, pitch)) => {
                camera_rotation(horizon_client::camera::CameraType::FirstPerson, yaw, pitch)
            }
            None => camera_rotation(self.camera_type, self.yaw, self.pitch),
        };
        rolled_camera(rotation, self.posed_roll)
    }
    /// `mark_motion` ids of entities that aren't mobs or dropped items (boats, minecarts, armor
    /// stands, item frames, paintings, primed TNT, falling blocks, rockets, tridents, thrown
    /// potions, other projectiles, eyes of ender, crystals and dragons): their entity id under this tag.
    pub(super) const MOTION_OBJECT: u64 = 3 << 32;
    /// An item frame's held item, apart from the frame (one id may mark one run).
    pub(super) const MOTION_FRAME_ITEM: u64 = 4 << 32;
    /// A block entity, by its position (`motion_block_entity`).
    pub(super) const MOTION_BLOCK_ENTITY: u64 = 5 << 32;
    /// A block a piston moves, by the cell it moves to (`motion_at`).
    pub(super) const MOTION_MOVING_BLOCK: u64 = 6 << 32;
    /// The player's own model (third person, and a shader pack's shadow pass).
    pub(super) const MOTION_OWN_PLAYER: u64 = 7 << 32;
    /// The entity whose geometry starts at vertex `start` (0: none), for frame
    /// generation to follow its own motion. Each run lasts until the next mark.
    pub(super) fn mark_motion(&self, start: usize, id: u64) {
        self.entity_motion.borrow_mut().push((start as u32, id));
        // Where its GPU-posed vertices start (`entity_skin`): a shader pack's `at_velocity`
        // follows those too.
        let posed = self.skin_frame.borrow().vertices;
        self.entity_motion_posed.borrow_mut().push(posed);
    }
    /// Stream live camera draws without building either GPU cache list.
    fn frustum_block_entities<'a>(
        &'a self,
        r: &'a Renderer,
        camera: glam::DVec3,
        view: Option<horizon_client::gfx::JoinedFrusta>,
        reach: &'a Arc<[u8]>,
    ) -> impl Iterator<Item = &'a ([i32; 3], u32)> {
        r.visible_block_entities_in_frustum(self.settings.chunk_fade, camera, view, Some(reach))
            .filter(move |(block, inside)| {
                self.live_block_entity_render(block.0, block.1)
                    && (*inside
                        || horizon_client::gfx::block_entity_in_view(
                            **block,
                            camera,
                            view.as_ref(),
                            reach,
                        ))
                    && self.block_entity_section_reached(reach, block)
            })
            .map(|(block, _)| block)
    }
    /// Sections the cave-culling graph cannot reach from the camera draw no terrain, so a
    /// block entity in them is not seen either (unless it draws off screen or culling is off).
    fn block_entity_section_reached(&self, reach: &[u8], block: &([i32; 3], u32)) -> bool {
        block_entity_off_screen(reach, block.1)
            || self.occlusion.bypasses(self.entity_culling_mode())
            || !self.terrain_sections_occlude(entity_culling::block_entity_cull_bounds(block.0))
    }
    /// `LevelRenderer`: entities, then block entities and destruction overlays.
    fn entity_geometry(
        &mut self,
        camera: glam::DVec3,
        alpha: f64,
        billboard_frustum: Option<horizon_client::gfx::JoinedFrusta>,
        mut out: Vec<Vertex>,
        additive: &mut Vec<Vertex>,
    ) -> (
        Vec<Vertex>,
        Arc<[StaticSectionSnapshot]>,
        Vec<[i32; 3]>,
        StaticCacheFrameStats,
        StillSkullFrame,
    ) {
        // Its steps as spans (HORIZON_SPIKES): each lap names the step that just ended.
        let mut laps = horizon_client::spans::laps();
        let mut static_block_entities = std::sync::Arc::from([]);
        let mut visible_static_block_entity_sections = Vec::new();
        let mut static_block_entity_stats = StaticCacheFrameStats::default();
        let mut still_skulls = StillSkullFrame::default();
        self.clear_entity_marks();
        self.maps.slots.next_frame();
        // LevelExtractor.extract: the transient blocks queued since the last frame.
        self.drain_transient_block_queue();
        self.prepare_entity_culling(camera);
        self.prepare_occlusion_culling(camera);
        self.prepare_trims();
        self.begin_skinning();
        self.mark_entity(out.len(), "minecraft:entity_flame");
        // One scan for both passes that draw them (block entities below and the
        // overlay near the end of this function).
        let cracks = self.cracks(camera);
        let fire_yaw = self.fire_yaw();
        // Packs may move vertices or draw from another camera. The guarded
        // billboard frustum covers TAA's jitter without changing model culling.
        let fire_view = billboard_frustum
            .as_ref()
            .filter(|_| self.pack_ids.is_none() && self.native_shaders.picked.is_empty());
        let fire_visible = |position, width, height| {
            fire_view.is_none_or(|view| {
                horizon_client::fire_render::in_view(view, camera, position, width, height)
            })
        };
        laps.lap("eg_prep");
        let item_flames = self.dropped_item_flames(camera, alpha, fire_view, &mut out);
        laps.lap("eg_fire_items");
        for stand in &self.armor_stands {
            if stand.fire_ticks > 0 && !stand.marker {
                let scale = if stand.small { 0.5 } else { 1.0 } * stand.scale;
                let at = stand.render_position(alpha);
                if !fire_visible([at.x, at.y, at.z], 0.5 * scale, 1.975 * scale) {
                    continue;
                }
                if self.entity_flames_hidden(stand.id, "minecraft:armor_stand") {
                    continue;
                }
                horizon_client::fire_render::flames(
                    [at.x, at.y, at.z],
                    0.5 * scale,
                    1.975 * scale,
                    camera,
                    fire_yaw,
                    &self.gui.atlas.sprites,
                    self.world.light(
                        at.x.floor() as i32,
                        at.y.floor() as i32,
                        at.z.floor() as i32,
                    ),
                    &mut out,
                );
            }
        }
        laps.lap("eg_fire_stands");
        self.joined_geometry(camera, alpha, fire_view, &mut out, additive);
        let extras = horizon_client::spans::guard("eg_mob_extras");
        self.hide_canceled_flames(item_flames, &mut out);
        self.mark_entity(out.len(), "minecraft:entity_flame");
        self.mob_flame_geometry(camera, alpha, fire_yaw, fire_view, &mut out);
        self.mark_entity(out.len(), "minecraft:leash_knot");
        self.leash_geometry(camera, alpha, &mut out);
        drop(extras);
        self.mark_entity(out.len(), "minecraft:player");
        // What crates draw around players: first person, see-through (game/player_hooks.rs).
        horizon_client::spans::time("eg_player_hooks", || {
            self.players_after_geometry(camera, alpha, &mut out);
        });
        self.block_item_display_geometry(camera, alpha, &mut out);
        self.bolt_render_hooks(camera, alpha as f32, &mut out);
        laps.lap("eg_entities");
        let mut see_through = std::mem::take(&mut self.see_through_vertices);
        see_through.clear();
        self.name_tag_geometry(camera, alpha, &mut out, &mut see_through);
        self.test_instance_marker_geometry(camera, &mut out, &mut see_through);
        self.debug_renderer_geometry(camera, &mut out);
        self.text_display_geometry(camera, alpha, &mut out, &mut see_through);
        self.see_through_vertices = see_through;
        laps.lap("eg_name_tags");
        // Entity shadows (EntityRenderer.extractShadow); a native pack's sun shadows replace them.
        self.mark_translucent_entity(out.len(), "minecraft:entity_shadow");
        let pack_shadows = self.renderer.as_ref().is_some_and(|r| {
            r.pack_entity_shadows() || (self.overworld_skybox() && r.native_entity_shadow())
        });
        let shadows = self.settings.entity_shadows && self.pack.polytone_colors.entity_shadows();
        let shadow_sprite = (shadows && !pack_shadows)
            .then(|| self.gui.atlas.sprites.get("misc/shadow").copied())
            .flatten();
        if let Some(sprite) = shadow_sprite {
            let ambient = self.dimension_type().ambient_light;
            let darken = self.sky_darken();
            let casters = self.entity_shadow_casters(alpha);
            // Packs may move vertices or draw from another view.
            let shadow_view = self
                .view_frustum
                .as_ref()
                .filter(|_| self.pack_ids.is_none() && self.native_shaders.picked.is_empty());
            for caster in casters {
                if let Some(view) = shadow_view
                    && !horizon_client::shadows::in_view(view, camera, &caster)
                {
                    continue;
                }
                horizon_client::shadows::shadow(
                    &self.world,
                    self.res.facts(),
                    &|state| {
                        self.res
                            .collision()
                            .cached_shapes()
                            .cached_shape(state)
                            .ok()
                            .flatten()
                            .and_then(|shape| shape.bounds())
                    },
                    sprite,
                    camera,
                    &caster,
                    ambient,
                    darken,
                    &mut out,
                );
            }
        }
        laps.lap("eg_shadows");
        // Block entities (BlockEntityRenderers): chests, shulker boxes, banners, skulls...
        // `VaultRenderer`.
        self.mark_entity(out.len(), "");
        self.vault_geometry(camera, alpha, &mut out);
        // `CampfireRenderer`.
        self.mark_entity(out.len(), "");
        self.campfire_geometry(camera, &mut out);
        self.brushable_geometry(camera, &mut out);
        self.shelf_geometry(camera, &mut out);
        self.spawner_geometry(camera, alpha, &mut out);
        if let Some(r) = &self.renderer {
            // Block entities outside the view frustum are skipped (with a
            // block of margin for models larger than their block).
            let view = self.view_frustum;
            // Beams and structure outlines reach far outside their block
            // (BlockEntityRenderer.shouldRenderOffScreen): never culled.
            // Both flags are one byte per state, worked out once (`block_entity_reach`): a frame
            // asks them of every block entity within 256 blocks.
            let reach = block_entity_reach(&self.res);
            let has_pack = self.pack_ids.is_some();
            let camera_blocks = || self.frustum_block_entities(r, camera, view, &reach);
            // Only materialize `camera_list` / `shadow_only` when a shader pack needs
            // shadow-pass span hiding (#8464).
            let (camera_list, shadow_only, shadow_only_at) = if has_pack
                && self.occlusion.shadow_casters.0
            {
                let camera_list: Vec<_> = camera_blocks().collect();
                // A shader pack's shadow pass draws the block entities of every section it draws,
                // in the view or not (`Renderer::shadow_pass_block_entities`, #8464): those the
                // view leaves out go in hidden from the camera.
                let listed: HashSet<[i32; 3]> = camera_list.iter().map(|b| b.0).collect();
                let shadow_only: Vec<&([i32; 3], u32)> = r
                    .shadow_pass_block_entities(camera)
                    .filter(|(pos, state)| {
                        !listed.contains(pos) && self.live_block_entity_render(*pos, *state)
                    })
                    .collect();
                let shadow_only_at: HashSet<[i32; 3]> = shadow_only.iter().map(|b| b.0).collect();
                (camera_list, shadow_only, Some(shadow_only_at))
            } else {
                (Vec::new(), Vec::new(), None)
            };
            let dynamic_visible = |pos: [i32; 3], state: u32, lo: glam::DVec3, hi: glam::DVec3| {
                if block_entity_off_screen(&reach, state)
                    || shadow_only_at
                        .as_ref()
                        .is_some_and(|set| set.contains(&pos))
                {
                    return true;
                }
                if let Some(view) = view
                    && !view.intersects(
                        (lo - camera - glam::DVec3::splat(0.5)).as_vec3(),
                        (hi - camera + glam::DVec3::splat(0.5)).as_vec3(),
                    )
                {
                    return false;
                }
                let name = &*self.res.facts().get(BlockStateId(state)).name;
                if self.entity_culling_mode() == EntityCullingMode::Off
                    || self.occlusion.shadow_casters.0
                    || name == "minecraft:end_portal"
                    || name == "minecraft:end_gateway"
                    || hi.y - lo.y > 2.0
                {
                    return true;
                }
                // Culler::aabb_bounds adds 0.05 on each side. Keep its final
                // query just inside the conservative rendered-model envelope.
                let bounds = Aabb::new(
                    Vec3::new(lo.x + 0.06, lo.y + 0.06, lo.z + 0.06),
                    Vec3::new(hi.x - 0.06, hi.y - 0.06, hi.z - 0.06),
                );
                !self.block_entity_occluded(bounds)
            };
            let anim = |p: [i32; 3], kind| self.block_anim_for(p, kind, alpha as f32);
            let draws = self.world_block_draws(camera, alpha as f32, &cracks);
            let scene = BlockEntityScene {
                camera,
                spyglass_outline: self.camera_type.is_first_person() && self.scoping(),
                orientation: self.camera_orientation(),
                anim: &anim,
                texts: None,
                partial: alpha as f32,
                game_time: self.world.game_time,
                max_y: self.world.shape.max_y() - 1,
                world: &self.world,
                sprites: &self.gui.atlas.sprites,
                emissive: &self.gui.atlas.emissive,
                translucent_sprites: &self.gui.atlas.translucent,
                atlas_revision: self.gui.atlas.revision,
                nether: self.nether_lighting(),
                lid: &|p: [i32; 3]| self.chest_lid(p, alpha as f32),
                sign: &|p| self.drawn_sign(p),
                sign_revision: Some(self.world.block_entities.sign_revision()),
                banner: &|p, visit| self.visit_banner_layers_at(p, visit),
                skull: &|p| self.skull_skin_at(p),
                glyph: &|c| self.gui.atlas.glyph_cell(c),
                glyphs: (
                    self.gui.atlas.font.epoch(),
                    horizon_client::lang::generation(),
                ),
                font: Some(&self.gui.atlas.font),
                dynamic_visible: Some(&dynamic_visible),
                submission: draws
                    .as_ref()
                    .map(|draw| draw as &dyn horizon_client::block_entity_render::Submission),
                simple_from: self.settings.horizon.simple_distant_decorations,
            };
            // Entity occlusion is for ordinary entity meshes. Block entities
            // already have section and per-block frustum culling; routing them
            // through the per-vertex occlusion callback both repeats that work
            // and disables their per-section GPU cache. Shader packs still need
            // per-entity span marks, so they keep the callback path.
            let block_entities = out.len();
            // A Horizon pack naming block entities in `[[entity_materials]]` needs them marked one
            // by one too (`mark_block_entity`), so they skip the GPU cache.
            let marked = self
                .renderer
                .as_ref()
                .is_some_and(|r| r.native_block_entity_materials());
            if has_pack || marked {
                let section_revision = |pos| r.block_entity_section_revision(pos);
                static_block_entity_stats = if let Some(shadow_only_at) = &shadow_only_at {
                    let visible = camera_list.into_iter().chain(shadow_only.iter().copied());
                    self.res.block_entity_render().render_cached_with_callbacks(
                        &scene,
                        visible,
                        r.block_entity_revision(),
                        Some(&section_revision),
                        &mut out,
                        |pos, state, start| {
                            self.mark_block_entity(start, state);
                            self.mark_motion(start, motion_block_entity(pos));
                        },
                        |pos, _, start, out| {
                            if shadow_only_at.contains(&pos) {
                                self.hide_spans_from(start, out.len());
                            }
                        },
                    )
                } else {
                    self.res.block_entity_render().render_cached_with_callbacks(
                        &scene,
                        camera_blocks(),
                        r.block_entity_revision(),
                        Some(&section_revision),
                        &mut out,
                        |pos, state, start| {
                            self.mark_block_entity(start, state);
                            self.mark_motion(start, motion_block_entity(pos));
                        },
                        |_, _, _, _| {},
                    )
                };
            } else if r.instances_still_skulls() {
                // Still skulls and heads are kept and drawn as instances; the rest goes on.
                let renderer = self.res.block_entity_render();
                let section_revision = |pos| r.block_entity_section_revision(pos);
                let occludes = !self.occlusion.bypasses(self.entity_culling_mode());
                let profile = |p: [i32; 3]| self.skull_profile_at(p);
                let skull_world = SkullWorld {
                    data_revision: self.world.block_entities.sign_revision(),
                    live: &|pos, state| self.live_block_entity_render(pos, state),
                    profile: &profile,
                    profiles_every_frame: self.settings.improved_transparency,
                };
                let (visible, candidates, frame) = r.block_entities_around_still_skulls(
                    self.settings.chunk_fade,
                    camera,
                    view,
                    &reach,
                    |pos, state| self.live_block_entity_render(pos, state),
                    |[x, y, z]: [i32; 3]| {
                        let [x, y, z] = [x, y, z].map(f64::from);
                        let low = Vec3::new(x, y, z);
                        let high = Vec3::new(x + 16.0, y + 16.0, z + 16.0);
                        occludes && self.terrain_sections_occlude(Aabb::new(low, high))
                    },
                    |sections| renderer.still_skulls(&scene, &skull_world, sections.into_iter()),
                );
                still_skulls = frame;
                (
                    static_block_entities,
                    visible_static_block_entity_sections,
                    static_block_entity_stats,
                ) = renderer.render_with_gpu_cache_and_banners(
                    &scene,
                    visible
                        .iter()
                        .filter(|block| self.block_entity_section_reached(&reach, block)),
                    candidates.iter(),
                    r.block_entity_revision(),
                    section_revision,
                    &mut out,
                    // Waving flags still need the moving-block eligibility checks.
                    self.instances_blocks()
                        .then_some(horizon_client::gfx::BannerDraws::new(
                            &mut self.block_instances.borrow_mut(),
                            &mut self.prepared_model_draws.borrow_mut(),
                            &|blocks| r.reserve_block_instances(blocks, 1),
                        )),
                );
                static_block_entity_stats.static_entities_drawn += still_skulls
                    .sections
                    .iter()
                    .map(|section| section.instances.len() as u64)
                    .sum::<u64>();
            } else {
                let renderer = self.res.block_entity_render();
                renderer.forget_still_skulls();
                let section_revision = |pos| r.block_entity_section_revision(pos);
                (
                    static_block_entities,
                    visible_static_block_entity_sections,
                    static_block_entity_stats,
                ) = {
                    let (visible, candidates) = r.block_entities_for_gpu_cache(
                        self.settings.chunk_fade,
                        camera,
                        view,
                        &reach,
                        |pos, state| self.live_block_entity_render(pos, state),
                    );
                    renderer.render_with_gpu_cache(
                        &scene,
                        visible
                            .into_iter()
                            .filter(|block| self.block_entity_section_reached(&reach, block)),
                        candidates.into_iter(),
                        r.block_entity_revision(),
                        section_revision,
                        &mut out,
                    )
                };
            }
            // Mod block entities: their mods draw them (`native_block_entity_submit`),
            // culled by the bounds they give. A world without any (`has_mods`) has none
            // to find among its other unrendered block entities (furnaces, hoppers...).
            let mods = self
                .world
                .block_entities
                .has_mods()
                .then(|| {
                    r.visible_block_entities(self.settings.chunk_fade)
                        .filter(|(_, state)| !self.res.block_entity_render().renders(*state))
                })
                .into_iter()
                .flatten();
            let untemplated = self.untemplated_mod_block_entities(camera);
            self.mod_block_entity_geometry(
                mods.chain(untemplated.iter()),
                camera,
                alpha as f32,
                &mut out,
            );
            self.lit_block_entity(block_entities..out.len());
            self.mark_stage(out.len(), "DESTROY");
            for &(pos, stage) in &cracks {
                let state = self.world.block(pos[0], pos[1], pos[2]);
                self.res
                    .block_entity_render()
                    .render_breaking(&scene, pos, state.0, stage, &mut out);
            }
        }
        laps.lap("eg_block_entities");

        self.mark_entity(out.len(), "");
        self.moving_piston_geometry(camera, alpha, &mut out);
        // LevelRenderer.submitTransientBlocks.
        self.transient_block_geometry(camera, &mut out);
        // Beams: `gbuffers_beaconbeam`, not a block entity's program (5.4 has no stage for them).
        self.mark_stage(out.len(), "NONE");
        self.beacon_geometry(camera, alpha, billboard_frustum, &mut out);
        // Breaking progress overlays (destroy_stage_0..9): ours and the other players'.
        self.mark_stage(out.len(), "DESTROY");
        for &(pos, stage) in &cracks {
            let o = (glam::DVec3::new(f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2]))
                - camera)
                .as_vec3();
            let state = self.world.block(pos[0], pos[1], pos[2]);
            if self.res.facts().get(state).render_shape
                == horizon_client::blocks::RenderShape::Model
                && let Ok(models) = self
                    .pack
                    .render
                    .model_catalog
                    .collect(state, BlockPos::new(pos[0], pos[1], pos[2]))
            {
                let offset = self
                    .pack
                    .context
                    .tables
                    .offset(state, pos[0], pos[2])
                    .unwrap_or([0.0; 3]);
                let origin = o + glam::DVec3::from(offset).as_vec3();
                let translucent = models
                    .iter()
                    .any(|(_, model)| model.faces.iter().any(|f| f.translucent));
                for (_, model) in models {
                    horizon_client::breaking::geometry(model, origin, translucent, stage, &mut out);
                }
            }
        }
        laps.lap("eg_cracks");
        self.finish_async_occlusion_culling();
        laps.lap("eg_culling_finish");
        (
            out,
            static_block_entities,
            visible_static_block_entity_sections,
            static_block_entity_stats,
            still_skulls,
        )
    }

    /// Extract every particle group after the frame's entity, screen and hand callbacks.
    /// Item model callbacks can clear during extraction too: roll back only this tail of
    /// geometry (including GPU jobs and outlines), never the frame's ordinary entities.
    fn client_particle_geometry(
        &mut self,
        camera: glam::DVec3,
        alpha: f64,
        fov_degrees: f32,
        out: &mut Vec<Vertex>,
    ) {
        // Records no renderer took (`stage_particle_quads`) were an earlier frame's.
        self.particle_quads.clear();
        self.apply_mod_particle_clear();
        if self.client_particle_count() == 0 {
            return;
        }
        let first = out.len();
        let skin = self.skin_frame.borrow().mark();
        let outline_jobs = self.skin_frame.borrow().outline_jobs.len();
        let outline_vertices = self.skin_frame.borrow().outline_vertices;
        let spans = self.entity_spans.borrow().len();
        let motion = self.entity_motion.borrow().len();
        let glowing = self.glowing_vertices.borrow().len();
        self.mark_motion(out.len(), 0);
        // Particles (ParticleEngine.extract): camera-facing quads.
        self.mark_stage(out.len(), "PARTICLES");
        let particles = out.len();
        // Id 0, not that of a mark just before that drew nothing (an empty entity group).
        let particle = horizon_client::gfx::native_entity::EntityKind::Particle;
        self.mark_material(particles, "", particle);
        let world = &self.world;
        let particle_mode = self.settings.horizon.particle_culling;
        // Where the renderer expands them (`Renderer::expands_particles`),
        // the camera-facing quads go to it as records instead of into `out`.
        let mut quads = std::mem::take(&mut self.particle_quads);
        let records = self
            .renderer
            .as_ref()
            .is_some_and(|renderer| renderer.expands_particles())
            .then_some(&mut quads);
        if particle_mode == horizon_client::graphics::ParticleCullingMode::Off {
            // Vanilla's own test, whatever the setting says: no quad for a particle outside the
            // camera's frustum pulled back 3 blocks (`ParticleEngine.extract`, #7255).
            self.particles.render_quads_in_view(
                camera,
                self.particle_rotation(),
                alpha as f32,
                self.view_frustum.as_ref(),
                &|b| world.light(b[0], b[1], b[2]),
                out,
                records,
            );
        } else {
            let frustum = self.view_frustum;
            let pixel_focal_length = self.renderer.as_ref().map_or(0.0, |renderer| {
                let tangent = (f64::from(fov_degrees).to_radians() * 0.5).tan();
                if tangent.is_finite() && tangent > 0.0 {
                    (f64::from(renderer.config.height.max(1)) / (2.0 * tangent)) as f32
                } else {
                    0.0
                }
            });
            {
                let mut particle_culling = self.particle_occlusion_context(camera);
                self.particles.render_quads_culled(
                    camera,
                    self.particle_rotation(),
                    alpha as f32,
                    pixel_focal_length,
                    true,
                    frustum.as_ref(),
                    &mut |min, max| particle_culling.hidden(min, max),
                    &|b| world.light(b[0], b[1], b[2]),
                    out,
                    records,
                );
            }
            self.finish_async_particle_culling();
        }
        // Prepared copies staged from here on draw after the particles.
        quads.draws_before = self.prepared_model_draws.borrow().len() as u32;
        self.particle_quads = quads;
        self.lit_particles(particles..out.len());
        self.mark_entity(out.len(), "minecraft:item");
        self.pickup_item_geometry(camera, alpha, out);
        self.mark_motion(out.len(), 0);
        self.mark_entity(out.len(), "minecraft:arrow");
        self.pickup_arrow_geometry(camera, alpha, out);
        self.mark_entity(out.len(), "minecraft:trident");
        self.pickup_trident_geometry(camera, alpha, out);
        self.mark_entity(out.len(), "minecraft:experience_orb");
        // ItemPickupParticle: the render state extracted at partial tick 1.
        let taken = self.pickups.live.iter().filter_map(|p| match &p.taken {
            // The taken orb is frozen, but its pose history follows the pickup
            // flight so `position_at(partial)` lands on the drawn position.
            pickups::Taken::Orb(o) => Some(orb_draw::OrbFrame {
                orb: o,
                at: pickups::position(p, alpha),
                previous: pickups::position(p, 0.0),
                position: pickups::position(p, alpha),
                partial: 1.0,
            }),
            _ => None,
        });
        self.orb_geometry(camera, taken, None, out);
        self.mark_entity(out.len(), "minecraft:elder_guardian");
        self.elder_apparition_geometry(alpha, out);
        if self.mod_clear_particles.get() {
            self.apply_mod_particle_clear();
            out.truncate(first);
            self.particle_quads.clear();
            {
                let mut frame = self.skin_frame.borrow_mut();
                frame.truncate(skin);
                frame.outline_jobs.truncate(outline_jobs);
                frame.outline_vertices = outline_vertices;
            }
            // An empty run cuts the entity stage's runs back to `first` (`EntityRuns::push`).
            self.lit_particles(first..first);
            self.entity_spans.borrow_mut().truncate(spans);
            self.entity_motion.borrow_mut().truncate(motion);
            self.glowing_vertices.borrow_mut().truncate(glowing);
            return;
        }
        self.mark_motion(out.len(), 0);
        self.mark_stage(out.len(), "NONE");
    }

    /// `ServerLevel.destroyBlockProgress`: breaker `breaker`'s crack on `pos`
    /// (0..=9, anything else takes it away), for every other player strictly
    /// within 32 blocks (`distSqr < 1024.0`).
    pub(super) fn server_destroy_block_progress(
        &mut self,
        breaker: i32,
        pos: [i32; 3],
        progress: i32,
    ) {
        self.destroy_block_progress(breaker, pos, progress);
        if let Some(host) = self.lan.as_ref() {
            // Vanilla leaves out the breaker itself (`player.getId() != id`).
            let except = host
                .hub
                .guests
                .iter()
                .find(|g| g.entity_id == breaker)
                .map(|g| g.conn);
            host.hub.broadcast_near(
                [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])],
                32.0,
                &horizon_protocol::packets::play::Clientbound::BlockDestruction(
                    horizon_protocol::packets::play::BlockDestruction {
                        id: breaker,
                        pos,
                        progress: if (0..10).contains(&progress) {
                            progress as u8
                        } else {
                            255
                        },
                    },
                ),
                except,
            );
        }
    }

    /// The mob hit along the view, the distance to it and the point the ray
    /// met its box at, measured from the mob's feet (`EntityHitResult
    /// .getLocation() - entity.position()`, the interact packet's location).
    fn mob_hit(&self) -> Option<(usize, f64, [f64; 3])> {
        if let Some(hit) = self.tick_mob {
            // The tick's pick was cached before its clicks ran: a mob one of them discarded
            // (a fish in a bucket, whose entry the creature pass drops only at the tick's
            // end) is gone from the level at once, as `Entity.discard` leaves it in vanilla,
            // so a later click this tick finds nothing, not the cached hit.
            return hit.filter(|(i, _, _)| self.mobs.get(*i).is_some_and(|m| !m.removed));
        }
        self.mob_hit_within(self.entity_interaction_range())
    }
    /// [`Game::mob_hit`] out to `reach` instead of the entity interaction range
    /// (`ProjectileUtil.getHitResultOnViewVector` with another range).
    pub(super) fn mob_hit_within(&self, reach: f64) -> Option<(usize, f64, [f64; 3])> {
        let (eye, dir) = self.aim()?;
        // ProjectileUtil.getEntityHitResult also skips whatever shares the
        // camera entity's root vehicle chain: resolve that root and the
        // passenger links once for the whole pick.
        let camera_root = self.camera_root_vehicle();
        let parents = self.vehicle_parents(camera_root);
        // Only the mob a mod aimed the crosshair at, if it did.
        let range = self.crosshair_mobs();
        pick_entity::pick_mob_within(
            self.mobs.get(range.clone())?,
            eye,
            dir,
            reach,
            [self.riding, self.remote_camera_id()],
            camera_root,
            &|id| parents.get(&id).copied(),
        )
        .map(|(i, distance, at)| (range.start + i, distance, at))
    }
    /// `Player.isSweepAttack` with the player's speed as it is, then
    /// `native_sweep_attack`, on either side: whether the hit on `target` sweeps.
    pub(super) fn sweep_decision(&mut self, scale: f32, crit: bool, target: &str) -> bool {
        let Some(p) = self.player.as_ref() else {
            return false;
        };
        let sword = self.held().is_some_and(|s| {
            let vanilla = self
                .res
                .items()
                .item_tags
                .get("minecraft:swords")
                .is_some_and(|tag| tag.contains(&*s.item));
            self.stack_can_perform(s, item_abilities::ability::SWORD_SWEEP, vanilla)
        });
        let vanilla = p.is_sweep_attack(scale, crit, sword);
        let (mut sweeping, mut canceled) = (vanilla, false);
        // `setCanceled` skips later mods and keeps the current `sweeping`.
        self.native_sweep_attack(target, vanilla, &mut sweeping, &mut canceled);
        sweeping
    }
    /// `Player.attack`'s `isSweepAttack`, decided before the hit as vanilla does
    /// (`crit`: the hit on a living target is critical): where the sweep plays,
    /// none without one. Reads the charge, so before the hit resets it.
    pub(super) fn sweep_before_hit(&mut self, target: &str, crit: bool) -> Option<[f64; 3]> {
        let scale = self.attack_strength_scale();
        self.sweep_attack_position(scale, crit, target)
    }
    /// `Player.attack`'s sounds when a vehicle takes the hit (it always does, and
    /// can't be hit critically): knockback when sprinting at full strength, then
    /// strong or weak, or the `sweep` decided before the hit around the vehicle's
    /// box `area`. Before the hit resets the charge (`Player.onAttack`).
    pub(super) fn vehicle_attack_sounds(
        &mut self,
        area: Aabb,
        sweep: Option<[f64; 3]>,
        magic: Option<i32>,
    ) {
        self.attack_effects(area, sweep, None, false, mace::Spared::Nothing, magic);
    }
    /// A mob explosion (`ServerLevel.explode` with `ExplosionInteraction.MOB`:
    /// blocks are kept without mobGriefing, else the mob_explosion_drop_decay
    /// rule picks decay). Mods are asked through `can_entity_grief` for
    /// `source`, the exploding entity (the rule alone without one).
    fn explode_with(
        &mut self,
        source: Option<u32>,
        center: [f64; 3],
        radius: f32,
        fire: bool,
        blast: explosion::ExplosionSource,
    ) -> Result<()> {
        let interaction = if !self.can_entity_grief(source) {
            explosion::BlockInteraction::Keep
        } else {
            self.destroy_type(horizon_client::gamerules::vanilla::MOB_EXPLOSION_DROP_DECAY)
        };
        self.server_explode_from(center, radius, interaction, fire, blast)
    }
    /// Copies of a save batch carrying its live block entities and save data.
    fn with_entities<'a>(
        &self,
        chunks: impl IntoIterator<Item = &'a Arc<horizon_client::chunk::Chunk>>,
    ) -> Vec<Arc<horizon_client::chunk::Chunk>> {
        let mut chunks = horizon_client::save::chunks_with_revised_block_entities(
            chunks,
            &self.world.block_entities,
            &self.world.block_names,
        );
        self.attach_save_data_batch(&mut chunks);
        chunks.into_iter().map(Arc::new).collect()
    }
    fn tick_mobs(&mut self) -> Result<()> {
        self.sync_mob_death_protection();
        self.tick_creatures()?;
        if !self.entity_attachments.is_empty() {
            self.prune_entity_attachments();
        }
        self.native_mobs_equipment();
        self.tick_equipment_attributes();
        self.position_rider();
        self.tick_player_stat_counters();
        self.tick_scoreboard();
        self.load_bossbars();
        self.tick_worldborder();
        self.tick_subtitles();
        self.spawn_phantoms();
        self.tick_advancements();
        self.tick_player_model();
        Ok(())
    }

    #[cfg(test)]
    fn finish_open_world(&mut self, prepared: world_loading::PreparedWorld) -> Result<()> {
        self.finish_open_world_with_sync(prepared, None)
    }

    fn finish_open_world_with_sync(
        &mut self,
        prepared: world_loading::PreparedWorld,
        sync: Option<lan::sync::SyncPreload>,
    ) -> Result<()> {
        self.reset_tutorial();
        // Another world: its generator, not the last one's Density line.
        self.debug_density.borrow_mut().clear();
        let world_loading::PreparedWorld {
            save_root,
            shapes,
            level,
            world,
            biomes,
            streaming,
            save,
            session_lock,
            rand_sequences,
            locator,
            loot,
            registry_files,
            owner_migration,
        } = prepared;
        self.server_loot = loot;
        let dim = Dim::from_id(&level.dimension);
        self.level_shapes = shapes;
        self.world_root = save_root.clone();
        // The root moves before the prepared level is installed. Until then a
        // final save must not run: the lock below only marks tag tables.
        self.world_adopted = false;
        self.owner_migration = owner_migration;
        // Saves and chunk readers share the same placeholder IDs.
        self.world_biomes = Some(biomes);
        self.world_biomes_base = self.world_biomes.clone();
        horizon_client::crash::set_detail(
            "World",
            format!("{} ({})", level.name, save_root.display()),
        );
        self.end.set_locator(locator);
        self.share_spawn_conditions();
        self.score = Default::default();
        let stack = startup::time("open.datapacks", || match registry_files {
            Some(files) => self.open_world_datapacks_with(&level.enabled_features, Some(files)),
            None => self.open_world_datapacks(&level.enabled_features),
        })?;
        if let Some(tables) = &self.world_tables {
            for id in [
                "minecraft:overworld",
                "minecraft:the_nether",
                "minecraft:the_end",
            ]
            .into_iter()
            .chain(self.level_shapes.extra().iter().map(|level| level.id))
            {
                if let Ok(key) = horizon_core::LevelKey::parse(id) {
                    tables.bound.publish_level(key);
                }
            }
        }
        let root = self.options.resources.clone();
        self.invalidate_tagged_shader_ids();
        self.damage_tag_generation = self.damage_tag_generation.wrapping_add(1);
        // A code-mod switch can have rebuilt the root since `Game::new`.
        self.structure_spawns = horizon_client::mobs::spawn_selection::StructureSpawns::load(&root);
        // Native tag reads use the lock to tell that the tag tables are ready; refresh loop tags.
        self.session_lock = Some(session_lock);
        self.bind_parts()?;
        self.refresh_recipe_property_context();
        let sync_step = startup::step("open.sync_data");
        // Keep the no-pack preload; a world's packs replace it atomically (reloads keep sync).
        lan::sync::open_world_sync_data(
            &self.options.resources,
            &self.res.core.item_data,
            &pack_files(&self.world_tables),
            &self.health_resources.damage,
            self.world_biomes.clone().filter(|b| b.has_packs()),
            self.world_tables
                .as_ref()
                .map(|tables| tables.bound.files.clone()),
        )
        .map_err(|e| world_loading::OpenFailure::DataPacks(format!("world registries: {e}")))?;
        drop(sync_step);
        // Warm this world's pack-aware loot data before gameplay can unpack
        // a container's pending table on its first inventory access.
        startup::time("open.loot", || self.load_server_loot());
        let data_step = startup::step("open.saved_data");
        // MinecraftServer's constructor reads CustomBossEvents before any
        // server event.
        self.bosses = Default::default();
        self.load_bossbars();
        // ServerLevel's constructor reads its Raids saved data before any
        // server event; their randoms are seeded on the first raid tick.
        if self.remote.is_none() {
            self.read_raids();
        }
        // Adopt the no-pack preload before mod hooks below call `registry_sync()`;
        // otherwise `sync_data` misses the cache and builds network recipes twice (#25257).
        // No earlier: it waits for the preload, which has the work above to finish beside.
        if let Some(sync) = sync {
            horizon_client::spans::startup::time("server.sync_adopt", || {
                sync.adopt(&pack_files(&self.world_tables))
            });
        }
        self.announce_data_bound(mod_api::TagsUpdateCause::ServerDataLoad { reload: false });
        self.announce_loot_tables_all_loaded(false);
        self.resolve_enchantment_answers();
        self.resolve_enchant_particles();
        self.announce_data_maps_updated(mod_api::DataMapsUpdateCause::ServerReload);
        self.sync_recipe_content();
        reset_world_progress(&mut self.adv, &mut self.stats);
        self.prefetch_advancement_tree(&stack);
        drop(data_step);
        let install_step = startup::step("open.install");
        self.restore_player_state = true;
        self.rand_sequences = rand_sequences;
        // ServerLevel.getWorldBorder: the level in place reads its own saved
        // border when it is made, before any command (the parked levels read
        // theirs in `open_level`).
        self.border = self.load_border(dim);
        self.set_mode_id(level.mode());
        self.previous_mode = level.previous_game_mode.map(game_mode::mode_from_id);
        let mut level = level;
        level.drop_undecodable_items(&self.items().component_registry);
        let mut inventory = self.load_saved_inventory(&level);
        if self.creative && level.inventory.is_empty() && level.position.is_none() {
            for (i, name) in [
                "minecraft:grass_block",
                "minecraft:stone",
                "minecraft:oak_planks",
                "minecraft:glass",
                "minecraft:torch",
                "minecraft:oak_log",
                "minecraft:chest",
                "minecraft:furnace",
                "minecraft:diamond_pickaxe",
            ]
            .iter()
            .enumerate()
            {
                inventory[i] = Some(ItemStack::new(name, 1));
            }
        }
        let (yaw, pitch) = self
            .options
            .look
            .unwrap_or((level.rotation[0], level.rotation[1]));
        self.yaw = yaw;
        self.pitch = pitch;
        self.selected = level.selected_slot.clamp(0, 8) as usize;
        self.streaming = streaming;
        self.share_emergency(&self.streaming);
        self.world = world;
        self.inventory = inventory;
        self.save = self.with_profession_save_snapshot(save);
        // Without the command export there are no tables yet: a world of its own makes them here,
        // so that its chunks have the registry from the first read.
        let tables =
            if self.options.execution_role.is_client() {
                self.save.tables.get()
            } else {
                Some(self.save.tables.get_or_init(|| {
                    Arc::new(horizon_client::save::SaveTables::new(&self.pack.assets))
                }))
            };
        if let Some(tables) = tables {
            tables.install_component_item_tags(&self.ui.registries.item_tags);
            tables.install_saved_item_registry(self.items().component_registry.clone());
        }
        // MinecraftServer.prepareLevels: the saved tickets come back.
        self.tickets = if self.options.execution_role.is_client() {
            Default::default()
        } else {
            horizon_client::ticket_levels::ChunkTickets::with_saved_portal(
                self.save.load_portal_tickets(),
            )
            .with_travel_only_tickets(self.exploits.disable_vanilla_chunk_loaders)
        };
        // The ride the player's file names, once the vehicle is in the world.
        self.pending_vehicle = level.root_vehicle;
        self.level = level;
        self.cmds.waypoint_icons.clear();
        if let Some(icon) = Self::waypoint_icon_from_saved(self.level.player_extra.as_ref()) {
            self.cmds
                .waypoint_icons
                .insert(commands::Target::Player, icon);
        }
        // `WorldLoader`: the selection `configurePackRepository` made is the world data's.
        self.record_pack_selection();
        self.check_mod_mismatch();
        self.world_adopted = true;
        // ServerRecipeBook.loadUntrusted: recipes the manager does not have are dropped.
        let index = &world_stations!(self).recipe_index;
        let book = &mut self.level.recipe_book;
        book.recipes.retain(|r| index.contains(r));
        book.to_be_displayed.retain(|r| index.contains(r));
        self.enter_opened_dim(dim);
        self.audio.set_world(dim.id());
        // LevelStorageAccess.getIconFile: this save's icon.png is what the
        // Select World list shows.
        self.world_icon = Some(WorldIcon {
            path: save_root.join("icon.png"),
            last_attempt: None,
        });
        let wg = self.level.world_gen(&save_root);
        self.world_flat = wg.is_some_and(|w| w.preset == horizon_client::save::WorldPreset::Flat);
        self.world_debug = wg.is_some_and(|w| w.preset == horizon_client::save::WorldPreset::Debug);
        self.block_ticks = self.levels.new_ticks(self.level.seed as i32);
        // The level's alias reaches its ticks at once, before a level-load handler schedules any.
        self.block_ticks
            .set_alias(self.world.chunks.alias().clone());
        self.tick_chunks.clear();
        self.clear_entities();
        self.player = None;
        // LivingEntity.readAdditionalSaveData: the sleeper comes back in
        // its bed; `tick_sleep` wakes it if the bed is gone.
        self.sleeping = self.level.sleeping_pos;
        self.sleep_timer = 0;
        self.player_beds.clear();
        // The restored bed joins the beds `free_left_beds` frees on waking,
        // as `lie_in_bed` registered it when the sleeper first lay down;
        // without this the saved bed stays occupied (and a straw bed
        // unbroken) after the restored sleeper gets up.
        if let Some(head) = self.sleeping {
            self.occupy_bed(head);
        }
        self.spawn = None;
        self.respawn_config = self
            .level
            .respawn_elsewhere
            .as_ref()
            .map(respawn_anchor::RespawnConfig::from_saved);
        self.spawn_origin = None;
        self.spawn_hook_fired = false;
        self.spawn_hook_cancelled = false;
        self.spawn_spiral = Default::default();
        self.player_spawn = None;
        self.creatures.reset_trader();
        self.creatures.cat = Default::default();
        self.creatures.custom_spawners.clear();
        self.portals = Default::default();
        self.experience = Experience {
            level: self.level.xp_level,
            progress: self.level.xp_progress,
            total: self.level.xp_total,
            score: self.level.score,
        };
        self.restore_effects();
        self.mining = None;
        self.container = None;
        let kinds = std::mem::take(&mut self.be_anims.kinds);
        self.be_anims = horizon_client::block_entity_anim::BlockEntityAnims {
            kinds,
            ..Default::default()
        };
        self.carried = None;
        self.using = None;
        self.set_screen(Screen::Playing);
        self.hide_title();
        self.clear_lod_for_world_entry();
        self.pending_uploads.clear();
        if let Some(r) = self.renderer.as_mut() {
            r.clear_sections(self.world.layout());
        }
        self.apply_settings();
        let facts = self.dimension_type_of(dim);
        self.streaming.sky_light = facts.height.has_skylight;
        self.streaming.nether_shading =
            facts.cardinal_light == horizon_world::dimension_type::CardinalLight::Nether;
        drop(install_step);
        startup::time("open.world_state", || self.load_world_state())?;
        self.native_world_opened(dim);
        startup::time("open.portal_levels", || self.open_saved_portal_levels())
    }
    /// The world's memory went back to the allocator with it, but mimalloc hands a heap's free
    /// pages back only when that heap's own thread collects (`heap.c:191`: `mi_collect` collects
    /// the calling thread's heap and no other's), and nothing asks a worker that is between jobs.
    /// A quit to the title therefore kept the closed world's pages: measured on this machine,
    /// +576 MB of committed memory over a fresh title, of which the heap census could name only
    /// 2.4 MB - the pages were free and nobody's thread had looked at them.
    ///
    /// Asked at the close: every worker gives back what its own heap holds free within
    /// `horizon_threads::RELEASE_POLL`, and this thread's forced collect frees the free spans of
    /// the arenas and the segments the exited server thread left behind. Measured effect on the
    /// same run: +449 MB instead of +576 (three runs each, spread under 5 MB).
    ///
    /// Asking again later, once the title is up, measured *worse* (+583 MB with a repeat every
    /// three seconds, +593 with one repeat after ten): the forced collect on this thread pulls
    /// the abandoned segments into its own heap, where they stop being reclaimable. One ask, at
    /// the close, is both the cheaper and the better point.
    ///
    /// The world also holds things a fresh title does not: the shared worldgen bundle, the loot
    /// tables (the next world's preload reads both again), the light scratch pool, and the End
    /// state's locator, which is the last live reference to the bundle after the streaming and the
    /// server thread let go. They are dropped here, before the heaps collect (#19332).
    pub(super) fn give_back_memory_after_world_close(&mut self) {
        self.release_when_settled = false;
        self.release_last_unload = None;
        self.release_after_join = None;
        self.applied_far_distance = 0;
        // Dropped before forgetting the cache, or the bundle outlives the world.
        self.end.set_locator(None);
        if !self.options.split_guest {
            growth::forget_live_features(&self.res);
            horizon_client::vanillagen::forget_shared_data();
            horizon_client::structure_blocks::forget_loot_data();
            world_loading::world_data_released();
            horizon_client::light::release_scratch();
            if self.integrated.is_none() && self.remote.is_none() && self.world.chunks.is_empty() {
                horizon_client::chunk::clear_shared_uniform();
            }
        }
        horizon_threads::release_everywhere();
    }
    fn finish_close_world(&mut self) -> Result<()> {
        self.drawn_swing = Default::default();
        self.ambience.clear(&mut self.audio);
        // updateLevelInEngines(null): every sound stops; the music manager
        // lets go of its track.
        self.stop_audio_for_close();
        if self.remote.is_some() {
            self.world_icon = None;
            return self.leave_server(None);
        }
        self.close_udp_sockets();
        // The save screen has finished every write before releasing storage.
        self.ui.dispatcher = Default::default();
        self.server_loot.set(None);
        self.set_server_items(None);
        if let Err(error) = self.world_writes.flush() {
            log::warn!("Horizon: an autosave's level.dat did not reach the disk: {error}");
        }
        self.world_writes.clear_error();
        // Every write is finished: a failed guest file or a deferred "saved" of this world must
        // not carry into the next one.
        self.player_autosaves = Default::default();
        self.pending_autosave_notification = false;
        self.session_lock = None;
        self.clear_world_parts();
        self.world_adopted = false;
        self.world_icon = None;
        horizon_client::crash::clear_detail("World");
        self.debug_charts.reset();
        self.boss_overlay.reset();
        // GameRenderer.resetData (Minecraft.clearClientLevel).
        self.item_activation.reset();
        self.kept_block_entities.get_mut().clear();
        self.mod_view_distances.take();
        self.mod_block_draws.take();
        self.bosses = Default::default();
        // The window's streaming keeps the world's generator (and the shared
        // worldgen bundle) alive; the empty generator lets them go (#19332).
        self.forget_streaming_terrain();
        self.world = Game::world_for_mods(self.res.facts().air, 0);
        self.level_shapes = Default::default();
        self.player = None;
        self.native_camera_frame = None;
        // `LocalPlayer`'s constructor: `KeyMapping.resetToggleKeys`, so a sneak or sprint toggled
        // in this world is not still on in the next one.
        self.reset_toggle_keys();
        self.sleeping = None;
        self.sleep_timer = 0;
        self.player_beds.clear();
        self.clear_entities();
        self.set_screen(Screen::Playing);
        self.clear_lod();
        self.lod_first_load = false;
        self.pending_uploads.clear();
        if let Some(r) = self.renderer.as_mut() {
            r.release_world_memory(self.world.layout());
        }
        horizon_client::lan::conn::forget_shared_frames();
        horizon_client::structure_blocks::forget_loot_data();
        horizon_client::vanillagen::forget_shared_data();
        // Clear sync data (registries, dialog tags) so dialogs don't leak
        // between worlds.
        lan::sync::forget_sync_data();
        lan::sync::forget_server_sources();
        let mut title = self
            .new_title(std::env::current_dir()?.join("saves"))
            .with_user(|| self.options.player_name());
        title.last_server = self.settings.file.string("lastServer");
        title.skip_multiplayer_warning = self.settings.file.bool("skipMultiplayerWarning");
        self.show_title(title);
        self.capture(false);
        self.give_back_memory_after_world_close();
        Ok(())
    }
    /// Let go of every entity of the level (saved first): the next world
    /// opened must not inherit them, nor save them as its own.
    pub(super) fn clear_entities(&mut self) {
        self.clear_pending_mob_actions();
        self.stand_draws.get_mut().clear();
        self.mobs.clear();
        self.last_hurt_by_player.clear();
        self.dropped.clear();
        self.orbs.clear();
        self.orb_grid.invalidate();
        self.creatures.projectiles.clear();
        self.falling.clear();
        self.transient_blocks.clear();
        self.tnts.clear();
        self.boats.clear();
        self.carts.clear();
        self.armor_stands.clear();
        self.cushions.clear();
        self.item_frames.clear();
        self.paintings.clear();
        self.others.clear();
        self.dragon.discard();
        self.crystals.clear();
        self.breath_clouds.clear();
        self.tridents.clear();
        self.rockets.clear();
        self.bolts.clear();
        self.clear_client_particles();
        self.riding = None;
        self.persist = Default::default();
        self.missing_professions.clear();
        self.entity_attachments.clear();
        self.clear_remote_objects();
        self.clear_remote_projectiles();
        self.levels.clear();
        self.entity_vertices.clear();
        self.see_through_vertices.clear();
        self.glowing_vertices.get_mut().clear();
        self.shadow_only_vertices.get_mut().clear();
        self.clear_entity_marks();
        self.skin_models
            .borrow_mut()
            .restart(&mut self.skin_frame.borrow_mut());
        self.skin_frame.borrow_mut().clear_draws();
    }
    /// Voxel traversal that also stops at fluid source blocks (bucket pick).
    fn pick_fluid(&self) -> Option<Hit> {
        use horizon_core::geometry::{Vec3, traverse_blocks};
        let (origin, dir) = self.view_aim()?;
        let reach = self.reach();
        let end: [f64; 3] = std::array::from_fn(|i| origin[i] + dir[i] * reach);
        let [start, end] = [origin, end].map(|p| Vec3::new(p[0], p[1], p[2]));
        // The block before, for the face the ray enters by. `BlockGetter.traverseBlocks`
        // visits the block the ray starts in first: the eyes' own water, under water (#3787).
        let mut last: Option<[i32; 3]> = None;
        let hit = traverse_blocks(start, end, 1_000_000, |p| {
            let b = [p.x, p.y, p.z];
            let state = self.world.block(b[0], b[1], b[2]);
            let f = self.res.facts().get(state);
            let entered = last
                .replace(b)
                .map(|l| std::array::from_fn(|i| l[i] - b[i]));
            if f.fluid != Fluid::None && f.fluid_level == 8 && !f.fluid_falling {
                // `BlockGetter.clip` tests the fluid's shape along with the block's outline
                // (`pick`'s hit, which the callers compare): a ray through the gap of
                // waterlogged bars or a fence stops at the water in it.
                let height = self.fluid_shape_height(state, b);
                let Some(face) = entered else {
                    let (face, point) = clip_start_source(origin, dir, reach, b, height)?;
                    return Some(Hit {
                        pos: b,
                        face,
                        point,
                        // A start in the shape hits at the eyes.
                        inside: point == origin,
                    });
                };
                let [x, y, z] = b.map(f64::from);
                let shape = [x, y, z, x + 1.0, y + height, z + 1.0];
                outline_stop(origin, dir, reach, b, face, || vec![shape])
            } else if !self.res.facts().is_air(state) && f.fluid == Fluid::None {
                // `ClipContext.Block.OUTLINE`: the ray stops at the block's
                // outline, not its cell; it passes through the empty part
                // of a torch, a fence or a flower to the water behind.
                outline_stop(origin, dir, reach, b, entered?, || self.outline_boxes(b))
            } else {
                None
            }
        });
        hit.ok().flatten()
    }
    /// How tall the fluid's `FlowingFluid.getShape` is at `pos`. The game keeps the shape of
    /// each fluid state's first query, so a source first met under more water stays a whole
    /// block tall in the open, and one first met in the open stays 8/9 tall under water.
    fn fluid_shape_height(&self, state: BlockStateId, pos: [i32; 3]) -> f64 {
        use horizon_client::motion::{FluidClip, FluidRayProvider};
        let fluids = &self.res.motion().fluids;
        let mut clip = FluidClip {
            world: &self.world,
            fluids: fluids.states(),
            water_tag: None,
            shapes: &fluids.shapes,
        };
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        clip.fluid_shape(fluids.fluid(state), at)
            .map_or(0.0, |shape| shape.max(horizon_core::geometry::Axis::Y))
    }
    /// The cauldron at `pos`, and whether water is above it
    /// (`CauldronInteractions.isUnderWater`).
    pub(super) fn cauldron_at(
        &self,
        pos: [i32; 3],
    ) -> Option<(horizon_world::chunk::BlockState, bool)> {
        let registry = self.pack.assets.registry;
        let id = self.world.block(pos[0], pos[1], pos[2]);
        let state = registry
            .state(id)
            .filter(|s| cauldron_interactions::snapshot().contains_block(&s.name))
            .cloned()?;
        let above = self.world.block(pos[0], pos[1] + 1, pos[2]);
        let under_water = cauldrons::is_under_water(self.res.facts(), above);
        Some((state, under_water))
    }

    /// What `BlockTransformer.transformBlock` would do with a held axe, hoe
    /// or shovel on the block at `pos`, without doing it: the new state, its
    /// sound, loot table, the durability it costs, its particle, its
    /// transform type, the loot's drop strategy, whether using it consumes
    /// it, and whether the new state is adjusted to its neighbours.
    pub(super) fn block_transform(
        &self,
        stack: &ItemStack,
        hit: &Hit,
    ) -> Option<(
        BlockStateId,
        String,
        Option<String>,
        u32,
        String,
        String,
        String,
        bool,
        bool,
    )> {
        let blocking = self
            .offhand
            .as_ref()
            .is_some_and(|s| self.blocks_attacks(s).is_some())
            && !self.keys.held(Mapping::Sneak);
        self.block_transform_in(
            stack,
            hit,
            TransformContext {
                world: &self.world,
                player: self.player.is_some().then(|| self.own_entity_id() as u32),
                hand: self.hand,
                blocking,
                simulated: false,
            },
        )
    }

    fn block_transform_in(
        &self,
        stack: &ItemStack,
        hit: &Hit,
        context: TransformContext<'_>,
    ) -> Option<(
        BlockStateId,
        String,
        Option<String>,
        u32,
        String,
        String,
        String,
        bool,
        bool,
    )> {
        use horizon_client::block_transform::Around;
        let TransformContext {
            world,
            player,
            hand,
            blocking,
            simulated,
        } = context;
        let Hit { pos, face, .. } = *hit;
        struct Column<'g, 'a> {
            game: &'g Game<'a>,
            world: &'g World,
            registry: &'g horizon_world::registry::BlockRegistry,
            pos: [i32; 3],
        }
        impl Column<'_, '_> {
            fn at(&self, o: [i32; 3]) -> [i32; 3] {
                std::array::from_fn(|i| self.pos[i] + o[i])
            }

            fn id(&self, o: [i32; 3]) -> BlockStateId {
                let [x, y, z] = self.at(o);
                self.world.block(x, y, z)
            }
        }
        impl Around for Column<'_, '_> {
            fn state(&self, o: [i32; 3]) -> horizon_world::chunk::BlockState {
                self.registry.state(self.id(o)).cloned().unwrap_or_else(|| {
                    horizon_world::chunk::BlockState {
                        name: "minecraft:air".into(),
                        properties: Default::default(),
                    }
                })
            }

            fn pos(&self) -> [i32; 3] {
                self.pos
            }

            fn height_bounds(&self) -> (i32, i32) {
                (self.world.shape.min_y, self.world.shape.height)
            }

            fn biome(&self, o: [i32; 3]) -> Option<String> {
                self.game.biome_name_at_block(self.at(o))
            }

            fn biome_in_tag(&self, o: [i32; 3], tag: &str) -> bool {
                self.biome(o)
                    .is_some_and(|biome| self.game.biome_matches(&format!("#{tag}"), &biome))
            }

            fn solid(&self, o: [i32; 3]) -> bool {
                self.game.res.behaviours().is_solid(self.id(o))
            }

            fn replaceable(&self, o: [i32; 3]) -> bool {
                self.game.res.behaviours().is_replaceable(self.id(o))
            }

            fn has_sturdy_face(&self, o: [i32; 3], direction: &str) -> bool {
                use mod_api::BlockFace;
                let face = match direction {
                    "down" => BlockFace::Down,
                    "up" => BlockFace::Up,
                    "north" => BlockFace::North,
                    "south" => BlockFace::South,
                    "west" => BlockFace::West,
                    _ => BlockFace::East,
                };
                native_entity_refs::face_sturdy_in(
                    self.world,
                    self.game.res.behaviours(),
                    self.game.res.collision(),
                    self.id(o),
                    self.at(o),
                    face,
                    mod_api::SupportType::Full,
                )
                .unwrap_or(false)
            }

            fn would_survive(&self, state: &horizon_world::chunk::BlockState, o: [i32; 3]) -> bool {
                let Ok(state) = self.registry.resolve(state) else {
                    return false;
                };
                let game = self.game;
                let view = native_level_world::RainView {
                    world: self.world,
                    facts: game.res.facts(),
                    biomes: world_biomes!(game),
                    dimension: game.dim.level(),
                    raining: false,
                    random: horizon_core::random::LegacyRandom::new(0),
                };
                let ticks = horizon_world::level::Ticks::default();
                let [x, y, z] = self.at(o);
                let pos = horizon_core::position::BlockPos::new(x, y, z);
                game.res
                    .behaviours()
                    .can_survive_read(&view, &ticks, pos, state)
            }

            fn unobstructed(&self, o: [i32; 3]) -> bool {
                let [x, y, z] = self.at(o).map(f64::from);
                let shape = horizon_core::geometry::VoxelShape::block().moved(Vec3::new(x, y, z));
                horizon_world::entity_obstruction::is_unobstructed(
                    &mut BuildingObstruction(self.game.building_blocker_boxes()),
                    None,
                    &shape,
                )
                .unwrap_or(false)
            }
        }
        let id = self
            .items()
            .get(&stack.item)?
            .block_transformer
            .as_deref()?;
        // playerHasBlockingItemUseIntent: a shield in the off hand is raised
        // instead, unless sneaking.
        if blocking {
            return None;
        }
        let face_name = match face {
            [0, -1, 0] => "down",
            [0, 1, 0] => "up",
            [0, 0, -1] => "north",
            [0, 0, 1] => "south",
            [-1, 0, 0] => "west",
            _ => "east",
        };
        let registry = self.pack.assets.registry;
        let block = world.block(pos[0], pos[1], pos[2]);
        let around = Column {
            game: self,
            world,
            registry,
            pos,
        };
        let vanilla = self
            .transformers()
            .apply(self.items(), registry, id, face_name, &around)
            .map(|(_, t, state)| (t, state))
            .or_else(|| {
                // `DataMapHooks.appendDatamapTransformers`: appenders after the
                // transformer's own list, then transformables.
                self.block_transform_appenders()?.apply(
                    self.items(),
                    registry,
                    id,
                    face_name,
                    &around,
                )
            })
            .or_else(|| {
                // `DataMapHooks.getAllTransformers`: the data map's after vanilla's.
                self.transformables()?
                    .apply(self.items(), registry, id, face_name, &around)
            })
            .and_then(|(t, state)| Some((registry.resolve(&state).ok()?, t)));
        let result = |new, t: &horizon_client::block_transform::Transform| {
            (
                new,
                t.sound.clone(),
                t.loot.clone(),
                t.damage,
                t.particle.clone(),
                t.transform_type.clone(),
                t.drop_strategy.clone(),
                t.consume_on_use,
                t.update_from_neighbors,
            )
        };
        let mapped = self.axe_mapped(id, block);
        if mod_api::__private::mods().is_empty() {
            if let Some((new, ability)) = mapped {
                return Some(Self::tool_ability_result(new, ability));
            }
            let (new, t) = vanilla?;
            return Some(result(new, t));
        }
        use mod_api::ToolAbility::*;
        let actions: &[_] = match id {
            "minecraft:axe" => &[AxeStrip, AxeScrape, AxeWaxOff],
            "minecraft:shovel" => &[ShovelFlatten],
            "minecraft:hoe" => &[HoeTill],
            _ => return vanilla.map(|(new, t)| result(new, t)),
        };
        for &ability in actions {
            let mut state = match mapped {
                Some((new, from)) => (from == ability).then_some(new),
                None => vanilla
                    .as_ref()
                    .and_then(|(state, t)| vanilla_tool_state(id, &t.particle, ability, *state)),
            };
            let matches_vanilla = state.is_some() && mapped.is_none();
            let mut cancel = false;
            let tool = mod_api::ToolUse::from(mod_api::__private::built::ToolUse {
                player,
                hand,
                pos,
                face,
                click: hit.point,
                ability,
                simulated,
            });
            self.mod_tool_modification(stack, block, &tool, &mut state, &mut cancel);
            if cancel {
                return None;
            }
            if let Some(new) = state {
                if matches_vanilla {
                    let (_, t) = vanilla?;
                    return Some(result(new, t));
                }
                return Some(Self::tool_ability_result(new, ability));
            }
        }
        None
    }
    /// `BlockTransformer.transformBlock` for a held axe, hoe or shovel.
    fn use_block_transformer(&mut self, stack: &ItemStack, hit: &Hit) -> Result<bool> {
        let pos = hit.pos;
        let face = hit.face;
        let Some((
            new,
            sound,
            loot,
            damage,
            particle,
            transform_type,
            drop_strategy,
            consume_on_use,
            update_from_neighbors,
        )) = self.block_transform(stack, hit)
        else {
            return Ok(false);
        };
        // BlockTransformer.transformBlock: ITEM_USED_ON_BLOCK before the swap,
        // the provided state adjusted to its neighbours when asked, then the
        // loot table's drops, all before the block changes.
        self.trigger_block("minecraft:item_used_on_block", pos, stack);
        let new = if update_from_neighbors {
            self.with_level(|b, level, ticks| {
                b.update_from_neighbour_shapes(
                    level,
                    ticks,
                    BlockPos::new(pos[0], pos[1], pos[2]),
                    new,
                )
            })
        } else {
            new
        };
        if let Some(table) = &loot {
            let state = self.world.block(pos[0], pos[1], pos[2]);
            let mut drops = self.sequence_loot_block(table, table, Some(stack), state);
            let origin = pos.map(|c| f64::from(c) + 0.5);
            let player = Some(self.native_acting_id());
            self.native_use_drops(
                table,
                origin,
                Some((pos, state)),
                None,
                player,
                Some(stack),
                &mut drops,
            );
            for drop in drops {
                if drop_strategy == "clicked_face" {
                    self.pop_resource_from_face(pos, face, drop);
                } else {
                    self.pop_resource(pos, drop);
                }
            }
        }
        let old = self.world.block(pos[0], pos[1], pos[2]);
        self.level_set(pos, new)?;
        // BlockTransformer.TransformParticle.send.
        self.transform_particle(&particle, pos);
        // `Level.playSound(player, pos, sound, SoundSource.BLOCKS, 1, 1)`: the
        // actor's client already played the strip/scrape/till sound in
        // `predict_item_on_block` (#4681); the others hear it on Blocks.
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 0.5,
            f64::from(pos[2]) + 0.5,
        ];
        self.play_block_use_sound(&sound, at, 1.0);
        // ItemStack.useOn: a use that acted counts as one of the item.
        self.award_stat("used", &stack.item, 1);
        // BlockTransformer.transformBlock: a stackable held stack is consumed
        // (one, or none when the transform is not consumed on use) instead of
        // hurt; any other stack takes the transform's damage in the acting
        // hand.
        let items = self.items();
        let info = items.get(&stack.item);
        let stackable = stack.max_stack_size(items) > 1
            && !(items.stack_max_damage(stack) > 0 && stack.effective_damage(info) > 0);
        if stackable {
            if consume_on_use {
                self.consume_held();
            }
        } else {
            self.damage_held_in_slot(damage, self.acting_hand_slot());
        }
        self.post_block_game_event("minecraft:block_change", pos, self.sculk_actor(), Some(new));
        if transform_type == "copper_chest" {
            self.transform_copper_chest_neighbour(pos, old, &particle);
        }
        Ok(true)
    }
    /// `HoneycombItem.useOn`'s `Level.playSound(player, ...)`: the actor's client
    /// already played it in `predict_item_on_block`.
    fn wax_on_sound(&mut self, at: [f64; 3]) {
        self.play_block_use_sound("minecraft:item.honeycomb.wax_on", at, 1.0);
    }
    /// `BlockTransformer.transformBlock`'s `COPPER_CHEST` extra: a double
    /// chest's other half hears a block change and gets the same particle.
    fn transform_copper_chest_neighbour(
        &mut self,
        pos: [i32; 3],
        old: BlockStateId,
        particle: &str,
    ) {
        let id = old;
        let old = self.pack.assets.registry.state(id).cloned();
        let Some(old) = old else { return };
        // `BlockTransformer.transformBlock`'s `COPPER_CHEST` extra only reaches
        // a `CopperChestBlock`; ask the class, not an id ending in `copper_chest`.
        if !self
            .res
            .behaviours()
            .data(id)
            .is(horizon_world::level::classes::Class::CopperChest)
        {
            return;
        }
        let kind = old
            .properties
            .get("type")
            .map(String::as_str)
            .unwrap_or("single");
        let Some(facing) = old.properties.get("facing").map(String::as_str) else {
            return;
        };
        // `ChestBlock.getConnectedDirection`: LEFT is facing.getClockWise().
        let (dx, dz) = match (kind, facing) {
            ("left", "north") => (1, 0),
            ("left", "south") => (-1, 0),
            ("left", "west") => (0, -1),
            ("left", "east") => (0, 1),
            ("right", "north") => (-1, 0),
            ("right", "south") => (1, 0),
            ("right", "west") => (0, 1),
            ("right", "east") => (0, -1),
            _ => return,
        };
        let neighbour = [pos[0] + dx, pos[1], pos[2] + dz];
        let state = self.world.block(neighbour[0], neighbour[1], neighbour[2]);
        self.post_block_game_event(
            "minecraft:block_change",
            neighbour,
            self.sculk_actor(),
            Some(state),
        );
        self.transform_particle(particle, neighbour);
    }
    fn set_state_named(&mut self, pos: [i32; 3], name: &str, keep: &[&str]) -> Result<bool> {
        self.set_state_named_with_flags(pos, name, keep, level_flags::UPDATE_ALL)
    }
    /// `set_state_named` with the caller's `Level.setBlock` flags.
    fn set_state_named_with_flags(
        &mut self,
        pos: [i32; 3],
        name: &str,
        keep: &[&str],
        flags: i32,
    ) -> Result<bool> {
        let registry = &self.pack.assets.registry;
        let old = self.world.block(pos[0], pos[1], pos[2]);
        let Some(default) = registry.default_state(name) else {
            return Ok(false);
        };
        let mut state = registry.state(default).cloned().ok_or("state")?;
        if let Some(previous) = registry.state(old) {
            for k in keep {
                if let Some(v) = previous.properties.get(*k) {
                    state.properties.insert((*k).to_owned(), v.clone());
                }
            }
        }
        let id = registry.resolve(&state).unwrap_or(default);
        self.level_set_with_flags(pos, id, flags)?;
        Ok(true)
    }
    /// Block tool use: distinguish success, failure and fall-through for hand feedback.
    fn use_tool(
        &mut self,
        stack: &ItemStack,
        allow_block_actions: bool,
    ) -> Result<horizon_client::first_person::UseResult> {
        use horizon_client::first_person::UseResult;
        let item = stack.item.trim_start_matches("minecraft:").to_owned();
        let at = |p: [i32; 3]| {
            [
                f64::from(p[0]) + 0.5,
                f64::from(p[1]) + 0.5,
                f64::from(p[2]) + 0.5,
            ]
        };
        // BucketItem has no useOn: a guest's UseItemOn leaves it to UseItem.
        let bucket = horizon_client::items::bucket_contents(&stack.item);
        if matches!(self.guest_use, Some(GuestUse::OnBlock(_)))
            && (item == "bucket" || bucket.is_some())
        {
            return Ok(UseResult::Pass);
        }
        if item == "bucket" {
            let Some(hit) = self.bucket_hit() else {
                return Ok(UseResult::Pass);
            };
            // `BucketItem.use`: `level.mayInteract` and `mayUseItemAt`.
            if self.bucket_use_refused(hit.pos) {
                return Ok(UseResult::Fail);
            }
            let mut canceled = false;
            self.native_fill_bucket(stack, hit.pos, &mut canceled);
            if canceled {
                return Ok(UseResult::Fail);
            }
            if self.is_powder_snow(hit.pos) {
                self.pick_up_powder_snow(hit.pos)?;
                return Ok(UseResult::Success { swing: true });
            }
            // `BucketPickup.pickupBlock`: a fluid source, a waterlogged block
            // or powder snow. A block that gives nothing fails the click.
            let pos = BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]);
            let creative = self.creative;
            let Some(filled) =
                self.with_level(|b, level, ticks| b.bucket_pickup(level, ticks, pos, creative))
            else {
                return Ok(UseResult::Fail);
            };
            self.process_level_events()?;
            // `player.awardStat(Stats.ITEM_USED.get(this))`,
            // `getPickupSound` and `level.gameEvent(player, FLUID_PICKUP)`.
            self.award_stat("used", "minecraft:bucket", 1);
            let sound = if filled == "minecraft:lava_bucket" {
                "minecraft:item.bucket.fill_lava"
            } else {
                "minecraft:item.bucket.fill"
            };
            self.audio.play(sound, Some(at(hit.pos)), 1.0, 1.0);
            self.post_block_game_event(
                "minecraft:fluid_pickup",
                hit.pos,
                Some(horizon_client::mobs::Who::Player),
                None,
            );
            let filled = ItemStack::new(filled, 1);
            self.filled_result(filled.clone());
            self.trigger_item("minecraft:filled_bucket", &filled);
            return Ok(UseResult::Success { swing: true });
        }
        // BucketItem.use has its own ray, even when the crosshair hits an entity.
        if !allow_block_actions && bucket.is_none() {
            return Ok(UseResult::Pass);
        }
        let Some(hit) = self.pick() else {
            return Ok(UseResult::Pass);
        };
        let clicked = self.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
        if let Some((content, sound, mob)) = bucket {
            if self.bucket_use_refused(hit.pos) {
                return Ok(UseResult::Fail);
            }
            let target = self.bucket_target(content, &hit);
            let mut canceled = false;
            self.native_fill_bucket(stack, target, &mut canceled);
            // `mayUseItemAt(blockPos2)`: a block that refuses the fluid passes
            // it to the block beside, so a mod hears that block too (powder
            // snow places like a block and never goes there).
            let beside_too = content != BucketContent::Powder && hit.beside() != target;
            if !canceled && beside_too {
                self.native_fill_bucket(stack, hit.beside(), &mut canceled);
            }
            if canceled
                || self.bucket_empty_cancelled(stack, target)
                || beside_too && self.bucket_empty_cancelled(stack, hit.beside())
            {
                return Ok(UseResult::Fail);
            }
            if let Some(result) = self.player_empty_contents(stack, target, &hit) {
                return Ok(result);
            }
            let pos = BlockPos::new(target[0], target[1], target[2]);
            let [x, y, z] = hit.beside();
            let beside = Some(BlockPos::new(x, y, z));
            // `Player.isShiftKeyDown`: a block that refuses the fluid (any
            // non-air block under Shift) passes it to the block beside, where
            // Shift no longer counts.
            let sneaking = self.keys.held(Mapping::Sneak);
            let creative = self.creative;
            // A lit campfire at either place the pour can land, before the
            // water puts it out (`CampfireBlock.placeLiquid`).
            let douse_target = self.lit_campfire_signal(target);
            let douse_beside = self.lit_campfire_signal(hit.beside());
            let emptied = self.with_level(|b, level, ticks| {
                b.bucket_empty(
                    level, ticks, pos, beside, content, sound, sneaking, creative,
                )
            });
            self.process_level_events()?;
            let Some(emptied) = emptied else {
                return Ok(UseResult::Fail);
            };
            if self.dimension_type().water_evaporates && content.is_water() {
                self.evaporation_smoke([emptied.x, emptied.y, emptied.z]);
            }
            // `CampfireBlock.douse` draws its twenty puffs on the pouring
            // player's own client only (a guest's client predicts them on
            // its DryLevel, as the shovel's are drawn in
            // `use_campfire_douse`); where water evaporates the pour hisses
            // away instead and puts nothing out.
            if self.lan_acting.is_none()
                && content.is_water()
                && !self.dimension_type().water_evaporates
            {
                let at = [emptied.x, emptied.y, emptied.z];
                let signal = if at == target {
                    douse_target
                } else if at == hit.beside() {
                    douse_beside
                } else {
                    None
                };
                if let Some(signal) = signal {
                    self.campfire_douse_puffs(at, signal);
                }
            }
            // `BucketItem.emptyContents` uses `playSound(player, …)`: the
            // actor's client already played the empty / evaporate sound from
            // its DryLevel prediction (#4684).
            self.keep_guest_bucket_sounds(sound, mob.is_some());
            if let Some(kind) = mob {
                if let Some(id) = self.spawn_bucket_mob(kind, (target[0], target[1], target[2])) {
                    self.mob_placed(id, stack)?;
                }
                self.post_block_game_event(
                    "minecraft:entity_place",
                    target,
                    self.sculk_actor(),
                    None,
                );
            }
            self.trigger_block("minecraft:placed_block", target, stack);
            self.bucket_emptied(&stack.item);
            return Ok(UseResult::Success { swing: true });
        }
        if self.may_use_on(hit.pos) && self.use_block_transformer(stack, &hit)? {
            return Ok(UseResult::Success { swing: true });
        }
        if self.may_use_on(hit.pos) && item == "honeycomb" {
            let registry = self.pack.assets.registry;
            let old = registry.state(clicked);
            if let Some(state) = self.honeycomb_waxed(clicked) {
                let other = old.and_then(|old| {
                    storage::chest_connected_pos(self.res.behaviours(), old, clicked, hit.pos)
                });
                // HoneycombItem.useOn: ITEM_USED_ON_BLOCK before the swap.
                self.trigger_block("minecraft:item_used_on_block", hit.pos, stack);
                self.level_set(hit.pos, state)?;
                let source = self
                    .lan_acting_uuid
                    .map(horizon_world::level::LevelEventPlayer);
                self.level_event_from(source, 3003, hit.pos, 0);
                self.wax_on_sound(at(hit.pos));
                // HoneycombItem.useOn's game event, and ItemStack.useOn's used statistic.
                self.post_block_game_event(
                    "minecraft:block_change",
                    hit.pos,
                    self.sculk_actor(),
                    Some(state),
                );
                // A double chest's other half: its game event and particles, and
                // a second sound from the clicked block.
                if let Some(other) = other {
                    let now = self.world.block(other[0], other[1], other[2]);
                    self.post_block_game_event(
                        "minecraft:block_change",
                        other,
                        self.sculk_actor(),
                        Some(now),
                    );
                    self.level_event_at(3003, other, 0);
                    self.wax_on_sound(at(hit.pos));
                }
                self.award_stat("used", &stack.item, 1);
                if !self.creative {
                    self.consume_held();
                }
                return Ok(UseResult::Success { swing: true });
            }
        }
        let fire_starter_item = item == "flint_and_steel" || item == "fire_charge";
        if fire_starter_item || self.stack_fire_starter(stack) {
            if !self.may_build() && !self.can_place_on_in_adventure(hit.pos) {
                return Ok(UseResult::Fail);
            }
            let player = self.player.is_some().then(|| self.own_entity_id() as u32);
            if let Some(lit) =
                self.fire_starter_lit(hit.pos, hit.face, hit.point, player, self.hand, stack)
            {
                self.level_set(hit.pos, lit)?;
                let sound = if item == "fire_charge" {
                    "minecraft:item.firecharge.use"
                } else {
                    "minecraft:item.flintandsteel.use"
                };
                let pitch = horizon_client::items::fire_starter_pitch(
                    item == "fire_charge",
                    &mut self.world.random,
                );
                self.play_block_use_sound(sound, at(hit.pos), pitch);
                // FlintAndSteelItem / FireChargeItem.useOn: BLOCK_CHANGE at the lit block,
                // and ItemStack.useOn's used statistic.
                self.post_block_game_event(
                    "minecraft:block_change",
                    hit.pos,
                    self.sculk_actor(),
                    None,
                );
                self.award_stat("used", &stack.item, 1);
                if item == "fire_charge" {
                    self.consume_held();
                } else {
                    self.damage_held(1);
                }
                return Ok(UseResult::Success { swing: true });
            }
            // A stack granted `firestarter_light` lights by hand above; placing
            // fire on the clicked face stays with flint and steel and fire charges.
            if !fire_starter_item {
                return Ok(UseResult::Pass);
            }
            let target = [
                hit.pos[0] + hit.face[0],
                hit.pos[1] + hit.face[1],
                hit.pos[2] + hit.face[2],
            ];
            if self.can_place_used_fire(target) {
                // With mods, the fire goes in and `BaseFireBlock.onPlace`
                // fills the frame, as vanilla's order is, so that
                // `portal_spawn` is asked once, where vanilla asks it.
                if !mod_api::__private::mods().is_empty() || !self.try_light_portal(target)? {
                    self.place_used_fire(target)?;
                }
                let sound = horizon_client::items::fire_starter_sound(item == "fire_charge");
                let pitch = horizon_client::items::fire_starter_pitch(
                    item == "fire_charge",
                    &mut self.world.random,
                );
                self.play_block_use_sound(sound, at(target), pitch);
                // BLOCK_PLACE: flint and steel names the clicked block, a fire charge the
                // fire. Then ItemStack.useOn's used statistic.
                let placed_at = if item == "fire_charge" {
                    target
                } else {
                    hit.pos
                };
                self.post_block_game_event(
                    "minecraft:block_place",
                    placed_at,
                    self.sculk_actor(),
                    None,
                );
                // `FlintAndSteelItem.useOn`: PLACED_BLOCK on the ServerPlayer at
                // the fire, before the stack is hurt. A fire charge has no
                // trigger in vanilla.
                if item == "flint_and_steel" {
                    self.trigger_block("minecraft:placed_block", target, stack);
                }
                self.award_stat("used", &stack.item, 1);
                if item == "fire_charge" {
                    self.consume_held();
                } else {
                    self.damage_held(1);
                }
                return Ok(UseResult::Success { swing: true });
            }
            return Ok(UseResult::Fail);
        }
        Ok(UseResult::Pass)
    }
    pub(super) fn can_place_used_fire(&mut self, target: [i32; 3]) -> bool {
        let pos = BlockPos::new(target[0], target[1], target[2]);
        let direction = match ((self.yaw / 90.0 + 0.5).floor() as i32).rem_euclid(4) {
            0 => Direction::South,
            1 => Direction::West,
            2 => Direction::North,
            _ => Direction::East,
        };
        self.with_level(|b, level, ticks| b.fire_can_be_placed_at(level, ticks, pos, direction))
    }
    fn place_used_fire(&mut self, target: [i32; 3]) -> Result<()> {
        let pos = BlockPos::new(target[0], target[1], target[2]);
        let state = self.with_level(|b, level, ticks| b.fire_state_for(level, ticks, pos));
        self.level_set(target, state)
    }
    /// `ExperienceOrb.followNearbyPlayer`'s candidates: each orb goes for the
    /// nearest living player within 8 blocks, the host's own or a guest. Each
    /// is the player's feet, the point the orb homes on and the player's UUID.
    pub(super) fn orb_followed(&self) -> Vec<xp_orb_targeting::OrbCandidate> {
        let spectator = self.spectator();
        let player = self
            .player
            .as_ref()
            .filter(|p| !p.health.dead_or_dying() && !spectator && !self.lan_acting_fake);
        // ExperienceOrb.followNearbyPlayer: each orb goes for the nearest
        // living player within 8 blocks, the host's own or a guest.
        let uuid = self
            .level
            .player_uuid
            .map(horizon_client::lan::playerdata::ints_uuid);
        let mut followed: Vec<xp_orb_targeting::OrbCandidate> = player
            .map(|p| {
                let feet = [p.position.x, p.position.y, p.position.z];
                let eye = f64::from(p.dimensions.eye_height);
                (
                    feet,
                    [feet[0], feet[1] + eye / 2.0, feet[2]],
                    uuid,
                    p.entity_id as u32,
                )
            })
            .into_iter()
            .collect();
        if let Some(host) = self.lan.as_ref() {
            followed.extend(
                host.hub
                    .guests
                    .iter()
                    .filter(|g| {
                        g.placed
                            && g.participates_in_player_simulation()
                            && g.loaded
                            && !g.dead
                            && g.health > 0.0
                    })
                    .filter(|g| !g.spectator())
                    .map(|g| {
                        let p = g.position;
                        (
                            p,
                            [p[0], p[1] + g.eye_height() / 2.0, p[2]],
                            Some(g.uuid),
                            g.entity_id as u32,
                        )
                    }),
            );
        }
        followed
    }
    /// `Player.getVehicle().getBoundingBox()` for the local player's vehicle
    /// (`riding`): a mob, one of `object_target`'s kinds (boat, cart, armour
    /// stand, item frame, painting, the level's own `minecraft:interaction`) or a
    /// tracked special — the same chain `guest_target_box` resolves a guest's
    /// vehicle through.
    fn riding_box(&self) -> Option<Aabb> {
        let id = self.riding?;
        if let Some(m) = self.mobs.iter().find(|m| m.id == id) {
            return Some(m.bounds());
        }
        if let Some((lo, hi, _)) = self.object_target(id as i32) {
            return Some(Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            ));
        }
        self.tracked_special_box(id as i32)
    }
    /// `Player.giveExperiencePoints`: `add_experience_levels` runs once for each
    /// level gained or lost, and the mods hear of the level change once.
    pub(super) fn give_experience_points(&mut self, points: i32) {
        let Some(points) = self.xp_change(points) else {
            return;
        };
        let old_level = self.experience.level;
        self.experience.add_points(points);
        while self.experience.progress < 0.0 {
            let xp = &self.experience;
            let lost = xp.progress * horizon_client::entities::Experience::needed(xp.level) as f32;
            let had_level = xp.level > 0;
            self.add_experience_levels(-1);
            let xp = &mut self.experience;
            xp.progress = if had_level {
                1.0 + lost / horizon_client::entities::Experience::needed(xp.level) as f32
            } else {
                0.0
            };
        }
        while self.experience.progress >= 1.0 {
            let xp = &mut self.experience;
            xp.progress =
                (xp.progress - 1.0) * horizon_client::entities::Experience::needed(xp.level) as f32;
            self.add_experience_levels(1);
            let xp = &mut self.experience;
            xp.progress /= horizon_client::entities::Experience::needed(xp.level) as f32;
        }
        self.native_player_level_changed(old_level);
    }
    /// Rebuild GPU-owned state after the backend reports device loss.
    fn recover_device(&mut self) -> Result<()> {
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
    /// ServerPlayer.startSleepInBed: in reach, not obstructed, night or thunder,
    /// and (outside creative) no monsters within 8 blocks of the head; the bed
    /// becomes the respawn point either way.
    fn try_sleep(&mut self, pos: [i32; 3]) {
        if self.fake_blocks(mod_api::FakeEffect::Sleep) {
            return;
        }
        let Some((position, yaw)) = self.player.as_ref().map(|p| (p.position, p.yaw)) else {
            return;
        };
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let props = self
            .pack
            .assets
            .registry
            .state(state)
            .map(|s| s.properties.clone())
            .unwrap_or_default();
        // The head and the foot: the block faces from the foot to the head.
        let d = facing_offset(props.get("facing").map_or("north", String::as_str));
        let (head, foot) = if props.get("part").map(String::as_str) == Some("foot") {
            ([pos[0] + d[0], pos[1], pos[2] + d[2]], pos)
        } else {
            (pos, [pos[0] - d[0], pos[1], pos[2] - d[2]])
        };
        // AbstractBedBlock.useWithoutItem: in an occupied bed a villager
        // asleep there is woken (kickVillagerOutOfBed), else someone else
        // sleeps in it; the player stays up either way.
        let head_state = self.world.block(head[0], head[1], head[2]);
        let occupied = self
            .pack
            .assets
            .registry
            .state(head_state)
            .is_some_and(|s| s.properties.get("occupied").is_some_and(|v| v == "true"));
        if occupied {
            if !self.kick_villager_out_of_bed(head) {
                self.tell_sleeper("block.minecraft.bed.occupied", "This bed is occupied", true);
            }
            return;
        }
        // ServerPlayer.bedInRange / isReachableBedBlock: within 3 blocks
        // sideways and 2 vertically of the head or the foot.
        let reachable = |bed: [i32; 3]| {
            (position.x - f64::from(bed[0]) - 0.5).abs() <= 3.0
                && (position.y - f64::from(bed[1])).abs() <= 2.0
                && (position.z - f64::from(bed[2]) - 0.5).abs() <= 3.0
        };
        let mut problem: Option<&'static str> = if !reachable(head) && !reachable(foot) {
            Some("too_far_away")
        } else {
            None
        };
        // ServerPlayer.bedBlocked: Player.freeAt (not suffocating) for the
        // blocks above the head and the foot, as `in_wall` reads suffocating.
        let blocked = problem.is_none()
            && [head, foot]
                .iter()
                .any(|bed| self.state_suffocating(self.world.block(bed[0], bed[1] + 1, bed[2])));
        if blocked {
            problem = Some("obstructed");
        }
        // In reach (bedInRange), day or night: setRespawnPosition(
        // RespawnConfig(the head, the player's yaw), not forced). It replaces
        // an anchor or a spawnpoint; respawning checks the bed is still there
        // and finds where to stand up (findRespawnAndUseSpawnBlock).
        // Straw beds never set it (`straw_bed_rule`). `canSetSpawn` is read once,
        // up front, and also gates the `slept_in_bed` trigger below.
        let can_set_spawn = self.bed_sets_spawn(state);
        if problem.is_none() && can_set_spawn {
            let config = respawn_anchor::RespawnConfig::wrapped(self.dim, head, yaw, false);
            // ServerPlayer.setRespawnPosition: the chat message only when the
            // point moved (`isSamePosition`).
            let moved = self
                .respawn_config
                .is_none_or(|c| (c.dim, c.pos) != (config.dim, config.pos));
            // `canSetSpawn` calls the setter every time, the same bed too (it
            // refreshes the angle).
            let cancel = self.spawn_point_change(self.dim, Some(head), false);
            if !cancel {
                self.respawn_config = Some(config);
                if moved {
                    self.tell_sleeper("block.minecraft.set_spawn", "Respawn point set", false);
                }
                // The fallback becomes the world spawn: a guest's is none of its
                // own, so it follows `setworldspawn`.
                self.spawn = if self.lan_acting.is_some() {
                    None
                } else {
                    self.level
                        .world_spawn
                        .map(|[x, y, z]| {
                            Vec3::new(f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5)
                        })
                        .or(self.spawn)
                };
            }
        }
        if problem.is_none() && !self.bed_can_sleep_now(pos) {
            problem = Some("not_possible_now");
        }
        let universal_anger = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::UNIVERSAL_ANGER);
        // Creative players skip the monster check (`!this.isCreative()`).
        if problem.is_none()
            && !self.creative
            && self.mobs.iter().any(|m| {
                // `Monster.class` entities that `isPreventingPlayerRest`: a
                // zombified piglin only while it is angry at the sleeper
                // (`ZombifiedPiglin.isPreventingPlayerRest`: `isAngryAt`).
                horizon_client::mobs::ai::is_monster(m.species())
                    && (m.species() != horizon_client::mobs::Species::ZombifiedPiglin
                        || horizon_client::mobs::neutral_anger::angry_at_player(m, universal_anger))
                    && m.alive()
                    && beds::near_bed(head, m.bounds())
            })
        {
            problem = Some("not_safe");
        }
        // NeoForge's CanPlayerSleepEvent: a mod may clear or replace the
        // problem vanilla found, or add one.
        let mut problem = problem.map(str::to_owned);
        if let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone()) {
            self.native_can_player_sleep(player, &name, head, &mut problem);
        }
        if let Some(problem) = problem {
            match problem.as_str() {
                "too_far_away" => self.tell_sleeper(
                    "block.minecraft.bed.too_far_away",
                    "You may not rest now; the bed is too far away",
                    true,
                ),
                "obstructed" => self.tell_sleeper(
                    "block.minecraft.bed.obstructed",
                    "This bed is obstructed",
                    true,
                ),
                "not_safe" => self.tell_sleeper(
                    "block.minecraft.bed.not_safe",
                    "You may not rest now; there are monsters nearby",
                    true,
                ),
                // `BedRule.asProblem`: the bed's own rule names the
                // message a bed that cannot be slept in now reports; a
                // rule naming none (`DESTROY_ON_USE`) reports nothing.
                "not_possible_now" => {
                    if let Some(message) = self.bed_rule_for(state).error_message.clone() {
                        self.send_overlay_message(horizon_client::text::Text::from(message));
                    }
                }
                // `other_problem` and any name a mod invents: refused without a message.
                _ => {}
            }
            return;
        }
        // ServerPlayer.startSleepInBed: a percentage above 100 cannot skip the night.
        if self
            .ui
            .rules
            .int_at(horizon_client::gamerules::vanilla::PLAYERS_SLEEPING_PERCENTAGE)
            > 100
        {
            self.tell_sleeper(
                "sleep.not_possible",
                "No amount of rest can pass this night",
                true,
            );
        }
        if let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone()) {
            let mut cancel = false;
            self.native_player_bed_enter(player, &name, head, &mut cancel);
            if cancel {
                return;
            }
        }
        if self.lie_in_bed(head) {
            let bed = self.world.block(head[0], head[1], head[2]);
            self.award_custom_stat(self.slept_in_bed_stat(bed), 1);
            // ServerPlayer.startSleepInBed: the trigger only where the bed rule
            // can set the respawn point, so not in a straw bed.
            if can_set_spawn {
                self.trigger_player("minecraft:slept_in_bed");
            }
            self.stats.reset("custom", "minecraft:time_since_rest");
        }
    }
    /// `LivingEntity.startSleeping`: the player takes the bed whose head
    /// `head` names, moved onto it and asleep from now on. False when the
    /// bed gives no shape to lie on.
    fn lie_in_bed(&mut self, head: [i32; 3]) -> bool {
        // The shape the bed gives the player to lie on (`getSleepHeight`).
        // A straw bed's head answers with its foot's shape, and with no foot
        // of its own there is none, so the player stays up as
        // `startSleeping` returning false leaves them.
        let Some(at) = self.sleeping_position(head) else {
            return false;
        };
        // LivingEntity.startSleeping: stopRiding once the bed is valid.
        self.stop_riding();
        self.stop_mining();
        self.left = false;
        self.right = false;
        self.using = None;
        self.sleeping = Some(head);
        self.sleep_timer = 0;
        // LivingEntity.startSleeping and ServerPlayer.startSleeping: setPosToBed
        // and connection.teleport.
        if let Some(p) = self.player.as_mut() {
            p.position = at;

            p.velocity = Vec3::ZERO;
            let _ = p.set_sleeping(true);
            p.pitch = 0.0;
            p.teleported = true;
            p.teleported_delta = [false; 3];
        }
        self.pitch = 0.0;
        if self.lan_acting.is_none() {
            self.previous_position = at;
            self.snap_player_model_rotation();
        }
        self.occupy_bed(head);
        true
    }
    /// `Player.stopSleepInBed`: preserve the flags of the owning wake caller.
    fn wake_up(&mut self, wake_immediately: bool, update_level: bool) {
        if self.remote.is_some() {
            // InBedChatScreen.sendWakeUp: the server wakes the player.
            self.remote_stop_sleeping();
            return;
        }
        // PlayerWakeUpEvent: heard at the start of stopSleepInBed, still in bed;
        // a listener may have woken the player, so the sleep is read after it.
        self.native_acting_bed_leave(wake_immediately, update_level);
        let Some(head) = self.sleeping.take() else {
            return;
        };
        self.sleep_timer = if wake_immediately { 0 } else { 100 };
        // The active guest's live body wakes here; the hub owns its wake
        // animation and sleeping metadata, not the suspended outer actor.
        if let Some(i) = self.lan_acting.and_then(|conn| self.guest_index(conn))
            && let Some(host) = self.lan.as_mut()
        {
            // The live turn may have changed its bed since entry.
            host.hub.guests.update(i, |guest| guest.bed = Some(head));
            host.hub.wake(i, wake_immediately);
            // This live body applies the stand-up pose below, not the later
            // wake_woken_guests pass over stored guest bodies.
            host.hub.guests.update(i, |guest| guest.woke_from = None);
        }
        let stand = self.bed_wake_pose(head, self.yaw);
        if let Some(p) = self.player.as_mut() {
            if let Some((at, yaw)) = stand {
                p.position = at;
                p.velocity = Vec3::ZERO;
                p.yaw = yaw;
                p.pitch = 0.0;
                p.teleported = true;
                p.teleported_delta = [false; 3];
            }
            let _ = p.set_sleeping(false);
        }
        if let Some((at, yaw)) = stand {
            self.yaw = yaw;
            self.pitch = 0.0;
            if self.lan_acting.is_none() {
                self.previous_position = at;
                self.snap_player_model_rotation();
            }
        }
    }
    /// Copy the live player and world state into the `Level` that gets saved.
    pub(super) fn sync_level(&mut self) {
        self.level.player_impulse = self.player.as_ref().map(|p| p.impulse);
        self.level.player_fall_particles = self
            .player
            .as_ref()
            .map(|p| p.spawn_extra_particles_on_fall);
        // Level.write saves the game rules (game_rules.dat) with the rest.
        self.level.game_rules = self.ui.rules.by_name();
        // PrimaryLevelData.setDifficulty: /difficulty and the options button change it.
        self.level.difficulty =
            horizon_client::title::DIFFICULTIES[usize::from(self.ui.difficulty) & 3].into();
        self.level.time = self.world.game_time;
        self.level.weather = self.world.weather;
        // level.dat holds the Overworld clock's total, whichever level is in place.
        self.level.day_time = self.command_clock_time("minecraft:overworld");
        self.level.end_clock = Some(self.world.end_clock);
        // A server has no player of its own; `enter_guest` puts one in
        // `self.player` only while a command reads it.
        if self.player.is_none() && self.options.dedicated.is_some() {
            return;
        }
        self.level.selected_slot = self.selected as i32;
        let mode = self.mode_id();
        // The vehicle the player rides (`ServerPlayer.saveParentVehicle`).
        let others = self
            .lan
            .as_ref()
            .map(|h| self.ridden_by_others(&h.hub.guests, self.dim.id(), None, false))
            .unwrap_or_default();
        let vehicle = self.parent_vehicle_tag(self.riding, &others);
        // Only the local player's file is this one's to rewrite.
        let local = self.serving.is_none() && self.options.dedicated.is_none();
        let level = &mut self.level;
        level.creative = self.creative;
        level.game_mode = mode;
        level.previous_game_mode = self.previous_mode.map(mod_api::GameMode::id);
        level.spawn = self.spawn.map(|s| [s.x, s.y, s.z]);
        level.sleeping_pos = self.sleeping;
        level.respawn_elsewhere = self.respawn_config.map(|c| c.saved());
        level.rotation = [self.yaw, self.pitch];
        level.xp_level = self.experience.level;
        level.xp_progress = self.experience.progress;
        level.xp_total = self.experience.total;
        level.score = self.experience.score;
        level.root_vehicle = vehicle.as_ref().map(|v| v.2).or(self.pending_vehicle);
        // The ride's tree, or none once the file's own came back.
        match vehicle {
            Some((tag, ..)) => {
                let extra = level
                    .player_extra
                    .get_or_insert_with(|| horizon_core::nbt::Tag::Compound(Default::default()));
                if let horizon_core::nbt::Tag::Compound(map) = extra {
                    map.insert("RootVehicle".into(), tag);
                }
            }
            None if local && self.pending_vehicle.is_none() => {
                if let Some(horizon_core::nbt::Tag::Compound(map)) = &mut level.player_extra {
                    map.remove(&"RootVehicle".into());
                }
            }
            None => {}
        }
        if let Some(p) = &self.player {
            level.position = Some([p.position.x, p.position.y, p.position.z]);
            level.health = p.health.health();
            level.absorption = p.health.absorption();
            let extra = level
                .player_extra
                .get_or_insert_with(|| horizon_core::nbt::Tag::Compound(Default::default()));
            if let horizon_core::nbt::Tag::Compound(map) = extra {
                map.insert(
                    "Fire".into(),
                    horizon_core::nbt::Tag::Short(
                        p.fire_ticks.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
                    ),
                );
                map.insert("Air".into(), horizon_core::nbt::Tag::Short(p.air as i16));
                // Entity.saveWithoutId writes TicksFrozen only above 0.
                if p.ticks_frozen > 0 {
                    map.insert(
                        "TicksFrozen".into(),
                        horizon_core::nbt::Tag::Int(p.ticks_frozen),
                    );
                } else {
                    map.remove(&"TicksFrozen".into());
                }
                // Entity.saveWithoutId: the live portal cooldown, as for Fire/Air.
                map.insert(
                    "PortalCooldown".into(),
                    horizon_core::nbt::Tag::Int(self.portals.player.cooldown),
                );
                // Entity.saveWithoutId: the `Invulnerable` flag always, its
                // `invulnerable_time` window only while open, like a mob's
                // save (arismoko/horizon#916).
                map.insert(
                    "Invulnerable".into(),
                    horizon_core::nbt::Tag::Byte(i8::from(p.health.permanently_invulnerable)),
                );
                if p.health.invulnerable_time > 0 {
                    map.insert(
                        "invulnerable_time".into(),
                        horizon_core::nbt::Tag::Int(p.health.invulnerable_time),
                    );
                } else {
                    map.remove(&"invulnerable_time".into());
                }
                // Entity.saveWithoutId writes NoGravity only while set, so the
                // /data and nbt= selectors see the live flag (as the player file).
                if p.no_gravity {
                    map.insert("NoGravity".into(), horizon_core::nbt::Tag::Byte(1));
                } else {
                    map.remove(&"NoGravity".into());
                }
                // LivingEntity.addAdditionalSaveData: AttributeMap.pack.
                map.insert("attributes".into(), p.saved_attributes());
            }
            level.fall_distance = p.fall_distance;
            // Entity.saveWithoutId: `putBoolean("OnGround", onGround())`, the live flag (a
            // server sets it from every move packet), not the value the world was loaded with.
            level.on_ground = p.ground.on_ground;
            // LivingEntity.addAdditionalSaveData: `putBoolean("FallFlying",
            // isFallFlying())` reads the live glide flag, so `/data get`
            // and `nbt=` selectors see a gliding player as 1b.
            level.fall_flying = p.fall_flying;
            level.food = p.health.food.food;
            level.saturation = p.health.food.saturation;
            level.flying = p.flying;
        }
        level.inventory = self
            .inventory
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                s.as_ref()
                    .map(|s| (i as u8, s.item.to_string(), s.count, s.damage))
            })
            .collect();
        level.inventory_components = self
            .inventory
            .iter()
            .enumerate()
            .filter_map(|(i, s)| Some((i as u8, s.as_ref()?.extra.clone()?)))
            .collect();
        if let Some(s) = &self.offhand {
            level
                .inventory
                .push((150, s.item.to_string(), s.count, s.damage));
            if let Some(extra) = s.extra.clone() {
                level.inventory_components.insert(150, extra);
            }
        }
        for (equipment_slot, s) in self.equipment.iter().enumerate() {
            if let (Some(s), Some(slot)) = (s, horizon_client::save::saved_slot(equipment_slot)) {
                level
                    .inventory
                    .push((slot, s.item.to_string(), s.count, s.damage));
                if let Some(extra) = s.extra.clone() {
                    level.inventory_components.insert(slot, extra);
                }
            }
        }
        // Vanilla stores armor in slots 100 (feet) to 103 (head).
        for (i, s) in self.armor.iter().enumerate() {
            if let Some(s) = s {
                level
                    .inventory
                    .push((103 - i as u8, s.item.to_string(), s.count, s.damage));
                if let Some(extra) = s.extra.clone() {
                    level.inventory_components.insert(103 - i as u8, extra);
                }
            }
        }
        level.dimension = self.dim.id().to_owned();
        // An open ender chest holds the live copy. Only the same block entity
        // counts: a replacement's items must not overwrite the player's own
        // ender inventory (`close_ender_chest` guards the same way).
        if let Some((key, expected)) = self.ender_open
            && expected.is_none_or(|generation| {
                self.world.block_entities.generation(&key) == Some(generation)
            })
            && let Some(BlockEntity::Chest(items)) = self.world.block_entities.get(&key)
        {
            self.ender_items = items.clone();
        }
        level.ender_items = self.ender_items.clone();
        level.active_effects = self.potions.effects.saved();
    }
    /// The saved player's hands, armor, body, saddle and ender chest go in
    /// their fields; the 36 inventory slots come back.
    ///
    /// `ItemStack.CODEC` builds each against this world's item prototypes: a
    /// saved value equal to the prototype's is left out of the stack's patch.
    fn load_saved_inventory(&mut self, level: &Level) -> Vec<Option<ItemStack>> {
        let prototypes = self.items().component_defaults.clone();
        let canonical = |mut stack: ItemStack| {
            horizon_client::item_data::clean_stack(&mut stack, &prototypes);
            stack
        };
        let mut inventory = vec![None; 36];
        self.armor = [None, None, None, None];
        self.offhand = None;
        self.equipment = Default::default();
        self.ender_items = if level.ender_items.len() == 27 {
            level
                .ender_items
                .iter()
                .cloned()
                .map(|s| s.map(canonical))
                .collect()
        } else {
            vec![None; 27]
        };
        for (slot, id, count, damage) in &level.inventory {
            let stack = canonical(ItemStack {
                stack_id: horizon_core::provenance::StackId::NONE,
                item: Arc::from(id.as_str()),
                count: *count,
                damage: *damage,
                extra: level.inventory_components.get(slot).cloned(),
            });
            if (100..104).contains(slot) {
                self.armor[usize::from(103 - slot)] = Some(stack);
            } else if *slot == 150 {
                self.offhand = Some(stack);
            } else if let Some(equipment_slot) = horizon_client::save::equipment_slot(*slot) {
                self.equipment.set(equipment_slot, Some(stack));
            } else if let Some(cell) = inventory.get_mut(usize::from(*slot)) {
                *cell = Some(stack);
            }
        }
        inventory
    }
    /// `MinecraftServer.isAutoSave`: /save-off applies to all of the server's levels.
    fn automatic_saves_enabled(&self) -> bool {
        self.server_lists
            .as_ref()
            .is_none_or(|lists| lists.lock().unwrap().autosave)
    }
    /// `ChunkMap.saveChunksEagerly`: snapshot only while the tick and writer
    /// have room. NBT encoding, compression and durable writes stay on workers.
    fn save_chunks_eagerly(&mut self) {
        // No world open (`world_root` is set by `finish_open_world`): the save
        // is `Game::new`'s placeholder under the working directory.
        if self.world.carrier_fences.is_broken()
            || self.remote.is_some()
            || self.world_root.as_os_str().is_empty()
            || self.agent.hold_server
            || self.clock.sprinting()
            || !self.automatic_saves_enabled()
        {
            return;
        }
        self.save_items_that_crossed();
        let deadline = self
            .server_tick_deadline
            .unwrap_or_else(|| Instant::now() + self.clock.tick_duration());
        if self.world.modified.is_empty() {
            return;
        }
        // The records queued below carry this batch's live villager claim snapshot directly,
        // without mutating a shared global slot across concurrent regions.
        let poi_claims = self.poi_claim_snapshot();
        let abandoned = self.regions.abandoned.clone();
        let mut modified = std::mem::take(&mut self.world.modified);
        let save = Arc::clone(&self.save);
        let loaded: horizon_client::fast_hash::FxHashSet<_> = modified
            .iter()
            .copied()
            .filter(|key| self.world.chunks.contains_key(key))
            .collect();
        let provenance_sink = self
            .provenance_on()
            .then(|| {
                self.lan
                    .as_ref()
                    .and_then(|host| host.hub.provenance().map(|sink| (sink, host.hub.ticks)))
            })
            .flatten();
        modified.save_eagerly(
            Instant::now(),
            || Instant::now() < deadline && save.active_chunk_writes() < 128,
            |key| loaded.contains(&key),
            |key| {
                // `saveChunkIfNeeded` saves only a LevelChunk, so a lit one; a
                // column still waiting for its light keeps its queue entry.
                if self.world.chunks.get(&key).is_none_or(|c| !c.lit) {
                    return false;
                }
                // Stamp and snapshot provenance before `with_entities` captures the chunk for disk,
                // and defer publishing `Pass::Save` until the writer thread durably persists the
                // chunk so a queued or failed write cannot seal the ledger ahead of disk.
                let on_persisted: Option<Box<dyn FnOnce() + Send>> =
                    provenance_sink.as_ref().and_then(|(sink, tick)| {
                        let census = self.collect_chunk_provenance([key])?;
                        if census.is_empty() {
                            return None;
                        }
                        let sink = Arc::clone(sink);
                        let tick = *tick;
                        Some(Box::new(move || {
                            for (place, held) in &census {
                                sink.census(&horizon_core::provenance::Census {
                                    tick,
                                    pass: horizon_core::provenance::Pass::Save,
                                    place: *place,
                                    held,
                                });
                            }
                        }) as Box<dyn FnOnce() + Send>)
                    });
                let Some(chunk) = self.world.chunks.get(&key) else {
                    return false;
                };
                let chunks = self.with_entities([chunk]);
                match save.save_later_with_poi_claims_on_persisted(
                    &chunks,
                    self.pack.assets.registry,
                    world_biomes!(self),
                    abandoned.as_deref(),
                    Some(poi_claims.clone()),
                    on_persisted,
                ) {
                    Ok(_) => true,
                    Err(e) => {
                        log::warn!("Horizon: failed to save changed chunks: {e}");
                        false
                    }
                }
            },
        );
        self.world.modified = modified;
    }
    fn preview_loading_overlay(&self, desired_ms: u32) -> bool {
        if desired_ms == 0
            || !self.options.is_client_start()
            || self.options.headless
            || self.loading_overlay_preview_active()
            || self.loading_overlay_preview_interrupted()
        {
            return false;
        }
        // Client setup can request this before any frame. Start the clock when it is drawn.
        self.loading_overlay_preview_finished.set(None);
        self.loading_overlay_preview_policy.set(None);
        self.loading_overlay_preview
            .set(Some(LoadingOverlayPreview::Queued(Duration::from_millis(
                u64::from(desired_ms),
            ))));
        true
    }

    fn loading_overlay_preview_interrupted(&self) -> bool {
        self.pack_reload.is_some()
            || self.pending_pack_reload
            || self.integrated_starting.is_some()
            || self.pending_entry.is_some()
            || self.remote_screen_up()
            || self.pending_save.is_some()
            || self.error.is_some()
            || self.client_quit.get() != ClientQuit::Running
            || self.scripted_run()
    }

    fn loading_overlay_preview_active(&self) -> bool {
        if self.loading_overlay_preview.get().is_none() {
            return false;
        }
        // A real load takes over permanently, rather than pausing a stale preview.
        if self.loading_overlay_preview_interrupted() {
            self.loading_overlay_preview.set(None);
            self.loading_overlay_preview_finished.set(None);
            self.loading_overlay_preview_policy.set(None);
            return false;
        }
        true
    }

    fn loading_overlay_preview_blocks_input(&self) -> bool {
        self.loading_overlay_preview_active()
            && self
                .loading_overlay_preview_policy
                .get()
                .is_none_or(|rep| rep.block_input)
    }

    fn finish_opaque_overlay_batch(&mut self, hud: &mut HudBatch) {
        hud.dynamic_commands = self.dynamic_textures.take_commands();
        hud.dynamic_store = Some(self.dynamic_textures.gpu_store());
    }

    fn prepare_loading_overlay_preview_input(&mut self) {
        if !matches!(
            self.loading_overlay_preview.get(),
            Some(LoadingOverlayPreview::Queued(_))
        ) {
            return;
        }
        let input = &mut self.loading_overlay_preview_input;
        input.keys.extend(self.physical_keys.drain());
        input.buttons.extend(self.physical_buttons.drain());
        self.keys.clear();
        self.native_input.mappings.release_all();
        self.debug_keys.reset();
        self.left = false;
        self.right = false;
        self.drag_button = None;
        self.dragging = false;
        self.inv_clicks.cancel_drag();
        self.mouse = Default::default();
    }

    fn dismiss_loading_overlay_preview(&self) {
        // Do not let the dismissal or a second input reach the screen before it is shown again.
        self.loading_overlay_preview_finished.set(None);
        self.loading_overlay_preview_policy.set(None);
        self.loading_overlay_preview
            .set(Some(LoadingOverlayPreview::Closing));
    }

    fn try_reload_overlay_v2(
        &self,
        size: [u32; 2],
        state: mod_api::ReloadOverlayState,
        line: &str,
    ) -> Option<(HudBatch, mod_api::ReloadOverlayReplacement)> {
        if !mod_api::__private::listened(mod_api::HookId::ReloadOverlayV2) {
            return None;
        }
        let mut batch = HudBatch::new(size, self.settings.gui_scale_inputs());
        let mut replacement = None;
        self.native_reload_overlay_v2(state, line, &mut batch, &mut replacement);
        replacement.map(|rep| (batch, rep))
    }

    fn clear_held_inputs_for_overlay(&mut self) {
        self.keys.clear();
        self.physical_keys.clear();
        self.left = false;
        self.right = false;
    }

    fn loading_overlay_preview_frame(&self) -> Option<(f32, LoadingOverlayPreview)> {
        match self.loading_overlay_preview.get()? {
            LoadingOverlayPreview::Queued(duration) => Some((
                0.0,
                LoadingOverlayPreview::Showing {
                    start: Instant::now(),
                    duration,
                },
            )),
            showing @ LoadingOverlayPreview::Showing { start, duration } => {
                let elapsed = start.elapsed();
                if elapsed >= duration {
                    Some((1.0, LoadingOverlayPreview::Closing))
                } else {
                    Some((
                        (elapsed.as_secs_f64() / duration.as_secs_f64()) as f32,
                        showing,
                    ))
                }
            }
            LoadingOverlayPreview::Closing => None,
        }
    }

    fn render(&mut self) -> Result<bool> {
        if self.screenshot_sequence.is_some() {
            return self.render_sequence_frame();
        }
        self.render_frame()
    }
    /// Render the frame, then its two moments after that: `render_frame_post` whatever
    /// became of it, `flip_frame` once it was presented.
    fn render_and_flip(&mut self, elapsed: Duration) -> Result<bool> {
        let rendered = match self.render() {
            // The callback can fire during this frame; rebuild on
            // the next redraw rather than exiting on its error.
            Err(_) if self.renderer.as_ref().is_some_and(Renderer::device_lost) => false,
            result => result?,
        };
        self.finish_render_frame(elapsed);
        if rendered && self.safe_start_proof.presented(Instant::now()) {
            horizon_client::gfx::safe_start::clear(&Self::options_path());
        }
        if rendered {
            // The submit thread may still hold the frame: a listener hears it after the
            // present, and with none the next frame keeps overlapping it.
            if mod_api::__private::listened(mod_api::HookId::FlipFrame)
                && let Some(renderer) = &mut self.renderer
            {
                renderer.wait_submissions();
            }
            self.native_flip_frame();
        }
        Ok(rendered)
    }
    fn render_frame(&mut self) -> Result<bool> {
        self.render_with(|renderer, frame| {
            horizon_client::spans::time("renderer", || renderer.render(frame))
        })
    }

    /// The bend every world shader is built with (`gfx::world_warp::WarpShape`): none, in
    /// vanilla. A mod whose world is drawn bent replaces this with a `[[native.mixin]]`; it is
    /// asked once at start, before the first renderer (`mods::register_world_warp`).
    pub(crate) fn world_warp_shape()
    -> Option<&'static dyn horizon_client::gfx::world_warp::WarpShape> {
        None
    }

    /// The parameters this frame bends the world with, seen from the camera at `camera`: the
    /// installed shape's four (`gfx::WorldWarp::params`), or `None` for a flat frame. Never, in
    /// vanilla. A mod that installs a shape replaces this with a `[[native.mixin]]`; culling and
    /// every world shader follow its answer.
    fn frame_world_warp(&self, camera: glam::DVec3) -> Option<[f32; 4]> {
        let _ = camera;
        None
    }
    /// Build the complete frame before handing its borrowed geometry and lighting to
    /// the consumer. Tests use the same boundary as GPU submission.
    fn render_with(
        &mut self,
        consume: impl FnOnce(&mut Renderer, &Frame<'_>) -> Result<bool>,
    ) -> Result<bool> {
        self.shader_overlay_frame = false;
        self.reload_overlay_draw = None;
        // Every read of `hud_layer_bounds` in this frame sees the last HUD pass's boxes.
        self.hud_layers_drawn.frame_start();
        self.begin_frame_draws();
        let prepare = spans::guard("prepare");
        let mut pr = spans::laps();
        // The window's GPU holds the atlas: its copy in memory is kept
        // compressed (a no-op once it is).
        if self.renderer.is_some() {
            self.gui.atlas.pack_pixels();
            self.pack.render.pixels.pack();
        }
        // Before any text of this frame: a full glyph region starts over.
        self.gui.atlas.font.begin_frame();
        if self.clock.still() {
            // Obfuscated text picks the same glyphs in a frame of the same world tick.
            self.gui.atlas.font.reseed(self.visual_ticks() as i64);
        }
        self.glint_frame = self.capture_glint_frame();
        if self.renderer.as_mut().is_some_and(|r| r.display_changed()) {
            self.apply_ui_settings();
        }
        self.follow_frame();
        // Begin compiling the selected shader pack while the world-opening screen is still
        // covering the frame. Otherwise the first gameplay frame can be shown without the pack
        // while its pipelines compile in the background.
        if self.title.is_none() && self.player.is_some() && !self.shader_toggle_pending {
            self.tick_shader_pack_loading();
        }
        self.observe_screen();
        // `Gui.setScreen` clears the focus of the screen it leaves: a menu
        // that comes back starts with no widget highlighted.
        self.drop_left_screen_focus();
        if self.loading_overlay_preview_blocks_input() {
            self.prepare_loading_overlay_preview_input();
        }
        // Minecraft.doWorldLoad: the LevelLoadingScreen while single player's
        // server starts, with the server's chunk map and progress.
        if let Some(starting) = &self.integrated_starting {
            // WorldOpenFlows.upgradeAndOpenWorld: the server's file fixers run on
            // FileFixerProgressScreen, before the LevelLoadingScreen has progress.
            let upgrade = starting.handle.upgrade();
            if upgrade.is_file_fixing() {
                horizon_client::widgets::begin_screen(|| {
                    horizon_client::widgets::ScreenInfo::new(
                        "file_fixer",
                        screen_info::tr("upgradeWorld.title", &[]),
                    )
                });
                if let Some(renderer) = &mut self.renderer {
                    let mut hud = HudBatch::new(
                        [renderer.config.width, renderer.config.height],
                        self.settings.gui_scale_inputs(),
                    );
                    horizon_client::level_loading::draw_file_fixer(
                        &mut hud,
                        &self.gui.atlas,
                        upgrade,
                        self.cursor.pixel(),
                    );
                    pr.lap("pr_loading");
                    drop(prepare);
                    return renderer.render(&loading_frame(&hud));
                }
                return Ok(false);
            }
            // The server's progress once it has some (`hasProgress`).
            let progress = Some(starting.handle.load_view())
                .filter(|v| v.has_progress())
                .map(|v| v.server_progress());
            let view = starting.handle.load_view().clone();
            let drawn_progress = view.has_progress().then_some(self.loading_progress);
            let mut style = mod_api::LevelLoadingStyle::new();
            self.native_level_loading_style(
                mod_api::DimensionTransitionReason::Other,
                drawn_progress,
                &mut style,
            );
            horizon_client::widgets::begin_screen(|| {
                screen_info::level_loading(progress, &screen_info::tr)
            });
            if let Some(renderer) = &mut self.renderer {
                let mut hud = HudBatch::new(
                    [renderer.config.width, renderer.config.height],
                    self.settings.gui_scale_inputs(),
                );
                let (w, h) = (hud.width, hud.height);
                horizon_client::ui::menu_background(
                    &mut hud,
                    &self.gui.atlas,
                    0.0,
                    0.0,
                    w,
                    h,
                    false,
                );
                // The chunk map and progress are the server thread's.
                let status = |x: i32, z: i32| view.status(x, z);
                horizon_client::level_loading::draw(
                    &mut hud,
                    &self.gui.atlas,
                    Some(&status),
                    drawn_progress,
                    &style,
                );
                pr.lap("pr_loading");
                drop(prepare);
                return renderer.render(&loading_frame(&hud));
            }
            return Ok(false);
        }
        if self.pending_entry.is_some() && !self.graphics_api_shown() {
            if let (Some(renderer), Some(loader)) = (&mut self.renderer, &self.rest_loader) {
                horizon_client::widgets::begin_screen(|| {
                    screen_info::level_loading(Some(loader.progress.fraction()), &screen_info::tr)
                });
                let mut hud = HudBatch::new(
                    [renderer.config.width, renderer.config.height],
                    self.settings.gui_scale_inputs(),
                );
                horizon_client::level_loading::draw_progress(
                    &mut hud,
                    &self.gui.atlas,
                    loader.progress.line(),
                    loader.progress.fraction(),
                );
                pr.lap("pr_loading");
                drop(prepare);
                return renderer.render(&loading_frame(&hud));
            }
            return Ok(false);
        }
        let Some(size) = self
            .renderer
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
        else {
            return Ok(false);
        };
        self.blur_regions.begin_frame();
        // A pack reload covers the frame with its progress (`LoadingOverlay`)
        // until its fade-out finishes, unless a mod hides it in
        // `reload_overlay`: then the frame below draws the world or screen as
        // usual, input stays live (the input gate reads `reload_overlay_hidden`),
        // and the mod's draw rides on its HUD.
        //
        // `LoadingOverlay.extractRenderState`: draw the actual screen underneath
        // during both transitions. Skip preparing the world only when fully covered.
        let reload_checkpoint = self.pack_reload.as_ref().map(packs::PackReload::checkpoint);
        let mut v2_opaque: Option<HudBatch> = None;
        let reload_frame = if let Some((line, progress, stage)) = reload_checkpoint {
            self.shader_reload_overlay = None;
            self.shader_toggle_pending = false;
            let now = Instant::now();
            let frame =
                self.pack_reload
                    .as_mut()
                    .unwrap()
                    .overlay
                    .frame(now, progress, self.frame_ticks);
            let gui = Self::gui_metrics(size, self.settings.gui_scale_inputs());
            let (style, logo) = Self::native_loading_overlay_brand(
                self.settings.file.bool("darkMojangStudiosBackground"),
                gui.width,
                gui.height,
                mod_api::LoadingOverlayPhase::Reload,
                frame.progress,
            );
            let overlay = &self.pack_reload.as_ref().unwrap().overlay;
            let v2_state = mod_api::ReloadOverlayState::new(
                mod_api::ReloadOverlayCause::ResourceReload,
                progress,
                style,
            )
            .with_stage(Some(stage))
            .with_timing(
                frame.progress,
                overlay.elapsed_ms(now),
                self.frame_ticks * 50.0,
                overlay.finishing_ms(now),
            );
            if let Some((batch, rep)) = self.try_reload_overlay_v2(size, v2_state, line) {
                let was_blocked = self.reload_overlay_shown();
                self.reload_overlay_v2_policy = Some(rep);
                self.reload_overlay_hidden = !rep.opaque && !rep.block_input;
                if !was_blocked && rep.block_input {
                    self.clear_held_inputs_for_overlay();
                }
                if rep.opaque {
                    v2_opaque = Some(batch);
                } else {
                    self.reload_overlay_draw = Some(batch);
                }
                None
            } else {
                let was_blocked = self.reload_overlay_shown();
                self.reload_overlay_v2_policy = None;
                let mut canceled = false;
                let mut draw = None;
                if mod_api::__private::listened(mod_api::HookId::ReloadOverlay) {
                    let mut batch = HudBatch::new(size, self.settings.gui_scale_inputs());
                    self.native_reload_overlay(progress, stage, line, &mut batch, &mut canceled);
                    draw = canceled.then_some(batch);
                }
                self.reload_overlay_hidden = canceled;
                self.reload_overlay_draw = draw;
                if !was_blocked && !canceled {
                    // Input blocking resumed (from v1 cancel or a non-blocking v2 replacement):
                    // let go of what was pressed while it was live (`KeyMapping.releaseAll`).
                    self.clear_held_inputs_for_overlay();
                }
                (!canceled).then_some((frame, style, logo))
            }
        } else if self.title.is_some() || self.screen != Screen::Playing || self.player.is_none() {
            // The title and disconnect screens never run the shader build, so drop any
            // shader overlay rather than letting it stick.
            self.shader_reload_overlay = None;
            self.reload_overlay_v2_policy = None;
            self.shader_toggle_pending = false;
            None
        } else {
            let shaders_loading = self.shader_toggle_pending
                || self
                    .renderer
                    .as_ref()
                    .is_some_and(|r| r.shader_pack_loading());
            if shaders_loading
                && self
                    .shader_reload_overlay
                    .as_ref()
                    .is_none_or(|o| o.is_finished())
            {
                self.reload_overlay_v2_policy = None;
                let spec = self.reload_transition_spec().for_shader_compile();
                self.shader_reload_overlay = Some(
                    horizon_client::level_loading::ReloadOverlay::with_spec(spec),
                );
            }
            let now = Instant::now();
            let mut active = None;
            if let Some(overlay) = &mut self.shader_reload_overlay {
                if !shaders_loading
                    && !overlay.is_finished()
                    && (self.reload_overlay_v2_policy.is_some() || overlay.ready_to_finish(now))
                {
                    overlay.finish(now);
                }
                let complete = match self.reload_overlay_v2_policy {
                    Some(rep) => packs::v2_overlay_complete(overlay, now, rep),
                    None => overlay.complete(now),
                };
                if complete {
                    self.shader_reload_overlay = None;
                    self.reload_overlay_v2_policy = None;
                } else {
                    let actual = if shaders_loading { 0.75 } else { 1.0 };
                    let frame = overlay.frame(now, actual, self.frame_ticks);
                    self.shader_overlay_frame = shaders_loading;
                    active = Some((
                        frame,
                        actual,
                        overlay.elapsed_ms(now),
                        overlay.finishing_ms(now),
                    ));
                }
            }
            if let Some((frame, actual, elapsed_ms, finishing_ms)) = active {
                let gui = Self::gui_metrics(size, self.settings.gui_scale_inputs());
                let (style, logo) = Self::native_loading_overlay_brand(
                    self.settings.file.bool("darkMojangStudiosBackground"),
                    gui.width,
                    gui.height,
                    mod_api::LoadingOverlayPhase::Startup,
                    frame.progress,
                );
                let v2_state = mod_api::ReloadOverlayState::new(
                    mod_api::ReloadOverlayCause::ShaderCompile,
                    actual,
                    style,
                )
                .with_timing(
                    frame.progress,
                    elapsed_ms,
                    self.frame_ticks * 50.0,
                    finishing_ms,
                );
                if let Some((batch, rep)) = self.try_reload_overlay_v2(size, v2_state, "") {
                    let was_blocked = self.reload_overlay_shown();
                    self.reload_overlay_v2_policy = Some(rep);
                    if !was_blocked && rep.block_input {
                        self.clear_held_inputs_for_overlay();
                    }
                    if rep.opaque {
                        v2_opaque = Some(batch);
                    } else {
                        self.reload_overlay_draw = Some(batch);
                    }
                    None
                } else {
                    self.reload_overlay_v2_policy = None;
                    Some((frame, style, logo))
                }
            } else {
                None
            }
        };
        if self.shader_toggle_pending
            && (self.reload_overlay_v2_policy.is_some_and(|rep| {
                let elapsed = self
                    .shader_reload_overlay
                    .as_ref()
                    .map_or(350.0, |o| o.elapsed_ms(Instant::now()));
                packs::shader_toggle_v2_ready(rep, elapsed)
            }) || matches!(
                &reload_frame,
                Some((frame, style, _))
                    if frame.is_opaque(style)
                        || !matches!(
                            frame.phase,
                            horizon_client::level_loading::OverlayPhase::Enter { .. }
                        )
            ))
        {
            self.shader_toggle_pending = false;
            if self.title.is_none() && self.player.is_some() {
                self.tick_shader_pack_loading();
            }
        }
        if let Some(mut hud) = v2_opaque {
            self.finish_opaque_overlay_batch(&mut hud);
            pr.lap("pr_loading");
            drop(prepare);
            let result = consume(self.renderer.as_mut().unwrap(), &loading_frame(&hud));
            self.hud_throttle.frame_ended(matches!(result, Ok(true)));
            return result;
        }
        if let Some((frame, style, logo)) = &reload_frame
            && frame.is_opaque(style)
        {
            let mut hud = HudBatch::new(size, self.settings.gui_scale_inputs());
            frame.draw(&mut hud, &self.gui.atlas, style, logo);
            pr.lap("pr_loading");
            drop(prepare);
            let result = consume(self.renderer.as_mut().unwrap(), &loading_frame(&hud));
            self.hud_throttle.frame_ended(matches!(result, Ok(true)));
            return result;
        }
        if let Some((progress, next)) = self.loading_overlay_preview_frame() {
            let now = Instant::now();
            let elapsed_ms = match self.loading_overlay_preview.get() {
                Some(LoadingOverlayPreview::Showing { start, .. }) => {
                    now.duration_since(start).as_secs_f32() * 1000.0
                }
                _ => 0.0,
            };
            let finishing = matches!(next, LoadingOverlayPreview::Closing);
            if finishing {
                if self.loading_overlay_preview_finished.get().is_none() {
                    self.loading_overlay_preview_finished.set(Some(now));
                }
            } else {
                self.loading_overlay_preview_finished.set(None);
            }
            let finishing_ms = self
                .loading_overlay_preview_finished
                .get()
                .map(|at| now.duration_since(at).as_secs_f32() * 1000.0);
            let gui = Self::gui_metrics(size, self.settings.gui_scale_inputs());
            let (style, _) = Self::native_loading_overlay_brand(
                self.settings.file.bool("darkMojangStudiosBackground"),
                gui.width,
                gui.height,
                mod_api::LoadingOverlayPhase::Preview,
                progress,
            );
            let v2_state = mod_api::ReloadOverlayState::new(
                mod_api::ReloadOverlayCause::Preview,
                progress,
                style,
            )
            .with_timing(progress, elapsed_ms, self.frame_ticks * 50.0, finishing_ms);
            if let Some((mut hud, rep)) = self.try_reload_overlay_v2(size, v2_state, "") {
                let was_blocked = self.loading_overlay_preview_blocks_input();
                self.loading_overlay_preview_policy.set(Some(rep));
                if !was_blocked && rep.block_input {
                    self.clear_held_inputs_for_overlay();
                }
                let keep_alive = finishing_ms.is_some_and(|ms| {
                    rep.keep_alive && ms < mod_api::MAX_RELOAD_OVERLAY_KEEP_ALIVE_MS as f32
                });
                let clear_finished = !keep_alive && finishing;
                let advance = if keep_alive {
                    self.loading_overlay_preview.get()
                } else {
                    Some(next)
                };
                if rep.opaque {
                    self.finish_opaque_overlay_batch(&mut hud);
                    pr.lap("pr_loading");
                    drop(prepare);
                    let result = consume(self.renderer.as_mut().unwrap(), &loading_frame(&hud));
                    self.frame_drawn = matches!(result, Ok(true));
                    self.hud_throttle.frame_ended(self.frame_drawn);
                    if self.frame_drawn {
                        if clear_finished {
                            self.loading_overlay_preview_finished.set(None);
                        }
                        self.loading_overlay_preview.set(advance);
                    }
                    return result;
                }
                if clear_finished {
                    self.loading_overlay_preview_finished.set(None);
                }
                self.reload_overlay_draw = Some(hud);
                self.loading_overlay_preview.set(advance);
            } else {
                self.loading_overlay_preview_finished.set(None);
                self.loading_overlay_preview_policy.set(None);
                let mut hud = HudBatch::new(size, self.settings.gui_scale_inputs());
                Self::draw_native_loading_overlay(
                    &mut hud,
                    &self.gui.atlas,
                    "",
                    progress,
                    self.settings.file.bool("darkMojangStudiosBackground"),
                    mod_api::LoadingOverlayPhase::Preview,
                );
                pr.lap("pr_loading");
                drop(prepare);
                let result = consume(self.renderer.as_mut().unwrap(), &loading_frame(&hud));
                self.frame_drawn = matches!(result, Ok(true));
                self.hud_throttle.frame_ended(self.frame_drawn);
                if self.frame_drawn {
                    self.loading_overlay_preview.set(Some(next));
                }
                return result;
            }
        }
        pr.lap("pr_setup");
        if mod_api::__private::listened(mod_api::HookId::RenderFrame)
            && self.title.is_none()
            && self.player.is_some()
            && !self.remote_screen_up()
            && self
                .remote
                .as_ref()
                .is_none_or(|remote| remote.reconfiguring.is_none())
            && self.pending_save.is_none()
        {
            let mut gui_only = false;
            self.native_render_frame(&mut gui_only);
            if gui_only {
                self.native_camera_frame = None;
                self.locator_camera = None;
                self.screen_blur_requested.set(false);
                // The inventory preview in the HUD below draws the player model,
                // so this frame's poses are extracted before it, as in the world pass.
                self.extract_arm_poses();
                let mut hud = self.prepare_frame_hud(size, reload_frame);
                hud.dynamic_store = Some(self.dynamic_textures.gpu_store());
                hud.dynamic_commands = self.dynamic_textures.take_commands();
                hud.patches.append(&mut self.map_patches);
                hud.patches.append(self.text_patches.get_mut());
                pr.lap("pr_hud");
                drop(prepare);
                return self.draw_gui_only_frame(hud, consume);
            }
        }
        let alpha = self.frame_world_partial_tick();
        // Camera.getCameraEntityPartialTicks: the view, the hand and the
        // player's own model stay smooth while the level is frozen.
        let camera_alpha = self.clock.camera_fraction();
        self.apply_requested_camera_type();
        let vanilla = self.camera_view(camera_alpha as f32);
        let mod_camera = !self.shows_panorama();
        // Asked for again each frame, in `camera_pose` or `camera_roll`.
        self.hand_follows_camera.set(false);
        let view = vanilla.map(|view| {
            if mod_camera {
                self.native_camera_pose_now(camera_alpha as f32, view)
            } else {
                view
            }
        });
        let sequence = self.sequence_frame_roll.take();
        // A sequence's `camera_roll` was asked ahead of this frame: what it asked of the
        // hand still holds.
        if matches!(sequence, Some((_, true))) {
            self.hand_follows_camera.set(true);
        }
        let sequence_roll = sequence.map(|(roll, _)| roll);
        self.posed_roll = if mod_camera && view.is_some() {
            self.control_camera
                .and_then(|camera| camera.roll)
                .or(sequence_roll)
                .unwrap_or_else(|| self.native_camera_roll_now(camera_alpha as f32))
        } else {
            0.0
        };
        // What faces the camera (particles, item sprites, block entity text) faces a mod's.
        // A spectated entity's view is not the local player's yaw and pitch
        // (`Camera.setup` reads the camera entity), so it is kept too.
        let spectating = self.spectated_camera_snapshot().is_some();
        self.posed_rotation = view
            .filter(|posed| spectating || Some(*posed) != vanilla)
            .map(|(_, yaw, pitch)| (yaw, pitch));
        let eye = view.map(|_| {
            (
                glam::DVec3::from_array(self.view.eye),
                self.view.eye_rotation,
            )
        });
        let (camera, underwater, view_yaw, view_pitch) = match view {
            Some((c, yaw, pitch)) => (
                c,
                self.camera_submersion([c.x, c.y, c.z]) == horizon_client::fog::FogType::Water,
                yaw,
                pitch,
            ),
            None => (
                glam::DVec3::new(0.5, 100.0, 0.5),
                false,
                self.yaw,
                self.pitch,
            ),
        };
        pr.lap("pr_camera");
        self.update_audio_listener([camera.x, camera.y, camera.z], view_yaw, view_pitch);
        pr.lap("pr_listener");
        let block = [
            camera.x.floor() as i32,
            camera.y.floor() as i32,
            camera.z.floor() as i32,
        ];
        // LevelRenderer.compileSections uses the positioned camera, including a
        // spectator's view and third-person pullback, to identify nearby edits.
        self.flush_immediate_meshes(Some(block));
        // The camera inside an opaque block sees nothing through it: disable.
        let cave_culling = !self
            .res
            .facts()
            .get(self.world.drawn_block(block[0], block[1], block[2]))
            .solid_render;
        // The cave culling search runs on its worker while the frame is prepared.
        if cave_culling
            && self.title.is_none()
            && let Some(renderer) = self.renderer.as_mut()
        {
            horizon_client::spans::time("occlusion", || {
                renderer.start_occlusion(camera, (self.streaming.radius * 16) as f32)
            });
        }
        self.wake_hidden_meshes(camera, cave_culling);
        pr.lap("pr_occlusion");
        let biome = self
            .world
            .chunks
            .get(&(block[0] >> 4, block[2] >> 4))
            .map(|c| c.biome(block[0], block[1], block[2]))
            .unwrap_or(0);
        let environment = self.view_environment();
        // EnvironmentAttributeProbe: the spatially interpolated biome colours,
        // Gaussian-weighted over the biomes around the camera at each quart cell's
        // block 4q + 2 (26.4's SpatialAttributeInterpolator; the cell's own biome
        // where the column holds one per quart cell), plains where no chunk is loaded.
        let biomes = world_biomes!(self);
        let weights = {
            let chunks = &self.world.chunks;
            let plains = biomes.id("minecraft:plains");
            horizon_client::biome::gaussian_weights(camera.to_array(), |qx, qy, qz| {
                chunks
                    .get(&(qx >> 2, qz >> 2))
                    .map_or(plains, |c| c.biome(qx * 4 + 2, qy * 4 + 2, qz * 4 + 2))
            })
        };
        // visual/water_fog_color: no dimension sets it, its default is #050533.
        let water_fog = horizon_client::biome::blend_rgb(&weights, |b| {
            horizon_client::biome::rgb(biomes.get(b).water_fog)
        });
        // The attribute stack, with the camera's biome mix in the probe's order; the biome
        // maps as the packs left them.
        let attributes_of = |b: u16| {
            let info = biomes.get(b);
            environment.biome(&info.name).unwrap_or(&info.attributes)
        };
        let mut blend = horizon_world::environment_system::BiomeBlend::default();
        for &(b, weight) in &weights {
            blend.accumulate(weight, attributes_of(b));
        }
        // The packs' biome post-process group, mixed the same way where they set one.
        let empty = horizon_world::environment_attributes::AttributeMap::default();
        let post_of = |b: u16| {
            environment
                .biome_post(&biomes.get(b).name)
                .unwrap_or(&empty)
        };
        let mut post_blend = horizon_world::environment_system::BiomeBlend::default();
        if environment.has_biome_post() {
            for &(b, weight) in &weights {
                post_blend.accumulate(weight, post_of(b));
            }
        }
        let (rain, thunder) = self.view_weather(alpha as f32);
        // What the packs' attribute expressions read (only a pack's stack has any).
        let mut polytone_frame = None;
        if self.pack.environments.is_some()
            || self.pack.polytone_particles.is_some()
            || self.pack.polytone_post.is_some()
            || self.gui.atlas.text_shaders.needs_frame()
        {
            let light = self.world.light(block[0], block[1], block[2]);
            let frame = horizon_client::environment::Frame {
                rain,
                thunder,
                game_time: self.world.game_time,
                day_time: self.view_day_time(),
                render_distance: self.streaming.radius,
                sky_type: match self.dimension_type().skybox {
                    horizon_world::dimension_type::Skybox::Overworld => 1,
                    horizon_world::dimension_type::Skybox::End => 2,
                    horizon_world::dimension_type::Skybox::None => 0,
                },
                dimension: self.dim.id().to_owned(),
                player: self.player.as_ref().map_or(camera.to_array(), |p| {
                    [p.position.x, p.position.y, p.position.z]
                }),
                player_velocity: self
                    .player
                    .as_ref()
                    .map_or([0.0; 3], |p| [p.velocity.x, p.velocity.y, p.velocity.z]),
                player_on_ground: self.player.as_ref().is_some_and(|p| p.ground.on_ground),
                in_water: underwater,
                camera: camera.to_array(),
                sky_light: i32::from(light >> 4),
                block_light: i32::from(light & 15),
                biome: biomes.get(biome).name.clone(),
                temperature: biomes.get(biome).temperature,
                downfall: biomes.get(biome).downfall,
            };
            if let Some(particles) = &self.pack.polytone_particles
                && let Ok(mut f) = particles.frame.write()
            {
                f.clone_from(&frame);
            }
            polytone_frame = Some(frame.clone());
            environment.set_frame(frame);
        }
        let view_day_time = self.view_day_time();
        // A timeline track reads the clock its timeline names; the clock
        // the viewed day time follows is the viewed day time itself (with
        // any view override applied), every other clock its own total --
        // so an overworld-named track in another dimension reads the
        // overworld clock, not this dimension's day time.
        let clock = |name: &str| {
            if name == self.active_clock() {
                view_day_time
            } else {
                self.named_clock_time(name)
            }
        };
        let mut sky = environment.sample(&horizon_client::environment::Sample {
            day_time: view_day_time,
            clock: Some(&clock),
            rain,
            thunder,
            blend: Some(&blend),
            biome: Some(attributes_of(biome)),
            post_blend: Some(&post_blend),
            post_biome: Some(post_of(biome)),
        });
        self.end_flash_sky(&mut sky, alpha);
        // Shader pack uniforms can be absent, and use the world's weather rather than the
        // camera's. Resource pack lighting always follows the view, even without shaders.
        sky.lightmap_world = match self.dim {
            Dim::Overworld => 0,
            Dim::Nether => -1,
            Dim::End => 1,
            Dim::Extra(_) => 2,
        };
        if self.flash > 0 && !self.settings.file.bool("hideLightningFlashes") {
            // ClientLevel's flash layer while skyFlashTime > 0: the sky colour
            // moves 22% of the way to (0.8, 0.8, 1.0).
            let flash = [0.8, 0.8, 1.0];
            sky.sky_color =
                std::array::from_fn(|i| sky.sky_color[i] + (flash[i] - sky.sky_color[i]) * 0.22);
            sky.sky_light_factor = 1.0;
            sky.lightning_flash = true;
        }
        pr.lap("pr_environment");
        let mut lines = Vec::new();
        let visuals = if self.title.is_none() {
            self.native_frame_visuals(alpha, &mut lines)
        } else {
            native_visuals::FrameVisuals::default()
        };
        let emissive_layers = if self.title.is_none() {
            let mut requests = Vec::new();
            self.native_emissive(&mut requests);
            // Native mods' overlays first, then the packs' OptiFine emissive blocks.
            horizon_client::native_emissive::table(
                &self.pack.render.sprite_layers,
                requests,
                &self.pack.render.emissive,
            )
        } else {
            Vec::new()
        };
        pr.lap("pr_native_visuals");
        let view = horizon_client::camera::view_matrix(view_yaw, view_pitch);
        let at = camera.to_array();
        // GameRenderer.render3dHud: the debug crosshair, first person with the HUD shown.
        let mut crosshair = horizon_client::gizmos::Gizmos::default();
        if debug_crosshair_drawn(
            self.debug_crosshair(),
            self.camera_type.is_first_person(),
            self.ui.hide_gui,
            self.shows_panorama(),
            self.overlay_holds_view(),
        ) {
            let scale = Self::gui_metrics(size, self.settings.gui_scale_inputs()).scale;
            crosshair.debug_crosshair(at, view_pitch, view_yaw, scale);
            // Its pass draws with the view alone, no pose: a mod's roll turns the axes about
            // the view direction instead, so they turn with the world.
            if self.posed_roll != 0.0 {
                let turn =
                    view.inverse() * horizon_client::camera::view_roll(self.posed_roll) * view;
                crosshair.turn_on_top(at, turn.as_dmat4());
            }
        }
        let debug_crosshair = horizon_client::gizmos::camera_relative(&crosshair.on_top, at, view);
        // LevelExtractor.extractBlockOutline: model translucency controls draw order;
        // no outline when an entity is targeted (Minecraft.hitResult an EntityHitResult).
        let mut outline_after_terrain = false;
        // GameRenderer.shouldRenderBlockOutline: not with the HUD hidden (F1), and only for a
        // player who may build. Adventure players only get one with a CAN_BREAK or
        // CAN_PLACE_ON item matching the block, and spectators only over a block that
        // shows as interactable in spectator mode (a menu block or a portal), whether
        // or not Horizon opens its menu for them. An open screen does not hide it:
        // vanilla checks the HUD and the game mode, not the screen.
        let adventure = self.mode == horizon_client::command::args::GameMode::Adventure;
        self.ask_crosshair();
        let spectator_hit = if self.spectator() { self.pick() } else { None };
        let can_build = self.may_build()
            || adventure
            || spectator_hit.is_some_and(|h| self.block_outline_allowed(&h));
        let entity_targeted = self.entity_targeted();
        let panorama = self.shows_panorama();
        let draw_outline =
            block_outline_drawn(self.ui.hide_gui, entity_targeted, can_build, panorama);
        let block_hit = if draw_outline {
            spectator_hit.or_else(|| self.pick())
        } else {
            None
        };
        let outline = if draw_outline {
            block_hit
                .as_ref()
                .filter(|h| self.block_outline_allowed(h))
                .filter(|h| {
                    let state = self.crosshair_state(h.pos);
                    let mut canceled = false;
                    self.native_block_highlight(h.pos, state, alpha as f32, &mut canceled);
                    !canceled
                })
                .map(|h| {
                    let state = self.crosshair_state(h.pos);
                    let f = self.res.facts().get(state);
                    outline_after_terrain = self
                        .pack
                        .render
                        .model_catalog
                        .collect(state, BlockPos::new(h.pos[0], h.pos[1], h.pos[2]))
                        .is_ok_and(|models| {
                            models
                                .iter()
                                .any(|(_, model)| model.faces.iter().any(|f| f.translucent))
                        });
                    let o = if f.outline_offset {
                        self.pack
                            .context
                            .tables
                            .offset(state, h.pos[0], h.pos[2])
                            .unwrap_or([0.0; 3])
                    } else {
                        [0.0; 3]
                    };
                    let p = h.pos.map(f64::from);
                    if let Some(published) = self.published_shapes(state, h.pos) {
                        return published
                            .outline_shape()
                            .edges()
                            .iter()
                            .map(|e| std::array::from_fn(|i| p[i % 3] + e[i]))
                            .collect();
                    }
                    if let Some(edges) = self
                        .collision
                        .cached_shapes()
                        .context_outline_edges(state, self.outline_context_kind())
                    {
                        return edges
                            .iter()
                            .map(|e| std::array::from_fn(|i| p[i % 3] + o[i % 3] + e[i]))
                            .collect();
                    }
                    if let Some(b) = self.context_outline(h.pos, state, true, &self.be_anims) {
                        return horizon_client::blocks::cube_edges()
                            .iter()
                            .map(|e| {
                                std::array::from_fn(|i| {
                                    let k = i % 3;
                                    p[k] + b[k] + e[i] * (b[k + 3] - b[k])
                                })
                            })
                            .collect();
                    }
                    f.outline_edges
                        .iter()
                        .map(|e| std::array::from_fn(|i| p[i % 3] + o[i % 3] + e[i]))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        pr.lap("pr_outline");
        let title = self.shows_panorama();
        let (yaw, pitch) = if title {
            // PanoramaRenderer: the title cube spins at 0.1 degrees per tick, pitched 10 degrees.
            (
                self.panorama_rotation.update(
                    self.started.elapsed().as_secs_f32(),
                    self.settings.file.double("panoramaScrollSpeed") as f32,
                ),
                10.0,
            )
        } else {
            (view_yaw, view_pitch)
        };
        let fov_degrees = if title {
            85.0
        } else {
            self.fov_degrees(camera_alpha as f32, camera.to_array())
        };
        let camera_effects = !title;
        let bob = if !camera_effects {
            glam::Mat4::IDENTITY
        } else {
            self.bob_matrix(camera_alpha as f32)
        };
        let spin = if !camera_effects {
            glam::Mat4::IDENTITY
        } else {
            self.spinning_matrix(camera_alpha as f32)
        };
        // A mod's roll turns the camera itself (NeoForge's ComputeCameraAngles roll), so it sits
        // last in the pose, right in front of the view rotation: the world, its culling, the
        // sky, the packs' model-view and `Camera.view` all read `bob * spin`. The hand takes
        // `bob` alone and stays level. Not gated by `camera_effects` or Distortion Effects.
        let spin = if self.posed_roll == 0.0 {
            spin
        } else {
            spin * horizon_client::camera::view_roll(self.posed_roll)
        };
        let terrain_distance = self.terrain_distance();
        let distance = (terrain_distance * 16) as f32;
        let depth_far =
            horizon_client::camera::depth_far(terrain_distance, self.settings.cloud_range);
        let world_camera_active = !title && self.player.is_some();
        self.screen_blur_requested.set(false);
        self.extract_native_camera_frame(
            world_camera_active,
            camera,
            yaw,
            pitch,
            fov_degrees,
            depth_far,
            size,
            camera_alpha as f32,
            bob * spin,
        );
        let _projection_frame = world_camera_active.then(|| self.activate_projection_frame());
        pr.lap("pr_projection");
        // Held-arm poses for this frame's draws, extracted before the HUD builds
        // its inventory preview of the player model, so the preview and the
        // world geometry pose the arms the same way.
        // Local player skin override is resolved once here; the HUD's skin resolution
        // re-applies it (see `reapply_local_player_skin_override`) so previews and
        // world/hand extraction below all draw the override, and it is restored after
        // the hand.
        if !title {
            self.extract_arm_poses();
            self.apply_local_player_skin_override();
            // The mods' `set_player_pose`: each player model's body for this frame, before any
            // is drawn, the inventory's preview of the player in the HUD as much as the entity
            // pass.
            self.pose_players(alpha as f32);
        }
        // GUI hooks project against this frame's camera, including its bob/spin and FOV.
        let mut hud = self.prepare_frame_hud(size, reload_frame);
        pr.lap("pr_hud");
        self.locator_camera =
            (!title).then_some((camera.to_array(), view_yaw, view_pitch, fov_degrees));
        let mut requested_post_effects = self.requested_post_effects();
        // The packs' Polytone post chains, after vanilla's (#11486).
        let game_ticks = self.world.game_time as f64 + alpha;
        let delta_ticks = (game_ticks - self.polytone_post_ticks).clamp(0.0, 20.0) as f32;
        self.polytone_post_ticks = game_ticks;
        let text_shaders = &self.gui.atlas.text_shaders;
        let mut polytone_extras = match &polytone_frame {
            Some(frame) if self.pack.polytone_post.is_some() || text_shaders.needs_frame() => {
                let view = bob * spin * horizon_client::camera::view_matrix(yaw, pitch);
                let globals = horizon_client::polytone_post::PolyGlobals {
                    // 26.3's reverse-Z projection, as the world's (and its depth) is.
                    projection: glam::Mat4::perspective_rh(
                        fov_degrees.to_radians(),
                        size[0] as f32 / size[1].max(1) as f32,
                        depth_far,
                        0.05,
                    ),
                    model_view: view,
                    sun_angle: sky.sun_angle.to_radians() - std::f32::consts::FRAC_PI_2,
                    day_time: self.view_day_time().rem_euclid(24000) as f32,
                    delta_time: delta_ticks,
                    player: self.player.as_ref().map_or(camera.to_array(), |p| {
                        [p.position.x, p.position.y, p.position.z]
                    }),
                };
                if !title {
                    text_shaders.prepare_frame(&mut hud, frame, &globals);
                }
                self.pack.polytone_post.as_ref().map(|post| {
                    let (effects, extras) = post.frame(frame, &globals);
                    requested_post_effects.extend(effects);
                    extras
                })
            }
            _ => None,
        };
        if !title && self.player.is_some() {
            let mut requests = Vec::new();
            self.native_mod_post_effects(alpha as f32, self.screen_effect_scale(), &mut requests);
            for entry in requests {
                let effect = entry.answer;
                if !mod_api::__private::owns_namespace(entry.mod_id, effect.id.namespace())
                    || effect
                        .id
                        .path()
                        .split('/')
                        .any(|p| matches!(p, "" | "." | ".."))
                {
                    continue;
                }
                let params = effect.params.map(|v| if v.is_finite() { v } else { 0.0 });
                polytone_extras
                    .get_or_insert_default()
                    .mod_effects
                    .insert(effect.id.to_string(), params);
            }
            if let Some(extras) = &polytone_extras {
                requested_post_effects.extend(extras.mod_effects.keys().cloned());
            }
        }

        // This frame's warp, before the culls that keep what it bends into view.
        let world_warp = if title {
            None
        } else {
            self.frame_world_warp(camera)
                .and_then(horizon_client::gfx::WorldWarp::installed)
        };
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.set_world_warp(world_warp);
        }
        // A panorama looks from the camera entity's eye, also in a third-person view.
        if let Some(renderer) = self.renderer.as_mut().filter(|_| !title) {
            renderer.set_cube_capture_eye(eye.map_or(camera, |e| e.0));
        }
        self.view_frustum =
            self.world_view_frustum(camera, [fov_degrees, yaw, pitch], bob * spin, depth_far);
        self.streaming.set_view(camera, self.view_frustum);
        // The world is jittered by the player's TAA or by a pack's `[frame] jitter`.
        let jittered =
            self.settings.horizon.taa || self.renderer.as_ref().is_some_and(|r| r.pack_jitters());
        let billboard_frustum = if jittered {
            self.renderer.as_ref().map(|r| {
                r.camera_frustum_with_jitter(fov_degrees, yaw, pitch, bob * spin, depth_far)
            })
        } else {
            self.view_frustum
        };
        // Keep the buffer local while builders need mutable access to the game.
        let mut entities = std::mem::take(&mut self.entity_vertices);
        entities.clear();
        let mut static_block_entities = std::sync::Arc::from([]);
        let mut visible_static_block_entity_sections = Vec::new();
        let mut static_block_entity_stats = StaticCacheFrameStats::default();
        let mut still_skulls = StillSkullFrame::default();
        self.see_through_vertices.clear();
        self.glowing_vertices.get_mut().clear();
        self.shadow_only_vertices.get_mut().clear();
        pr.lap("pr_entity_setup");
        // The pack is chosen before entity geometry, so a pack that starts this frame
        // keeps block-entity models in the CPU stream instead of dropping them.
        let mut pack_inputs = if title {
            Default::default()
        } else {
            self.shader_pack_inputs(camera, alpha as f32, &sky)
        };
        if !title
            && self.screen == Screen::Playing
            && self.player.is_some()
            && self.pack_reload.is_none()
            && self.shader_reload_overlay.is_none()
            && self
                .renderer
                .as_ref()
                .is_some_and(|r| r.shader_pack_loading())
        {
            // Building `pack_inputs` above can kick off a shader-pack compile mid-frame.
            // Show the covered opaque fallback immediately so no unshaded frame flashes,
            // and arm the shared overlay for subsequent frames.
            self.shader_overlay_frame = true;
            let spec = self.reload_transition_spec().for_shader_compile();
            let mut overlay = horizon_client::level_loading::ReloadOverlay::with_spec(spec);
            let frame = overlay.frame(Instant::now(), 0.0, self.frame_ticks);
            let gui = Self::gui_metrics(size, self.settings.gui_scale_inputs());
            let (style, _) = Self::native_loading_overlay_brand(
                self.settings.file.bool("darkMojangStudiosBackground"),
                gui.width,
                gui.height,
                mod_api::LoadingOverlayPhase::Startup,
                frame.progress,
            );
            let v2_state = mod_api::ReloadOverlayState::new(
                mod_api::ReloadOverlayCause::ShaderCompile,
                0.0,
                style,
            )
            .with_timing(frame.progress, 0.0, self.frame_ticks * 50.0, None);
            self.shader_reload_overlay = Some(overlay);
            if let Some((mut batch, rep)) = self.try_reload_overlay_v2(size, v2_state, "") {
                let was_blocked = self.reload_overlay_shown();
                self.reload_overlay_v2_policy = Some(rep);
                if !was_blocked && rep.block_input {
                    self.clear_held_inputs_for_overlay();
                }
                if rep.opaque {
                    self.finish_opaque_overlay_batch(&mut batch);
                    pr.lap("pr_loading");
                    drop(prepare);
                    return self
                        .renderer
                        .as_mut()
                        .unwrap()
                        .render(&loading_frame(&batch));
                }
                hud.append(&mut batch);
            } else {
                self.reload_overlay_v2_policy = None;
                Self::draw_native_loading_overlay(
                    &mut hud,
                    &self.gui.atlas,
                    "",
                    0.0,
                    self.settings.file.bool("darkMojangStudiosBackground"),
                    mod_api::LoadingOverlayPhase::Startup,
                );
                pr.lap("pr_loading");
                drop(prepare);
                return self.renderer.as_mut().unwrap().render(&loading_frame(&hud));
            }
        }
        // Building the frame inputs can install a native pack on this frame.
        if !entity_targeted
            && !panorama
            && self
                .renderer
                .as_ref()
                .is_some_and(|r| r.native_pack_name().is_some())
        {
            let selected_hit = if draw_outline {
                block_hit
            } else {
                spectator_hit.or_else(|| self.pick())
            };
            pack_inputs.selected_block = selected_hit.map(|hit| {
                let state = self.crosshair_state(hit.pos);
                (hit.pos, Self::block_particle_layer(&self.pack, state))
            });
        }
        let mut additive = self.particles.take_additive();
        if !title {
            let (built, static_sections, visible_static_sections, static_stats, skulls) =
                spans::time("entity_geometry", || {
                    self.entity_geometry(camera, alpha, billboard_frustum, entities, &mut additive)
                });
            entities = built;
            static_block_entities = static_sections;
            visible_static_block_entity_sections = visible_static_sections;
            static_block_entity_stats = static_stats;
            still_skulls = skulls;
        } else {
            // No level behind the panorama, so no entity either: the GPU path's
            // draws are started by `begin_skinning`, which only `entity_geometry`
            // runs, and would otherwise stay those of the last world frame and
            // be drawn over the title (#8192). Its models stay stored.
            self.skin_frame.get_mut().clear_draws();
        }
        // After the entities: a mod may have hidden a bobber, and its line with it.
        let fishing = self.fishing_line(alpha, size);
        let fishing_end = fishing.len();
        lines.splice(0..0, fishing);
        pr.lap("pr_entities");
        let bolts = if title {
            Vec::new()
        } else {
            self.drawn_bolts(camera)
        };
        pr.lap("pr_bolts");
        let (celestial, stars) = if title {
            (Vec::new(), None)
        } else if self.overworld_skybox()
            && self.potions.effects.get("darkness").is_none()
            && self.potions.effects.get("blindness").is_none()
        {
            // Camera.doesMobEffectBlockSky: no sun, moon or stars.
            self.celestial_geometry(&sky, rain)
        } else if self.end_skybox() && self.settings.horizon.sky {
            (self.end_flash_geometry(), None)
        } else {
            (Vec::new(), None)
        };
        self.custom_sky_frame([camera.x, camera.y, camera.z], &sky, (rain, thunder), title);
        pr.lap("pr_celestial");
        let (mut hand, hand_items) = if title || self.scoping() {
            self.hand_shading.clear();
            Default::default()
        } else {
            self.hand_geometry(camera_alpha)
        };
        // GameRenderer.render3dHud: the screen effects after the hand, in
        // its pass (the hand pass draws with `bob * view`).
        if !title {
            let view = bob * horizon_client::camera::view_matrix(yaw, pitch);
            let aspect = size[0] as f32 / size[1].max(1) as f32;
            self.item_activation_geometry(camera_alpha as f32, view, aspect, &mut hand);
        }
        pr.lap("pr_hand");
        self.restore_local_player_skin();
        let hud_fov = self.hud_fov_degrees(camera_alpha as f32, camera.to_array());
        let screen = if title {
            Vec::new()
        } else {
            let scale = self
                .player
                .as_mut()
                .and_then(|p| p.attribute("minecraft:scale").ok())
                .unwrap_or(1.0) as f32;
            let hand_projection = horizon_client::camera::hand_projection(
                hud_fov,
                size[0] as f32,
                size[1].max(1) as f32,
                depth_far,
            );
            self.screen_quads(alpha as f32, size, scale, hand_projection)
        };
        self.outline_fill(&outline, camera, &mut entities);
        pr.lap("pr_screen_end");
        let weather = if title {
            Vec::new()
        } else {
            self.frame_weather(camera, alpha)
        };
        let border = (!title)
            .then(|| self.border_draw(camera.to_array(), alpha as f32))
            .flatten();
        let see_through = std::mem::take(&mut self.see_through_vertices);
        pr.lap("pr_weather_border");
        if title {
            self.dynamic_lights.clear();
        } else {
            self.gather_dynamic_lights(camera, alpha);
        }
        pr.lap("pr_lights");
        pack_inputs.frame_timing = self.frame_timing();
        pr.lap("pr_shader_inputs");
        // Fog hooks may clear particles too. They must run before the final clear
        // boundary, not while constructing Frame after geometry has been extracted.
        let fog = self.frame_fog(camera, &sky, biome, water_fog);
        if !title {
            // Cloud colour follows the frame's sky, as fog does: a client mod may tint it
            // or hide the clouds, and only the picture follows.
            let mut cloud_color = sky.cloud_color;
            self.native_compute_cloud_color(alpha as f32, camera.to_array(), &mut cloud_color);
            sky.cloud_color = horizon_client::clouds::accepted_color(sky.cloud_color, cloud_color);
            self.client_particle_geometry(camera, alpha, fov_degrees, &mut entities);
        }
        let mut world_geometry = self.world_geometry.take().expect("view storage");
        let mut g = self.fill_world_geometry(
            title,
            camera.to_array(),
            view,
            alpha,
            &mut world_geometry,
            &mut entities,
        );
        // FishingHookRenderer's line, then DebugRenderer: chunk borders and
        // hitboxes (F3+G, F3+B) and mod rims in their usual order.
        let have_rims = lines.len() != fishing_end;
        let gizmo_count = g.lines.len();
        // Without other lines the gizmos' list is the frame's: nothing to copy.
        if lines.is_empty() {
            std::mem::swap(&mut lines, &mut g.lines);
        } else {
            lines.append(&mut g.lines);
        }
        if have_rims {
            lines[fishing_end..].rotate_right(gizmo_count);
        }
        let debug_lines_on_top = horizon_client::gizmos::camera_relative(&g.on_top, at, view);
        pr.lap("pr_debug");
        let debug_lines = horizon_client::gizmos::camera_relative(&lines, at, view);
        // The larger of the two lists takes the next frame's gizmos.
        lines.clear();
        if lines.capacity() > g.lines.capacity() {
            g.lines = lines;
        }
        g.on_top.clear();
        self.gizmo_scratch = g;
        let colored_lights = if self.title.is_none() {
            visuals.finish(self, camera)
        } else {
            Vec::new()
        };
        // Map textures and font glyphs changed while building this frame's
        // geometry (game/blocks/maps/mod.rs, world text) upload with this batch; draining
        // map_patches any earlier leaves them a frame behind.
        hud.patches.append(&mut self.map_patches);
        // Client mods' standalone dynamic textures queued this frame.
        hud.dynamic_commands = self.dynamic_textures.take_commands();
        hud.dynamic_store = Some(self.dynamic_textures.gpu_store());
        hud.patches.append(self.text_patches.get_mut());
        let entity_spans = std::mem::take(self.entity_spans.get_mut());
        let entity_motion = std::mem::take(self.entity_motion.get_mut());
        let entity_motion_posed = std::mem::take(self.entity_motion_posed.get_mut());
        let glowing = std::mem::take(self.glowing_vertices.get_mut());
        let shadow_only = std::mem::take(self.shadow_only_vertices.get_mut());
        let mut skin = std::mem::take(self.skin_frame.get_mut());
        skin.separate_cutouts();
        let outline_radius = self.ask_outline_radius(&glowing, skin.outline_vertices);
        let shader_game_time =
            horizon_client::gfx::shader_game_time(self.world.game_time, alpha as f32);
        let frame = Frame {
            weather: &weather,
            weather_time: horizon_client::weather::Time::new(self.world.game_time, alpha as f32),
            nether_lighting: self.nether_lighting(),
            camera,
            yaw,
            pitch,
            fov_degrees,
            eye: eye.filter(|_| !title).map_or(camera, |e| e.0),
            eye_rotation: eye.filter(|_| !title).map_or([yaw, pitch], |e| e.1),
            first_person: eye.is_none() || title || !self.view.detached,
            bob,
            spin,
            sky,
            celestial_visibility: horizon_client::gfx::CelestialVisibility {
                hide_sun: self.dimension_type().hide_sun,
                hide_moon: self.dimension_type().hide_moon,
                hide_sunrise: self.dimension_type().hide_sunrise,
            },
            shadow_scene_revision: (self.world.revision, self.world.chunks.membership_revision()),
            shadow_cache: self.settings.horizon.shadow_cache,
            distance,
            detail_distance: (self.streaming.radius * 16) as f32,
            world_warp,
            depth_far,
            underwater,
            water_plane: if title
                || underwater
                || !self
                    .renderer
                    .as_ref()
                    .is_some_and(|r| r.wants_water_plane())
            {
                None
            } else {
                self.water_plane(camera)
            },
            title,
            gui_only: false,
            sky_blocked: horizon_client::fog::sky_pass_skipped(
                self.camera_submersion([camera.x, camera.y, camera.z]),
                self.potions.effects.get("blindness").is_some()
                    || self.potions.effects.get("darkness").is_some(),
                self.boss_overlay.should_create_world_fog(),
            ),
            skybox: self.overworld_skybox() && self.settings.horizon.sky,
            end_sky: self.end_skybox() && self.settings.horizon.sky,
            end_sky_sprite: self
                .gui
                .atlas
                .sprites
                .get("environment/end_sky")
                .map(|r| [r.u0, r.v0, r.u1, r.v1]),
            boss_world_fog: self.boss_overlay.should_create_world_fog(),
            environment_fog: (self.dim == Dim::Nether).then_some((sky.fog_start, sky.fog_end)),
            cave_culling,
            water_fog,
            fog: Some(fog),
            dark_disc: self.dark_disc(camera),
            outline,
            outline_after_terrain,
            outline_high_contrast: self.settings.file.bool("highContrastBlockOutline"),
            look: self.pvp_render_frame(),
            debug_lines: &debug_lines,
            debug_lines_on_top: &debug_lines_on_top,
            debug_crosshair: &debug_crosshair,
            hud: &hud,
            glint_alpha: self.glint_frame.alpha,
            glint_ticks: self.glint_frame.scroll_ticks(),
            // LevelExtractor.extract / LevelRenderer.prepareTranslucents: the sampled
            // color controls visibility, even for a dimension without an overworld skybox.
            clouds: (!title
                && horizon_client::clouds::visible(&self.settings.clouds, sky.cloud_color[3]))
            .then(|| self.gui.atlas.sprites.get("horizon/white"))
            .flatten()
            .map(|white| horizon_client::clouds::Input {
                texture: &self.pack.clouds,
                uv: [(white.u0 + white.u1) / 2.0, (white.v0 + white.v1) / 2.0],
                camera,
                height: sky.cloud_height,
                time: self.world.game_time,
                partial_tick: alpha,
                range: self.settings.cloud_range,
                fast: self.settings.clouds == "fast",
                color: sky.cloud_color,
            }),
            entities: &entities,
            static_block_entities: &static_block_entities,
            visible_static_block_entity_sections: &visible_static_block_entity_sections,
            static_block_entity_stats,
            still_skulls: Some(&still_skulls),
            entity_motion: &entity_motion,
            entity_motion_posed: &entity_motion_posed,
            entity_spans: &entity_spans,
            skin: skin.pending().then_some(&skin),
            glowing: &glowing,
            dynamic_lights: &self.dynamic_lights,
            colored_lights: &colored_lights,
            emissive_layers: &emissive_layers,
            lightning: horizon_client::gfx::lightning::Input {
                bolts: &bolts,
                uv: horizon_client::gfx::lightning::white_uv(&self.gui.atlas.font.white()),
            },
            additive: &additive,
            see_through: &see_through,
            world_primitives: world_geometry.batch_with(&self.pack.render.mod_pipelines),
            shadow_only: &shadow_only,
            celestial: if self.settings.horizon.sky || title {
                &celestial
            } else {
                &[]
            },
            stars: stars.filter(|_| self.settings.horizon.sky || title),
            hand: &hand,
            hand_items: &hand_items,
            hand_fov_degrees: hud_fov,
            screen: &screen,
            pack: pack_inputs,
            border,
            game_time: self.world.game_time as f32,
            shader_game_time,
            crumbling_sprite: frame_geometry::crumbling_sprite(&self.gui.atlas.sprites),
            end_portal_sprites: ["environment/end_sky", "entity/end_portal/end_portal"].map(|n| {
                self.gui
                    .atlas
                    .sprites
                    .get(n)
                    .map_or([0.0; 4], |r| [r.u0, r.v0, r.u1 - r.u0, r.v1 - r.v0])
            }),
            ticks: self.texture_clock(),
            darkness: self.darkness_lighting(alpha as f32),
            night_vision: self.night_vision_intensity(alpha as f32),
            block_flicker: self.fog.block_light_flicker,
            boss_darken: self
                .boss_overlay
                .darken_amount(self.clock.fraction() as f32),
            menu_blur: self.menu_blur(),
            post_effects: horizon_client::post_chain::Request {
                effects: &requested_post_effects,
                root: &self.pack.source,
                extras: polytone_extras.as_ref(),
                menu_blur_radius: self.settings.menu_blur as f32,
                // GlobalSettingsUniform.update.
                globals: horizon_client::post_chain::Globals {
                    camera_block_pos: [
                        camera.x.floor() as i32,
                        camera.y.floor() as i32,
                        camera.z.floor() as i32,
                    ],
                    camera_offset: [
                        (camera.x.floor() - camera.x) as f32,
                        (camera.y.floor() - camera.y) as f32,
                        (camera.z.floor() - camera.z) as f32,
                    ],
                    game_time: shader_game_time,
                    ..Default::default()
                },
            },
            chunk_fade: self.settings.chunk_fade,
        };
        pr.lap("pr_frame");
        // Renderer encoding and GPU waiting belong to render, not prepare.
        drop(prepare);
        let debug_passes = self.debug_lists_gpu_passes() || self.slowdown.times_passes();
        let mut prepared_draws = std::mem::take(&mut *self.prepared_model_draws.borrow_mut());
        let result = match self.renderer.as_mut() {
            Some(renderer) => {
                configure_frame_timing(
                    renderer,
                    self.profile.gpu(),
                    debug_passes,
                    self.gpu_passes,
                    self.gpu_pass_detail,
                );
                self.native_shaders.hand_over(renderer);
                // A pack whose passes read the blocks around the camera (`blocks = true`).
                if !frame.title && renderer.reads_blocks() {
                    renderer.feed_blocks(
                        frame.camera,
                        &self.world.chunks,
                        frame.shadow_scene_revision,
                    );
                }
                renderer.stage_prepared_draws(&prepared_draws);
                renderer.stage_block_instances(&mut self.block_instances.borrow_mut());
                renderer.stage_particle_quads(&mut self.particle_quads);
                renderer.set_outline_radius(outline_radius);
                renderer.set_hand_shading(&self.hand_shading);
                consume(renderer, &frame)
            }
            None => Err("renderer".into()),
        };
        prepared_draws.clear();
        *self.prepared_model_draws.borrow_mut() = prepared_draws;
        let _cleanup = spans::guard("pr_cleanup");
        // A frame the surface refused (occluded, lost, timed out) is `Ok(false)`.
        self.frame_drawn = matches!(result, Ok(true));
        self.hud_throttle.frame_ended(self.frame_drawn);
        if self.frame_drawn
            && matches!(
                self.loading_overlay_preview.get(),
                Some(LoadingOverlayPreview::Closing)
            )
        {
            self.loading_overlay_preview.set(None);
            self.loading_overlay_preview_policy.set(None);
        }
        // Restore storage even when rendering fails (for example, a lost surface).
        self.hud_batch = hud;
        self.entity_vertices = entities;
        self.world_geometry = Some(world_geometry);
        *self.entity_spans.get_mut() = entity_spans;
        *self.entity_motion.get_mut() = entity_motion;
        *self.entity_motion_posed.get_mut() = entity_motion_posed;
        *self.glowing_vertices.get_mut() = glowing;
        *self.shadow_only_vertices.get_mut() = shadow_only;
        // The renderer took the new models when its store grew by them; otherwise they stay
        // pending, or the stores restart (`SkinModels::begin`).
        if self
            .renderer
            .as_ref()
            .and_then(|r| r.skinned_models())
            .is_some_and(|stored| stored == skin.base + skin.new_model.len() as u32)
        {
            skin.handed();
        }
        *self.skin_frame.get_mut() = skin;
        self.see_through_vertices = see_through;
        result
    }

    /// Takes `hud_batch` for this frame's HUD; the frame gives it back when it ends.
    fn prepare_frame_hud(
        &mut self,
        size: [u32; 2],
        reload: Option<(
            horizon_client::level_loading::ReloadFrame,
            mod_api::LoadingOverlayStyle,
            LoadingOverlayLogo,
        )>,
    ) -> HudBatch {
        let mut hud = std::mem::replace(&mut self.hud_batch, HudBatch::scratch([1, 1]));
        // A reload overlay draws this frame only, so neither reuse nor cache its batch.
        let transient_overlay = reload.is_some() || self.reload_overlay_draw.is_some();
        // Past a few hundred fps the HUD is the same batch frame after frame.
        if !transient_overlay && self.reuse_hud(&mut hud, size) {
            return hud;
        }
        self.screen_state.build.clear_drawn_widgets();
        self.screen_state.build.widget_render_canceled.set(false);
        horizon_client::spans::time("hud", || self.hud_into(size, &mut hud));
        if transient_overlay {
            self.screen_state.build.clear_drawn_widgets();
        }
        self.flush_ime(&mut hud);
        self.native_gui_render_post(&mut hud, self.ui.hide_gui, self.focused);
        // A mod hiding the reload overlay drew over this frame in
        // `reload_overlay`; its vertices ride on top of the HUD and screen.
        if let Some(mut draw) = self.reload_overlay_draw.take() {
            hud.append(&mut draw);
        }
        self.resolve_inline_profiles(&hud.inline_profiles);
        if let Some((frame, style, logo)) = reload {
            frame.draw(&mut hud, &self.gui.atlas, &style, &logo);
        }
        self.hud_built(&hud, size, !transient_overlay);
        hud
    }

    fn frame_timing(&self) -> Option<horizon_client::gfx::pack_uniforms::FrameTiming> {
        self.screenshot_sequence
            .as_ref()
            .map(screenshot_sequence::Sequence::timing)
            .or_else(|| self.export.as_ref().map(export::Session::timing))
    }

    fn draw_gui_only_frame(
        &mut self,
        hud: HudBatch,
        consume: impl FnOnce(&mut Renderer, &Frame<'_>) -> Result<bool>,
    ) -> Result<bool> {
        let mut frame = loading_frame(&hud);
        frame.title = false;
        frame.gui_only = true;
        frame.ticks = self.texture_clock();
        frame.glint_alpha = self.glint_frame.alpha;
        frame.glint_ticks = self.glint_frame.scroll_ticks();
        frame.pack.frame_timing = self.frame_timing();
        frame.menu_blur = self.menu_blur();
        let debug_passes = self.debug_lists_gpu_passes() || self.slowdown.times_passes();
        let renderer = self
            .renderer
            .as_mut()
            .expect("renderer checked before GUI preparation");
        configure_frame_timing(
            renderer,
            self.profile.gpu(),
            debug_passes,
            self.gpu_passes,
            self.gpu_pass_detail,
        );
        let result = consume(renderer, &frame);
        self.frame_drawn = matches!(result, Ok(true));
        self.hud_throttle.frame_ended(self.frame_drawn);
        drop(frame);
        self.hud_batch = hud;
        result
    }
}

fn configure_frame_timing(
    renderer: &mut Renderer,
    capture_gpu: horizon_client::client_perf::request::GpuSwitch,
    debug_passes: bool,
    gpu_passes: bool,
    pass_detail: bool,
) {
    use horizon_client::client_perf::request::GpuSwitch;
    let recording = capture_gpu != GpuSwitch::Off;
    renderer.set_pass_timing(debug_passes || gpu_passes || recording);
    renderer.set_keep_timed_frames(recording);
    renderer.set_pass_detail(pass_detail || capture_gpu == GpuSwitch::Detail);
    // `gpu_passes` and a capture's `--gpu` are measurements: they take every sample they can.
    renderer.set_pass_timing_gap(if gpu_passes || recording {
        Duration::ZERO
    } else {
        horizon_client::debug_overlay::GPU_TIMING_GAP
    });
}
/// `computeNextAutosaveInterval`'s arithmetic: `Math.max(100, (int)(rate * 300.0F))`.
fn autosave_interval(rate: f32) -> i64 {
    i64::from((rate * 300.0) as i32).max(100)
}
/// winit's events for a window's game, with any loop: a headless client (#4951) has no
/// winit loop and calls these from its own.
impl Game<'_> {
    /// One window event, in the order vanilla's `KeyboardHandler` and `MouseHandler` see it.
    ///
    /// A controller doesn't come through here in play: `pad_action` goes straight to the mappings
    /// (`mapped_key`, `mouse_mapping`). So a key handled below before `mapped_key_event` (a window
    /// shortcut, a special case) never reaches a controller. If a player could want it on one, give
    /// it a handler both can call and a `gamepad::Route` (screenshot and fullscreen do this). A
    /// screen's own raw keys, text and mods' key hooks stay raw on purpose.
    fn handle_window_event_inner(&mut self, event_loop: &dyn EventLoopCtl, event: WindowEvent) {
        self.dispatch_window_event(event_loop, event, input_trace::InputOrigin::User);
    }

    fn dispatch_window_event(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        mut event: WindowEvent,
        origin: input_trace::InputOrigin,
    ) {
        // What is typed, clicked or scrolled in the open chat shows on the next frame. Plain mouse
        // movement waits for the next rebuild: a 1000 Hz mouse would otherwise rebuild every frame.
        if self.screen == Screen::Chat
            && matches!(
                event,
                WindowEvent::KeyboardInput { .. }
                    | WindowEvent::ModifiersChanged(_)
                    | WindowEvent::Ime(_)
                    | WindowEvent::MouseInput { .. }
                    | WindowEvent::MouseWheel { .. }
                    | WindowEvent::Touch(_)
            )
        {
            self.hud_throttle.invalidate();
        }
        let pressed = match &event {
            WindowEvent::KeyboardInput { event, .. } => {
                event.state == ElementState::Pressed && !event.repeat
            }
            WindowEvent::MouseInput { state, .. } => *state == ElementState::Pressed,
            _ => false,
        };
        if pressed && !self.pad.menu.synthetic {
            self.pad_radial_cancel();
        }
        if let WindowEvent::Focused(false) = &event {
            self.modifiers = winit::keyboard::ModifiersState::empty();
            self.physical_keys.clear();
            self.physical_buttons.clear();
            self.raw_physical_buttons.clear();
            self.drag_button = None;
            if let Some(title) = &mut self.title {
                title.release();
            }
        }
        if let WindowEvent::ModifiersChanged(m) = &event {
            self.update_modifiers(m.state());
        }
        if let WindowEvent::Focused(false) = &event {
            self.update_modifiers(winit::keyboard::ModifiersState::empty());
            self.debug_keys.reset();
        }
        // Pack drops on the resource-pack and Create New World screens.
        if let WindowEvent::DroppedFile(path) = &event {
            self.drop_pack_file(path);
            if mod_api::__private::listened(mod_api::HookId::ScreenFilesDropped) {
                self.pending_dropped_files.push(path.clone());
            }
        }
        // GLFW never hands a field the keys an input method consumes: while a
        // composition is open, and the Enter or Escape that ends it (winit on
        // Windows still sends that one right after `Ime::Commit`).
        if let WindowEvent::KeyboardInput {
            event: key_event, ..
        } = &event
            && key_event.state == ElementState::Pressed
            && self.text_field_focused()
            && horizon_client::preedit::should_suppress_key()
        {
            return;
        }
        // A character that comes with no key (Windows' Alt codes, `Alt` + digits on the numeric
        // keypad: a `WM_CHAR` after the Alt is released) reaches winit as a key event with no
        // physical key. GLFW's char callback types it in the focused text field (`charTyped`),
        // and every screen's key handler here would drop it for want of a key code.
        if let WindowEvent::KeyboardInput {
            event: key_event, ..
        } = &event
            && key_event.state == ElementState::Pressed
            && matches!(key_event.physical_key, PhysicalKey::Unidentified(_))
            && let Some(text) = key_event.text.as_deref()
        {
            let text: String = text.chars().filter(|c| !c.is_control()).collect();
            if let Some(editor) = self.active_editor_overlay() {
                if self.types_text()
                    && !text.is_empty()
                    && let Some(text) = self.editor_text_pre(&text)
                {
                    self.editor_input(editor, None, Some(&text));
                }
                return;
            }
            if !text.is_empty() && self.text_field_focused() && self.types_text() {
                self.screen_text_each(&text, |game, c| {
                    // Err only says no box of the screen takes it.
                    let _ = game.type_chars_into_screen(c);
                });
            }
            return;
        }
        // Fullscreen is a window shortcut, before screens consume keyboard input.
        // Not Alt or Super on their own: leaving the window isn't playing with the keyboard.
        if let WindowEvent::KeyboardInput { event, .. } = &event
            && event.state == ElementState::Pressed
            && !event.repeat
            && !matches!(
                event.physical_key,
                PhysicalKey::Code(
                    KeyCode::AltLeft | KeyCode::AltRight | KeyCode::SuperLeft | KeyCode::SuperRight
                )
            )
        {
            self.pad.keyboard_took_over = true;
        }
        if let WindowEvent::KeyboardInput { event, .. } = &event
            && event.state == ElementState::Pressed
            && let PhysicalKey::Code(key) = event.physical_key
            && horizon_client::keybinds::key_name(key)
                == Some(self.settings.keys.get("key.fullscreen"))
            && !(self.screen == Screen::Options && self.options_waiting_for_key())
            // handleGlobalKeyPress returns early while the debug modifier is down: F3+F11 is a
            // debug combination, not the window's fullscreen shortcut.
            && !self.debug_keys.modifier_down
        {
            self.last_input = Instant::now();
            if !event.repeat {
                self.toggle_fullscreen();
            }
            return;
        }
        // A screenshot is a window shortcut too: vanilla takes it before a
        // screen or a text box consumes the key (`handleGlobalKeyPress`), so
        // it works with chat, a sign or a book open.
        if let WindowEvent::KeyboardInput { event, .. } = &event
            && event.state == ElementState::Pressed
            && let PhysicalKey::Code(key) = event.physical_key
        {
            self.last_input = Instant::now();
            if self.screenshot_shortcut(key, event.repeat) {
                return;
            }
        }
        // KeyboardHandler.keyPress: the debug keys come before the game's.
        if let WindowEvent::KeyboardInput {
            event: key_event, ..
        } = &event
            && let PhysicalKey::Code(key) = key_event.physical_key
        {
            use horizon_client::debug_keys::KeyAction;
            let action = match (key_event.state, key_event.repeat) {
                (ElementState::Released, _) => KeyAction::Release,
                (_, false) => KeyAction::Press,
                (_, true) => KeyAction::Repeat,
            };
            if self.debug_key(key, action) {
                return;
            }
        }
        // KeyboardHandler.keyPress: the narrator hotkey, on every screen and
        // in game, before the screen takes the key.
        if let WindowEvent::KeyboardInput { event, .. } = &event {
            self.narrator_hotkey(event);
        }
        if matches!(
            event,
            WindowEvent::KeyboardInput { .. }
                | WindowEvent::MouseInput { .. }
                | WindowEvent::MouseWheel { .. }
                | WindowEvent::CursorMoved { .. }
        ) {
            self.last_input = Instant::now();
        }
        // Android's touch screen: winit reports it as `Touch`, not as a mouse. A scripted run
        // locks a person's input out (`window_handler::locks_out`), which does not name touch, so
        // a touch there does not lift the AFK cap either.
        if matches!(event, WindowEvent::Touch(_)) && !self.scripted_run() {
            self.last_input = Instant::now();
        }
        if !self.pad_synthetic_input() && window_handler::should_reassert_pointer_capture(&event) {
            self.reassert_pointer_capture();
        }
        // The real mouse takes the pointer back from the keyboard's focus. A pointer event that
        // moved nothing isn't the mouse, and goes no further.
        if self.key_focus_mouse(event_loop, &event) {
            return;
        }
        // The screen's narration hears of the input before the screen takes
        // it; the pointer events the keyboard's focus sends aren't the mouse.
        if !self.key_focus_quiet() {
            narrator::narrate_input(&mut self.narration, &event, self.cursor.input());
        }
        // MouseHandler.onButton: a mouse-bound global key (fullscreen,
        // screenshot) is taken before the screen, the grab or any mapping
        // sees the press, as the keyboard's are above. Vanilla sets its
        // active button before that dispatch, so a taken press still drags.
        // This sits above the loading and pending-save gates below for the
        // same reason the keyboard globals sit above them: vanilla calls
        // `handleGlobalKeyPress` from `onButton` whatever screen is up, so
        // a mouse-bound global key fires there too. The one exception is an
        // overlay: `onButton` only calls it when `overlay() == null`, so
        // while the pack reload's `LoadingOverlay` is up a mouse-bound
        // global key waits (the keyboard's still fire — `KeyboardHandler`
        // has no such guard); the press is still tracked above, as vanilla
        // sets its active button before that check.
        if let WindowEvent::MouseInput { state, button, .. } = &event
            && !self.pad_synthetic_input()
        {
            let pressed = *state == ElementState::Pressed;
            if pressed {
                self.track_drag_button(*button, true);
                if !self.reload_overlay_shown() && self.global_mouse_press(*button) {
                    return;
                }
            } else {
                // Any release ends the drag, as vanilla clears its active
                // button in `onButton` before the overlay guard — including
                // a release a gate below drops before its own tracking runs.
                self.track_drag_button(*button, false);
            }
            // `MouseHandler.onButton`'s `KeyMapping.set(mouseKey, pressed)`:
            // a mouse-bound debug modifier is down while its button is held,
            // on both edges and whatever gate below drops the press next
            // (the keyboard's debug keys above already track theirs there),
            // so `global_mouse_press` never reads a stale `modifier_down`
            // for a press made while a gate was up. A taken global press
            // returned above without registering, as before.
            self.debug_keys.mouse_button(
                &self.settings.keys,
                &horizon_client::keybinds::mouse_name(*button),
                pressed,
            );
        }
        // FileFixerProgressScreen: Cancel is the only way out (`shouldCloseOnEsc`
        // is false), so it takes the pointer and Escape does nothing.
        if let Some(starting) = &self.integrated_starting
            && starting.handle.upgrade().is_file_fixing()
        {
            let upgrade = starting.handle.upgrade();
            match &event {
                WindowEvent::CursorMoved { position, .. } => {
                    if let Some(metrics) = self.pointer_metrics() {
                        self.cursor = metrics.project(*position);
                    }
                }
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button: MouseButton::Left,
                    ..
                } if !upgrade.is_canceled() => {
                    let (w, h) = self.gui_size();
                    let (x, y) = horizon_client::level_loading::file_fixer_cancel(w, h);
                    if horizon_client::ui::hovered(self.cursor.input(), x, y, 200.0, 20.0) {
                        self.audio.play_button_click();
                        upgrade.set_canceled();
                    }
                }
                _ => {}
            }
            if matches!(&event, WindowEvent::KeyboardInput { .. }) {
                return;
            }
        }
        let entering = self.pending_entry.is_some() && !self.graphics_api_shown();
        if entering
            && matches!(&event, WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && event.physical_key == PhysicalKey::Code(KeyCode::Escape))
        {
            self.displace_pending_replay(mod_api::ReplayError::Unavailable);
            self.pending_entry = None;
            self.perf.cancel_world_opening();
            return;
        }
        if (entering || self.integrated_starting.is_some())
            && !matches!(
                &event,
                WindowEvent::CloseRequested
                    | WindowEvent::Resized(_)
                    | WindowEvent::RedrawRequested
            )
        {
            return;
        }
        // The pack reload's progress overlay takes no input
        // (`LoadingOverlay`): `spawn_pack_reload` released what was held.
        // A mod that hid it in `reload_overlay` keeps input live instead.
        // Movement mappings still reach `KeyMapping.set` while it is up.
        if self.reload_overlay_shown()
            && !matches!(
                &event,
                WindowEvent::CloseRequested
                    | WindowEvent::Focused(_)
                    | WindowEvent::Resized(_)
                    | WindowEvent::RedrawRequested
            )
        {
            if let WindowEvent::KeyboardInput { event, .. } = &event {
                let _ = self.dispatch_window_key(event.physical_key, event.state, event.repeat);
            }
            return;
        }
        if self.pending_save.is_some() {
            match event {
                WindowEvent::CloseRequested => {
                    if !self.settings.quit_shortcuts
                        && horizon_client::input::is_quit_shortcut_down(
                            self.modifiers,
                            &self.physical_keys,
                        )
                    {
                        return;
                    }
                    self.cancel_export_on_quit();
                    self.pending_save.as_mut().unwrap().quit = true;
                    self.client_quit.set(ClientQuit::ShuttingDown);
                }
                WindowEvent::Focused(focused) => {
                    self.focused = focused;
                    if !focused {
                        self.capture(false);
                    }
                }
                WindowEvent::Resized(size) => {
                    if let Some(r) = &mut self.renderer {
                        r.resize(size.width, size.height);
                    }
                }
                WindowEvent::RedrawRequested => {
                    if let Some(timing) = &mut self.profile.perf.redraw {
                        timing.skip("closing_save");
                    }
                    if let Err(error) = self.render_closing_save() {
                        self.error = Some(error.into());
                        self.exit_on_error(event_loop);
                    } else {
                        // The keyboard's and now the mouse's global keys sit
                        // above this gate, so a screenshot accepted here is
                        // read back on these frames; complete it as the
                        // normal redraw does, or a quit would drop it before
                        // `save_screenshot` ever starts its write.
                        self.complete_screenshot_result();
                    }
                }
                _ => {}
            }
            return;
        }
        // ScreenEvent.KeyPressed.Pre: the open screen hears of the key before
        // it acts on it, and a cancelled press goes no further — no focus
        // move, no Escape-close, no inventory or hotbar key, no typing by the
        // key itself. It fires after the window's own
        // shortcuts (fullscreen, screenshot, the debug keys, the narrator) so
        // those keep working with a mod that cancels; the key's release still
        // comes through.
        //
        // A key's characters are a separate callback of GLFW's, and it comes
        // after the key callback (`KeyboardHandler.charTyped`): they are taken
        // off the key here and dispatched once the screen has acted on it, on
        // the screen that is open then (`ScreenEvent.CharacterTyped.Pre`).
        // Options keeps its text on the key: its own key path routes a key's
        // text between its boxes and its key-bind capture, and no key that
        // carries text closes that screen or moves its focus. The title's
        // screens keep theirs while no box has focus: Space presses a button
        // there, and the box that opens must not take its character.
        if let WindowEvent::KeyboardInput { event, .. } = &event
            && event.state == ElementState::Pressed
            && let Some(editor) = self.active_editor_overlay()
            && let PhysicalKey::Code(key) = event.physical_key
            && self.screen_key_pressed(key, event.repeat)
        {
            // CharacterTyped is separate, including for a cancelled key press.
            if self.types_text()
                && let Some(text) = event.text.as_deref()
            {
                self.screen_text_each(text, |game, c| {
                    if !c.chars().next().is_some_and(char::is_control) {
                        game.editor_input(editor, None, Some(c));
                    }
                });
            }
            return;
        }
        let mut typed: Option<String> = None;
        if let WindowEvent::KeyboardInput {
            event: key_event, ..
        } = &mut event
            && key_event.state == ElementState::Pressed
            && self.active_editor_overlay().is_none()
        {
            let title_text = control::title_owns_text(&self.screen, self.title.is_some());
            if self.screen_hooks_open()
                && self.screen != Screen::Options
                && (!title_text || self.title.as_mut().is_some_and(|t| t.has_caret_field()))
            {
                typed = key_event.text.take().map(|text| text.to_string());
            }
            let canceled = match key_event.physical_key {
                PhysicalKey::Code(key) => self.screen_key_pressed(key, key_event.repeat),
                PhysicalKey::Unidentified(_) => false,
            };
            if self.screen_hooks_open()
                && (self.screen == Screen::Options || (title_text && self.types_text()))
            {
                // The hook after the key's own, then the text the key path
                // types in place (its own routing keeps it).
                if let Some(text) = key_event.text.as_deref() {
                    let left = self.screen_text_typed(text);
                    if left.as_deref() != Some(text) {
                        key_event.text = left.map(Into::into);
                    }
                }
            }
            if canceled {
                // charTyped is a separate callback: the characters still
                // reach the text box, without the key's own effects. Options'
                // characters already passed the hook in place.
                if let Some(text) = typed.as_deref() {
                    self.screen_chars_typed(Some(text));
                } else if self.screen == Screen::Options
                    && let Some(text) = key_event.text.as_deref()
                    && self.types_text()
                {
                    let text: String = text.chars().filter(|c| !c.is_control()).collect();
                    if !text.is_empty() {
                        // Err only says no box of the screen takes it.
                        let _ = self.type_chars_into_screen(&text);
                    }
                }
                return;
            }
        }
        // Screen.keyPressed: Tab, the arrows and Enter move and press the
        // menu's focus, unless the focused widget or the screen keeps them.
        if let WindowEvent::KeyboardInput {
            event: key_event, ..
        } = &event
            && key_event.state == ElementState::Pressed
            && let PhysicalKey::Code(key) = key_event.physical_key
            && self.key_focus_key(event_loop, key)
        {
            // The keyboard's focus took the key; its characters are a separate
            // callback and still come (`KeyboardHandler.charTyped`).
            self.screen_chars_typed(typed.as_deref());
            return;
        }
        // The Post a mouse input owes once the screen's arms below have handled
        // it (`ScreenEvent.MouseButtonPressed.Post` and its siblings): set where
        // the Pre lets the input through, fired after the arms ran.
        let mut mouse_post: Option<native_hooks::ScreenMousePost> = None;
        let result: Result<()> = (|| {
            if let WindowEvent::MouseInput { state, button, .. } = &event
                && !self.pad_synthetic_input()
            {
                self.track_drag_button(*button, *state == ElementState::Pressed);
            }
            // A registered overlay screen takes its trigger key let go and clicks on it.
            if matches!(self.screen, Screen::Overlay(_))
                && self.active_editor_overlay().is_none()
                && self.overlay_event(&event)
            {
                return Ok(());
            }
            if let WindowEvent::KeyboardInput { event, .. } = &event
                && event.state == ElementState::Released
                && let PhysicalKey::Code(key) = event.physical_key
                && self.screen_key_released(key)
            {
                // Screen cancellation must not leave a held keyboard mapping down.
                self.keys.remove(&key);
                self.mapped_key_event(key, false, false)?;
                return Ok(());
            }
            if let WindowEvent::KeyboardInput { event, .. } = &event
                && event.state == ElementState::Released
                && self.screen == Screen::Options
                && let PhysicalKey::Code(key) = event.physical_key
            {
                self.ui.options.modifiers = self.modifiers().bits;
                let events = self.ui.options.key_released(&mut self.settings, key);
                self.handle_option_events(events)?;
            }
            // ScreenEvent.MouseButtonPressed.Pre / MouseButtonReleased.Pre:
            // the open screen hears of the press before anything reads it, and
            // a cancelled one goes no further — no hotbar key, no slot, no
            // button, no sort, no drag. First in the event, so none of the
            // arms below (which hold the container hotkey and the sort and
            // header buttons too) see it. Synthetic clicks only reach editor hooks.
            if let WindowEvent::MouseInput { state, button, .. } = &event
                && self.screen_mouse_hooks_input()
                && let Some(screen) = self.screen_view_now()
            {
                let (button, modifiers) = (glfw_button(*button), glfw_modifiers(self.modifiers));
                let mut canceled = false;
                if *state == ElementState::Pressed {
                    self.native_screen_mouse_button_pressed_pre(
                        &screen,
                        button,
                        modifiers,
                        &mut canceled,
                    );
                } else {
                    self.native_screen_mouse_button_released_pre(
                        &screen,
                        button,
                        modifiers,
                        &mut canceled,
                    );
                }
                if canceled {
                    self.note_button_cancel(
                        origin,
                        "screen_mouse_button_pre",
                        button,
                        *state == ElementState::Pressed,
                    );
                    return Ok(());
                }
                mouse_post = Some(native_hooks::ScreenMousePost::Button {
                    button,
                    pressed: *state == ElementState::Pressed,
                });
            }
            if let Some(post) = &mouse_post
                && self.container_mouse_input_pre(post)
            {
                mouse_post = None;
                return Ok(());
            }
            // Buttons drawn by screen_widgets also receive the pad's synthetic left press.
            if let WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } = &event
                && self.press_screen_widget()
            {
                mouse_post = None;
                return Ok(());
            }
            self.key_focus_mouse_press(&event);
            match event {
                WindowEvent::CloseRequested => {
                    if !self.settings.quit_shortcuts
                        && horizon_client::input::is_quit_shortcut_down(
                            self.modifiers,
                            &self.physical_keys,
                        )
                    {
                        return Ok(());
                    }
                    self.agent_cancel("the game window was closed; the game saves and exits");
                    self.begin_closing_save(true)?;
                }
                // Input method composition: the committed text types like a key's text.
                WindowEvent::Ime(winit::event::Ime::Commit(text)) => self.ime_commit(&text),
                WindowEvent::Ime(winit::event::Ime::Preedit(text, cursor)) => {
                    self.ime_preedit(&text, cursor)
                }
                WindowEvent::Ime(winit::event::Ime::Disabled) => {
                    horizon_client::preedit::set_preedit(None)
                }
                WindowEvent::Resized(size) => {
                    if let Some(r) = &mut self.renderer {
                        r.resize(size.width, size.height);
                    }
                    self.observe_fullscreen();
                }
                WindowEvent::Focused(focused) => {
                    self.focused = focused;
                    self.focus_lost = (!focused).then(Instant::now);
                    if focused {
                        self.regrab_on_refocus();
                    } else {
                        // A held pointer goes with the focus, wherever the
                        // system keeps the grab: the window asks for it back
                        // when the focus returns (`regrab_on_refocus`).
                        let held = self.captured;
                        if self.control.is_none() {
                            self.keys.clear();
                            // Latched sneak/sprint live in `toggles`, not in the
                            // physical keys: put them back so a short alt-tab
                            // (no pause screen) does not drop them. Only a mapping
                            // whose toggle option is on is latched; a held one has
                            // no state to keep, and an unfocused window never gets
                            // its key release, so leaving it down would keep the
                            // player sneaking or sprinting until the key is tapped.
                            for (slot, needs_toggle) in [
                                self.settings.toggle_crouch,
                                self.settings.toggle_sprint,
                                self.settings.toggle_attack,
                                self.settings.toggle_use,
                            ]
                            .into_iter()
                            .enumerate()
                            {
                                self.toggles.0[slot].set_down(false, needs_toggle);
                            }
                            self.sync_toggle(0);
                            self.sync_toggle(1);
                            self.left = false;
                            self.right = false;
                            self.capture(false);
                        }
                        self.regrab_on_refocus |= held;
                    }
                }
                WindowEvent::CursorMoved { position, .. } => {
                    if let Some(b) = self.pointer_metrics() {
                        let previous = self.cursor;
                        self.cursor = b.project(position);
                        let editor_active = self.active_editor_overlay().is_some();
                        match self.screen_mouse_dragged(previous, b) {
                            native_hooks::ScreenMousePre::Canceled => return Ok(()),
                            native_hooks::ScreenMousePre::Passed(post) => {
                                if self.container_mouse_input_pre(&post) {
                                    return Ok(());
                                }
                                self.screen_pointer_motion_drag(&post);
                                mouse_post = Some(post);
                            }
                            native_hooks::ScreenMousePre::NotFired => {
                                if self.screen_mouse_moved_canceled(previous, b) {
                                    return Ok(());
                                }
                            }
                        }
                        if editor_active {
                            return Ok(());
                        }
                        if self.dialog_open() {
                            self.dialog_drag();
                        }
                        if self.screen == Screen::BlockEditor {
                            self.block_editor_drag();
                        }
                        if self.screen == Screen::Advancements {
                            self.advancements_drag();
                        }
                        if self.screen == Screen::Stats {
                            self.stats_drag();
                        }
                        if self.screen == Screen::DebugOptions {
                            self.debug_options_drag();
                        }
                        if self.screen == Screen::HudEditor {
                            self.hud_editor_drag();
                        }
                        if self.screen == Screen::WorldOptions {
                            self.world_options_drag();
                        }
                        if self.screen == Screen::Chat {
                            self.chat_drag();
                        }
                        if self.screen == Screen::Creative {
                            let mut batch = HudBatch::scratch(b.gui.size);
                            batch.reset_with_gui_size(b.gui);
                            let (_, oy) = Self::creative_origin(&batch);
                            self.creative_screen
                                .drag_scrollbar(self.cursor.input().1 - oy);
                        }
                        if self.screen == Screen::Inventory {
                            self.station_drag();
                            self.recipe_book_drag();
                        }
                        if matches!(self.screen, Screen::Inventory | Screen::Creative) {
                            self.inventory_drag_move();
                        }
                        if self.title_input_active()
                            && let Some(title) = &mut self.title
                        {
                            title.drag(self.cursor.input(), (b.width, b.height));
                            title.drag_field(&self.gui.atlas, self.cursor.input().0);
                        }
                        if self.dragging && self.screen == Screen::Options {
                            self.options_drag()?;
                        }
                    }
                }
                WindowEvent::MouseWheel { delta, .. } => {
                    let (raw_x, raw_y) = match delta {
                        MouseScrollDelta::LineDelta(x, y) => (f64::from(x), f64::from(y)),
                        MouseScrollDelta::PixelDelta(p) => (p.x / 30.0, p.y / 30.0),
                    };
                    // MouseHandler.onScroll: discrete scrolling and the wheel sensitivity.
                    let discrete = self.settings.discrete_scroll;
                    let wheel_sensitivity = f64::from(self.settings.mouse_wheel_sensitivity);
                    let scaled = |v: f64| {
                        (if discrete {
                            horizon_client::mouse::java_signum(v)
                        } else {
                            v
                        }) * wheel_sensitivity
                    };
                    let d = scaled(raw_y) as f32;
                    // ScreenEvent.MouseScrolled.Pre: the open screen hears of
                    // the wheel before anything scrolls, and a cancelled turn
                    // scrolls nothing — no bundle, no list, slider or
                    // scrollbar. The hotbar below reads the wheel only while
                    // playing, which the gate excludes. A synthetic wheel
                    // targets the screen hooks only on an editor overlay.
                    if self.screen_mouse_hooks_input()
                        && let Some(screen) = self.screen_view_now()
                    {
                        let mut canceled = false;
                        self.native_screen_mouse_scrolled_pre(
                            &screen,
                            [scaled(raw_x), scaled(raw_y)],
                            glfw_modifiers(self.modifiers),
                            &mut canceled,
                        );
                        if canceled {
                            return Ok(());
                        }
                        mouse_post = Some(native_hooks::ScreenMousePost::Scroll([
                            scaled(raw_x),
                            scaled(raw_y),
                        ]));
                    }
                    if let Some(post) = &mouse_post
                        && self.container_mouse_input_pre(post)
                    {
                        mouse_post = None;
                        return Ok(());
                    }
                    // A prompt is vanilla's `Minecraft.screen`, the only one MouseHandler.onScroll
                    // tells: the top one hears the wheel, as the click arms below pick it, and
                    // nothing behind it does.
                    if self.prompt_open() {
                        if self.command_prompt.is_some() || self.link_prompt.is_some() {
                        } else if self.code_of_conduct.is_some() {
                            self.code_of_conduct_scroll(d);
                        } else if self.server_packs.prompt.is_none() {
                            self.dialog_scroll(d);
                        }
                        return Ok(());
                    }
                    if self.active_editor_overlay().is_some() {
                        return Ok(());
                    }
                    let stick_scroll = self.pad_stick_scroll();
                    let step_scroll = self.pad_step_scroll();
                    if self.title_input_active()
                        && self.screen != Screen::Win
                        && let Some(title) = &mut self.title
                    {
                        let size = self
                            .window
                            .as_ref()
                            .map(|w| w.inner_size())
                            .unwrap_or_default();
                        let batch = Self::gui_metrics(
                            [size.width, size.height],
                            self.settings.gui_scale_inputs(),
                        );
                        let gui = (batch.width, batch.height);
                        if step_scroll {
                            title.step_scroll(d, self.cursor.input(), gui);
                        } else if stick_scroll {
                            title.stick_scroll(d, self.cursor.input(), gui);
                        } else {
                            title.scroll_worlds(d, self.cursor.input(), gui);
                        }
                    }
                    // MouseHandler.onScroll: the hotbar (or the spectator
                    // menu) takes the wheel only when no screen is open; a
                    // book, lectern, sign or prompt drawn over gameplay is one.
                    if self.hotbar_takes_wheel() {
                        let scroll =
                            self.mouse
                                .on_scroll(raw_x, raw_y, discrete, wheel_sensitivity);
                        let (horizontal_steps, vertical_steps) =
                            scroll.map_or((0, 0), |(_, steps)| steps);
                        if self.hotbar_scroll_canceled(
                            [scaled(raw_x), scaled(raw_y)],
                            [horizontal_steps, vertical_steps],
                        ) {
                            return Ok(());
                        }
                        let Some((wheel, _)) = scroll else {
                            return Ok(());
                        };
                        // MC-266429, off by default: on macOS with Shift held,
                        // the wheel arrived horizontal and vanilla's negated
                        // value runs the hotbar backwards.
                        // The fix recomputes the wheel from the steps, replacing
                        // `on_scroll`'s value.
                        #[cfg(all(target_os = "macos", feature = "horizon-extras"))]
                        let wheel = {
                            let _ = wheel;
                            macos_shift_hotbar_scroll::adjusted_wheel(
                                horizontal_steps,
                                vertical_steps,
                                self.has_shift_down(),
                                self.settings.extras.macos_shift_hotbar_scroll_fix,
                            )
                        };
                        self.hotbar_wheel_step(wheel, vertical_steps);
                    }
                    if self.screen == Screen::Chat && d != 0.0 {
                        self.chat_scroll(d);
                    }
                    if self.screen == Screen::Social && d != 0.0 {
                        self.social_scroll(d);
                    }
                    if self.screen == Screen::CommandBlock && d != 0.0 {
                        self.command_block_scroll(d);
                    }
                    if self.screen == Screen::Options && d != 0.0 {
                        self.options_scroll(d)?;
                    }
                    // AbstractContainerScreen.mouseScrolled: a bundle under the
                    // cursor takes the wheel before the screen's own scrolling.
                    let bundle = bundles::takes_bundle_wheel(self.screen)
                        && d != 0.0
                        && self.bundle_scroll(scaled(raw_x), scaled(raw_y));
                    if self.screen == Screen::Creative && d != 0.0 && !bundle {
                        self.creative_screen.wheel(f64::from(d), &self.pack.names);
                    }
                    if self.screen == Screen::Inventory && d != 0.0 && !bundle {
                        self.station_scroll(d);
                    }
                    if self.screen == Screen::Stats && d != 0.0 {
                        self.stats_scroll(d);
                    }
                    if self.screen == Screen::WorldOptions && d != 0.0 {
                        self.world_options_scroll(d);
                    }
                    if self.screen == Screen::ServerLinks && d != 0.0 {
                        self.server_links_scroll(d);
                    }
                    if self.screen == Screen::DebugOptions && d != 0.0 {
                        self.debug_options_scroll(d);
                    }
                    if self.screen == Screen::HudEditor && d != 0.0 {
                        self.hud_editor_scroll(f64::from(d));
                    }
                    if self.screen == Screen::Advancements {
                        self.advancements_scroll(scaled(raw_x) as f32, d);
                    }
                }
                WindowEvent::MouseInput { state, button, .. } if self.command_prompt.is_some() => {
                    if state == ElementState::Pressed && button == MouseButton::Left {
                        self.command_prompt_click();
                    }
                }
                WindowEvent::MouseInput { state, button, .. } if self.link_prompt.is_some() => {
                    if state == ElementState::Pressed && button == MouseButton::Left {
                        self.link_prompt_click();
                    }
                }
                WindowEvent::MouseInput { state, button, .. } if self.code_of_conduct.is_some() => {
                    if state == ElementState::Pressed && button == MouseButton::Left {
                        self.code_of_conduct_click()?;
                    }
                }
                WindowEvent::MouseInput { state, button, .. }
                    if self.server_packs.prompt.is_some() =>
                {
                    if state == ElementState::Pressed && button == MouseButton::Left {
                        self.pack_prompt_click()?;
                    }
                }
                WindowEvent::MouseInput { state, button, .. } if self.dialog_open() => {
                    if button == MouseButton::Left {
                        if state == ElementState::Pressed {
                            self.dialog_click()?;
                        } else {
                            self.dialog_release();
                        }
                    }
                }
                // ConnectScreen's Cancel, under the prompts and dialogs above.
                WindowEvent::MouseInput { state, button, .. } if self.remote_loading() => {
                    if state == ElementState::Pressed && button == MouseButton::Left {
                        self.connect_screen_click()?;
                    }
                }
                WindowEvent::MouseInput { .. } if self.screen == Screen::Win => {}
                WindowEvent::MouseInput { state, button, .. } if self.screen == Screen::Options => {
                    if self.options_waiting_for_key() && state == ElementState::Pressed {
                        self.options_bind_mouse(button)?;
                    } else if matches!(button, MouseButton::Left | MouseButton::Right) {
                        self.options_mouse(
                            state == ElementState::Pressed,
                            button == MouseButton::Right,
                        )?;
                    }
                }
                WindowEvent::MouseInput {
                    state: ElementState::Released,
                    button: MouseButton::Left,
                    ..
                } if self.title_input_active() && self.screen != Screen::Options => {
                    if let Some(title) = &mut self.title {
                        let slider_released = title.release();
                        title.release_field();
                        if slider_released {
                            self.audio.play_button_click();
                        }
                    }
                }
                WindowEvent::MouseInput {
                    state,
                    button: MouseButton::Left,
                    ..
                } if self.title_input_active() && state == ElementState::Pressed => {
                    let size = self
                        .renderer
                        .as_ref()
                        .map(|r| [r.config.width, r.config.height])
                        .unwrap_or([1, 1]);
                    let b = Self::gui_metrics(size, self.settings.gui_scale_inputs());
                    let atlas = &self.gui.atlas;
                    let shift = self.has_shift_down();
                    let (action, sound) = self.title.as_mut().map_or((Action::None, false), |t| {
                        let clicked = t.click(
                            self.cursor.input().0,
                            self.cursor.input().1,
                            (b.width, b.height),
                        );
                        t.press_field(atlas, self.cursor.input(), (b.width, b.height), shift);
                        let rules = t.press_rules(atlas, self.cursor.input(), (b.width, b.height));
                        (clicked.0, clicked.1 || rules)
                    });
                    self.save_title_options();
                    if sound {
                        self.audio.play_button_click();
                    }
                    self.title_action(event_loop, action)?;
                    self.reopen_data_packs(event_loop)?;
                }
                // AbstractSelectionList.mouseClicked: the world list takes a
                // click of any button, so the middle one selects its row
                // without joining (only the left click's play icon or its
                // click on the selected row does that).
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button: MouseButton::Middle,
                    ..
                } if self.title_input_active() && self.screen != Screen::Options => {
                    let size = self
                        .renderer
                        .as_ref()
                        .map(|r| [r.config.width, r.config.height])
                        .unwrap_or([1, 1]);
                    let b = Self::gui_metrics(size, self.settings.gui_scale_inputs());
                    if let Some(title) = self.title.as_mut() {
                        title.select_world_at(
                            self.cursor.input().0,
                            self.cursor.input().1,
                            (b.width, b.height),
                        );
                    }
                }
                WindowEvent::MouseInput { .. } if self.title_input_active() => {}
                WindowEvent::MouseInput { state, button, .. }
                    if let Some(editor) = self.active_editor_overlay() =>
                {
                    if state == ElementState::Pressed && button == MouseButton::Left {
                        let size = self
                            .renderer
                            .as_ref()
                            .map(|r| [r.config.width, r.config.height])
                            .unwrap_or([1, 1]);
                        match editor {
                            EditorOverlay::Book => self.book_click(size),
                            EditorOverlay::Sign => self.sign_edit_click(size),
                        }
                    }
                }
                WindowEvent::MouseInput { state, button, .. } => {
                    let pressed = state == ElementState::Pressed;
                    // A debug modifier on this button is let go whatever is open, so
                    // a screen opened while it was held does not leave it down.
                    if !pressed {
                        let name = horizon_client::keybinds::mouse_name(button);
                        self.debug_keys
                            .mouse_button(&self.settings.keys, &name, false);
                    }
                    if self.replay_takes_click() {
                        return Ok(());
                    }
                    if matches!(self.screen, Screen::Inventory | Screen::Creative)
                        && let Some(key) = self
                            .settings
                            .keys
                            .container_mouse_key(button, self.creative)
                    {
                        if pressed && self.carried.is_none() {
                            self.inventory_hotkey(key);
                        }
                        // Neither edge of a bound button is an ordinary slot click.
                        return Ok(());
                    }
                    if pressed
                        && self.hud_editor_key_press(&horizon_client::keybinds::mouse_name(button))
                    {
                        return Ok(());
                    }
                    match self.screen {
                        Screen::Playing => {
                            if pressed && !self.captured {
                                // `MouseHandler.onButton`: a press with no
                                // screen open grabs the mouse.
                                self.capture_vanilla_grab();
                                return Ok(());
                            }
                            let input = horizon_client::keybinds::mouse_name(button);
                            if self.key_mapping_canceled(Some(input.as_str()), pressed) {
                                self.physical_buttons.remove(&button);
                                return Ok(());
                            }
                            // MouseHandler.onButton: `KeyMapping.set(mouseKey, pressed)`
                            // also holds a debug modifier bound to the button.
                            if pressed {
                                self.debug_keys
                                    .mouse_button(&self.settings.keys, &input, true);
                            }
                            self.extras_mouse(button, pressed);
                            if pressed
                                && self.settings.keys.get("key.smoothCamera")
                                    == horizon_client::keybinds::mouse_name(button)
                            {
                                self.smooth_camera_action();
                            }
                            // `key.fullbright` takes mouse buttons too (`bind_mouse`), and no
                            // vanilla mapping translates it: its press is taken here as the key's
                            // is. It is not swallowed: the mappings on this button still run below.
                            if pressed {
                                self.fullbright_key_press(&input);
                            }
                            // The Extras shader pack key on a button, likewise: it
                            // toggles here, inside the captured path, without taking
                            // the button's mappings below.
                            if pressed {
                                self.shader_pack_key_press(&input);
                            }
                            let source = if origin == input_trace::InputOrigin::Agent {
                                Source::Agent
                            } else {
                                Source::Keyboard
                            };
                            for mapped in self.settings.keys.translate_mouse_all(button) {
                                match mapped {
                                    Err(b)
                                        if !self.shared_default_acts(b, Some(input.as_str())) => {}
                                    Err(b) => self.mouse_mapping(b, pressed, source)?,
                                    Ok(k) => {
                                        self.mapped_key(k, pressed, false, k, source)?;
                                    }
                                }
                            }
                        }
                        Screen::Inventory | Screen::Creative
                            if !matches!(button, MouseButton::Left | MouseButton::Right) =>
                        {
                            // AbstractContainerScreen: another button clicks
                            // a slot only as the pick block key (its hotbar
                            // keys were handled above).
                            if self.settings.keys.get("key.pickItem")
                                == horizon_client::keybinds::mouse_name(button)
                            {
                                if pressed {
                                    self.inventory_pick_press();
                                } else {
                                    self.inventory_pick_release();
                                }
                                if let Some(key) = self.container {
                                    self.container_changed(key);
                                }
                            }
                        }
                        Screen::Inventory if pressed => {
                            self.inventory_press(button == MouseButton::Right);
                            if let Some(key) = self.container {
                                self.container_changed(key);
                            }
                        }
                        Screen::Inventory => {
                            self.inventory_mouse_release(button == MouseButton::Right);
                            self.station_release();
                            self.recipe_book_release();
                        }
                        Screen::Chat if pressed && button == MouseButton::Left => self.chat_click(),
                        Screen::Chat if !pressed && button == MouseButton::Left => {
                            self.chat_release()
                        }
                        Screen::Creative if pressed => {
                            self.click_creative(button == MouseButton::Right);
                        }
                        Screen::Creative => {
                            if button == MouseButton::Left {
                                self.creative_screen.release();
                            }
                            self.inventory_mouse_release(button == MouseButton::Right);
                        }
                        Screen::Paused
                            if pressed && button == MouseButton::Left && self.pause_menu =>
                        {
                            self.pause_click()?
                        }
                        Screen::WorldOptions if pressed && button == MouseButton::Left => {
                            self.world_options_click()
                        }
                        Screen::ServerLinks if pressed && button == MouseButton::Left => {
                            self.server_links_click()?
                        }
                        Screen::DebugOptions if pressed && button == MouseButton::Left => {
                            self.debug_options_click()
                        }
                        Screen::DebugOptions if button == MouseButton::Left => {
                            self.debug_options_release()
                        }
                        Screen::HudEditor
                            if pressed
                                && matches!(button, MouseButton::Left | MouseButton::Right) =>
                        {
                            self.hud_editor_press(button == MouseButton::Right)
                        }
                        Screen::HudEditor if button == MouseButton::Left => {
                            self.hud_editor_release()
                        }
                        Screen::ConfirmLink if pressed && button == MouseButton::Left => {
                            self.confirm_link_click()
                        }
                        Screen::DialogWarning if pressed && button == MouseButton::Left => {
                            self.dialog_warning_click()?
                        }
                        Screen::DemoIntro if pressed && button == MouseButton::Left => {
                            self.demo_intro_click()
                        }
                        Screen::WorldOptions if button == MouseButton::Left => {
                            self.world_options_release()
                        }
                        Screen::Friends if pressed && button == MouseButton::Left => {
                            self.friends_screen_click()
                        }
                        Screen::Social if pressed && button == MouseButton::Left => {
                            self.social_click()
                        }
                        Screen::CommandBlock if pressed && button == MouseButton::Left => {
                            self.command_block_click()
                        }
                        Screen::BlockEditor if pressed && button == MouseButton::Left => {
                            self.block_editor_click()
                        }
                        Screen::BlockEditor if button == MouseButton::Left => {
                            self.block_editor_release()
                        }
                        Screen::Dead if pressed && button == MouseButton::Left => {
                            self.death_click()?
                        }
                        Screen::Advancements if button == MouseButton::Left => {
                            let size = self
                                .renderer
                                .as_ref()
                                .map_or([1, 1], |r| [r.config.width, r.config.height]);
                            self.advancements_mouse(pressed, size);
                        }
                        Screen::Stats if pressed && button == MouseButton::Left => {
                            let size = self
                                .renderer
                                .as_ref()
                                .map_or([1, 1], |r| [r.config.width, r.config.height]);
                            self.stats_click(size);
                        }
                        Screen::Stats if button == MouseButton::Left => self.stats_release(),
                        Screen::GameModeSwitcher if !pressed => self.switcher_release(button),
                        _ => {}
                    }
                }
                // ConfirmScreen.keyPressed: Escape answers no, once its delay is over.
                WindowEvent::KeyboardInput { event, .. }
                    if self.screen == Screen::Dead && self.ui.death_confirm.is_some() =>
                {
                    if event.state == ElementState::Pressed
                        && event.physical_key == PhysicalKey::Code(KeyCode::Escape)
                        && self
                            .ui
                            .death_confirm
                            .is_some_and(|t| t.elapsed().as_millis() >= 1000)
                    {
                        self.death_confirm_answer(false)?;
                    }
                }
                // ConfirmScreen.keyPressed: Escape answers no.
                WindowEvent::KeyboardInput { event, .. } if self.command_prompt.is_some() => {
                    if event.state == ElementState::Pressed
                        && let PhysicalKey::Code(key) = event.physical_key
                    {
                        self.command_prompt_key(key);
                    }
                }
                WindowEvent::KeyboardInput { event, .. } if self.link_prompt.is_some() => {
                    if event.state == ElementState::Pressed
                        && event.physical_key == PhysicalKey::Code(KeyCode::Escape)
                    {
                        self.answer_link_prompt(false);
                    }
                }
                // CodeOfConductScreen.shouldCloseOnEsc is false: no key leaves the screen.
                WindowEvent::KeyboardInput { .. } if self.code_of_conduct.is_some() => {}
                WindowEvent::KeyboardInput { event, .. } if self.server_packs.prompt.is_some() => {
                    if event.state == ElementState::Pressed
                        && event.physical_key == PhysicalKey::Code(KeyCode::Escape)
                    {
                        self.answer_pack_prompt(false)?;
                    }
                }
                WindowEvent::KeyboardInput { event, .. } if self.dialog_open() => {
                    let shortcut = self.edit_shortcut(&event);
                    if event.state == ElementState::Pressed
                        && let PhysicalKey::Code(key) = event.physical_key
                    {
                        self.dialog_key(key, shortcut, event.text.as_deref())?
                    }
                }
                WindowEvent::KeyboardInput { event, .. }
                    if let Some(editor) = self.active_editor_overlay() =>
                {
                    match editor {
                        EditorOverlay::Book => self.book_key(&event),
                        EditorOverlay::Sign => self.sign_edit_key(&event),
                    }
                }
                WindowEvent::KeyboardInput { event, .. }
                    if self.screen == Screen::Chat && self.title.is_none() =>
                {
                    if let PhysicalKey::Code(key) = event.physical_key {
                        if event.state == ElementState::Pressed {
                            self.keys.insert(key);
                            self.chat_key(&event);
                        } else {
                            self.keys.remove(&key);
                        }
                    }
                }
                WindowEvent::KeyboardInput { event, .. }
                    if self.screen == Screen::Creative
                        && self.creative_screen.tab().search
                        && !self.mod_browser_typing()
                        && event.state == ElementState::Pressed
                        && !matches!(event.physical_key, PhysicalKey::Code(KeyCode::Escape)) =>
                {
                    if let PhysicalKey::Code(key) = event.physical_key
                        && self.search_tab_hotbar_key(key)
                    {
                        // The hovered slot took the key, and its characters
                        // go nowhere (`ignoreTextInput`).
                        typed = None;
                    } else if let Some(shortcut) = self.edit_shortcut(&event) {
                        self.creative_search_shortcut(shortcut);
                    } else if let PhysicalKey::Code(key) = event.physical_key {
                        if !self.creative_search_key(key) {
                            self.creative_search_edit(event.text.as_deref());
                        }
                    } else {
                        self.creative_search_edit(event.text.as_deref());
                    }
                }
                WindowEvent::KeyboardInput { event, .. }
                    if self.recipe_search_focused()
                        && event.state == ElementState::Pressed
                        && !matches!(event.physical_key, PhysicalKey::Code(KeyCode::Escape)) =>
                {
                    // The recipe book's search box takes every key but Escape.
                    self.recipe_key(&event);
                }
                WindowEvent::KeyboardInput { event, .. }
                    if self.mod_browser_typing()
                        && event.state == ElementState::Pressed
                        && !matches!(event.physical_key, PhysicalKey::Code(KeyCode::Escape)) =>
                {
                    // A mod's item panel's search box, as the recipe book's.
                    self.mod_browser_key(&event);
                }
                WindowEvent::KeyboardInput { event, .. }
                    if self.station_typing()
                        && event.state == ElementState::Pressed
                        && !matches!(event.physical_key, PhysicalKey::Code(KeyCode::Escape)) =>
                {
                    // The anvil rename box takes every key but Escape (AnvilScreen.keyPressed).
                    if let Some(shortcut) = self.edit_shortcut(&event) {
                        self.station_shortcut(shortcut);
                    } else if let PhysicalKey::Code(key) = event.physical_key
                        && self.station_key(key)
                    {
                    } else {
                        let backspace = event.physical_key == PhysicalKey::Code(KeyCode::Backspace);
                        self.station_text(event.text.as_deref(), backspace);
                    }
                }
                WindowEvent::KeyboardInput { event, .. }
                    if self.screen == Screen::WorldOptions
                        && !matches!(event.physical_key, PhysicalKey::Code(KeyCode::Escape)) =>
                {
                    self.world_options_key(&event)
                }
                WindowEvent::KeyboardInput { event, .. } if self.screen == Screen::Win => {
                    self.win_key(&event)?
                }
                WindowEvent::KeyboardInput { event, .. }
                    if self.screen.takes_presses() && event.state == ElementState::Pressed =>
                {
                    self.screen_press(&event)
                }
                // Options consumes presses; releases still reach the bound
                // gameplay mapping below, including sneak/sprint toggles.
                WindowEvent::KeyboardInput { event, .. }
                    if self.screen == Screen::Options && event.state == ElementState::Pressed =>
                {
                    if let Some(shortcut) = self.edit_shortcut(&event)
                        && self.options_shortcut(shortcut)
                    {
                        return Ok(());
                    }
                    if let PhysicalKey::Code(key) = event.physical_key {
                        self.options_key(key, event.text.as_deref())?;
                    }
                }
                WindowEvent::KeyboardInput { event, .. }
                    if self.screen == Screen::Paused
                        && event.state == ElementState::Pressed
                        && self.pause_menu
                        && !matches!(event.physical_key, PhysicalKey::Code(KeyCode::Escape)) =>
                {
                    if let PhysicalKey::Code(key) = event.physical_key {
                        self.native_panel_key_event(key, true, event.repeat);
                    }
                    if let PhysicalKey::Code(key) = event.physical_key {
                        self.pause_key(key)?;
                    }
                }
                WindowEvent::KeyboardInput { event, .. }
                    if self.screen == Screen::Dead && event.state == ElementState::Pressed =>
                {
                    if let PhysicalKey::Code(key) = event.physical_key {
                        self.native_panel_key_event(key, true, event.repeat);
                    }
                    if let PhysicalKey::Code(key) = event.physical_key {
                        self.death_key(key)?;
                    }
                }
                WindowEvent::KeyboardInput { event, .. } => {
                    let title_press =
                        self.dispatch_window_key(event.physical_key, event.state, event.repeat)?;
                    if title_press {
                        if let Some(shortcut) = self.edit_shortcut(&event) {
                            self.title_shortcut(shortcut);
                            return Ok(());
                        }
                        self.dispatch_title_press(
                            event_loop,
                            event.physical_key,
                            event.text.as_deref(),
                        )?;
                    }
                }
                WindowEvent::RedrawRequested => {
                    if let Some(timing) = &mut self.profile.perf.redraw {
                        timing.skip(if self.export.is_some() {
                            "export"
                        } else {
                            "frame_error"
                        });
                    }
                    horizon_client::spans::time("recover_device", || self.recover_device())?;
                    self.observe_fullscreen();
                    self.sync_ime();
                    let now = Instant::now();
                    let pointer =
                        self.profile.perf.redraw.as_ref().map(|_| {
                            (self.os_pointer_visible(), self.captured, self.pad_in_menu())
                        });
                    horizon_threads::work::tick_start();
                    // The simulation delta: every pass advances `previous`, so ticking,
                    // camera and animations see the whole wall time even when a pass
                    // draws nothing. The counters below time presented frames instead
                    // (`last_presented`, advanced only where a frame was drawn).
                    let wall = now.duration_since(self.previous);
                    self.previous = now;
                    if self.export_held() {
                        return Ok(());
                    }
                    let exporting = self.export.is_some();
                    let step = match self.export_begin_frame() {
                        Ok(step) => step,
                        Err(error) => {
                            self.abort_export(Some(error.to_string()));
                            return Ok(());
                        }
                    };
                    let elapsed = self
                        .export
                        .as_ref()
                        .map_or(wall, export::Session::frame_elapsed);
                    let advance_frame = !exporting || step.is_some();
                    if advance_frame {
                        self.frame_ticks = elapsed.as_secs_f32() * 20.0;
                        self.upload_pace.frame(elapsed);
                        // Arrow-key camera controls belong to gameplay; chat and
                        // other screens use the same keys for their own navigation.
                        if self.screen == Screen::Playing
                            && self.title.is_none()
                            && self.sign_edit.is_none()
                            && self.book.is_none()
                            && !self.dialog_open()
                        {
                            let turn = |k| f32::from(u8::from(self.keys.raw(&k)));
                            let secs = elapsed.as_secs_f32().min(0.1);
                            let yaw = (turn(KeyCode::ArrowRight) - turn(KeyCode::ArrowLeft)) * 90.0;
                            let pitch = (turn(KeyCode::ArrowDown) - turn(KeyCode::ArrowUp)) * 90.0;
                            if yaw != 0.0 || pitch != 0.0 {
                                // 90 degrees a second, as `Entity.turn` degrees.
                                self.turn_player(
                                    f64::from(yaw * secs / 0.15),
                                    f64::from(pitch * secs / 0.15),
                                );
                            }
                        }
                    }
                    if self.title.is_none() {
                        horizon_client::spans::time("update_world", || self.update_world());
                        horizon_client::spans::time("spawn_player", || self.spawn_player())?;
                    }
                    let updated = Instant::now();
                    self.track_toggle_screens();
                    self.heal_hold_latches();
                    horizon_hooks::engine::published(self.is_published());
                    self.report_activity();
                    // A queued world request also runs on a frame with no ticks.
                    if !exporting {
                        let target = self.tick_target_millis();
                        let steps = self.clock.advance(elapsed, target);
                        self.drain_native_world_request()?;
                        self.client_tick_steps(steps, Some(event_loop))?;
                    } else {
                        let result = (|| {
                            if let Some(step) = &step {
                                self.export_tick_frame(step, event_loop)?;
                            }
                            self.export_progress_frame(event_loop)
                        })();
                        match result {
                            Ok(true) => {}
                            Ok(false) => return Ok(()),
                            Err(error) => {
                                self.abort_export(Some(error.to_string()));
                                return Ok(());
                            }
                        }
                    }
                    if !exporting {
                        self.extras_frame(elapsed);
                    }
                    let completed_live_frame = self.take_live_frame_update();
                    if advance_frame || completed_live_frame {
                        self.reconnect_when_due()?;
                        self.apply_mouse_look();
                        self.input_look(elapsed.as_secs_f32());
                        self.advance_control_camera_path();
                        self.advance_flight();
                        self.tick_world_icon();
                    }
                    let ticked = Instant::now();
                    let context = (!exporting).then(|| self.frame_context());
                    let framerate_limit = if let Some(context) = context {
                        self.framerate_limit_and_cap(context)
                    } else {
                        options::FrameLimit::UNLIMITED
                    };
                    self.framerate_limit_answer = Some(framerate_limit);
                    let rendered = if exporting {
                        self.shader_overlay_frame = false;
                        self.export.is_some() && self.export_draw()
                    } else if self.skips_render(framerate_limit.value) {
                        if let Some(timing) = &mut self.profile.perf.redraw {
                            timing.skip("mod_frame_limit");
                        }
                        self.slowdown.mod_skipped();
                        false
                    } else {
                        let drawn = self.render_and_flip(elapsed)?;
                        if !drawn && let Some(timing) = &mut self.profile.perf.redraw {
                            timing.skip(match &self.renderer {
                                None => "no_renderer",
                                Some(r) if r.device_lost() => "device_lost",
                                Some(r) => r.not_drawn().map_or("no_draw", |why| why.as_str()),
                            });
                        }
                        drawn
                    };
                    // Even when the world pass was skipped, finish the player's
                    // edits before the next update hands them to the workers.
                    if !self.world.immediate_sections.is_empty() {
                        self.flush_immediate_meshes(None);
                    }
                    if !exporting || rendered {
                        self.native_frame_end()?;
                    }
                    // Time since the last presented frame, for the counters timed below:
                    // a pass that presented nothing (`rendered == false`) leaves the
                    // clock alone, so short swapchain refusals fold into the next shown
                    // frame instead of resetting its interval. After a `Suspended` or
                    // `Occluded` refusal (minimized or covered window), `on_presented`
                    // reports `None` for the first restored frame, so the whole gap is
                    // never recorded as one huge frame time; exported frames keep their
                    // synthetic step.
                    let presented_elapsed = if rendered {
                        self.last_presented
                            .on_presented(now, exporting.then_some(elapsed))
                    } else {
                        let refused = self.renderer.as_ref().and_then(|r| r.not_drawn());
                        self.last_presented.on_skipped(refused);
                        None
                    };
                    if rendered
                        && let Some((visible, grabbed, menu)) = pointer
                        && let Some(timing) = &mut self.profile.perf.redraw
                    {
                        timing.presented(
                            now,
                            visible,
                            grabbed,
                            menu,
                            !exporting && presented_elapsed.is_some(),
                        );
                    }
                    // The frame's spans, taken every frame they are recorded so they never
                    // pile up: the slow-frame line's.
                    let frame_spans = if horizon_client::spans::recording_here() {
                        horizon_client::spans::take_raw()
                    } else {
                        Vec::new()
                    };
                    // The profiler's pie chart (F3+1) collects the frame from the same spans.
                    self.debug_charts
                        .profiler
                        .frame(self.debug, now.elapsed(), &frame_spans);
                    let mut perf_times = None;
                    let (settled, playing) = frame_autotune::frame_activity(
                        context,
                        self.screen,
                        || self.streaming.terrain_loading(),
                        self.screen_over_playing()
                            || self.remote_screen_up()
                            || self.integrated_starting.is_some()
                            || self.pending_entry.is_some()
                            || self.pack_reload.is_some(),
                    );
                    let refresh = self.renderer.as_ref().filter(|_| playing).and_then(|r| {
                        frame_autotune::synced_refresh(r.config.present_mode, || {
                            self.debug_refresh_rate()
                        })
                    });
                    if let Some(r) = self.renderer.as_mut() {
                        let cpu = now.elapsed().saturating_sub(r.last_wait);
                        horizon_threads::work::tick_end(cpu.as_nanos() as u64);
                        if rendered {
                            let ms = |d: Duration| d.as_secs_f32() * 1000.0;
                            perf_times = Some((ms(cpu), r.gpu_times.last().copied()));
                            if let Some(presented) = presented_elapsed {
                                self.frame_graph.record(
                                    ms(presented),
                                    ms(cpu),
                                    r.gpu_times.last().copied(),
                                    ms(r.last_wait),
                                );
                            }
                            if !exporting && let Some(presented) = presented_elapsed {
                                frame_autotune::observe(
                                    &self.settings.horizon,
                                    settled,
                                    (&mut self.gpu_culling_auto, &mut self.dynamic_resolution),
                                    &mut self.frame_graph,
                                    r,
                                    (ms(cpu), ms(presented)),
                                );
                            }
                            if self.title.is_some() {
                                self.slowdown.leave_world();
                            }
                            self.slowdown.frame(
                                (
                                    &self.settings.horizon,
                                    self.settings.render_distance,
                                    self.dim.id(),
                                    self.settings.vsync,
                                ),
                                r,
                                &self.gpu_culling_auto,
                                framerate_limit,
                                refresh,
                                presented_elapsed
                                    .filter(|_| playing)
                                    .map(|presented| (ms(cpu), ms(presented))),
                            );
                            // The frame's CPU, phase and block-entity series align with its
                            // frame time below, so they are recorded with it — all skipped
                            // together for the first frame after a Suspended/Occluded gap.
                            if presented_elapsed.is_some() {
                                self.frame_stats.record_cpu(ms(cpu));
                                let render = r.last_encode;
                                self.frame_stats.record_phases([
                                    ms(updated - now),
                                    ms(ticked - updated),
                                    ms(ticked.elapsed().saturating_sub(r.last_wait + render)),
                                    ms(render),
                                ]);
                                self.frame_stats
                                    .record_block_entities(r.static_block_entity_frame_stats());
                            }
                        }
                        self.frame_stats.record_gpu(&r.gpu_times);
                        // An export's interval is the video's step, not the time the frame took.
                        self.gpu_utilization
                            .frame(&r.gpu_times, presented_elapsed.filter(|_| !exporting));
                        r.gpu_times.clear();
                    }
                    if !exporting {
                        self.limit_frame(framerate_limit.value);
                    }
                    self.update_pause_state();
                    self.service_integrated_lod_eviction();
                    if let Some(server) = &self.integrated {
                        server.set_paused(self.pause);
                        server.set_distances(
                            self.settings.render_distance,
                            self.settings.simulation_distance,
                            self.settings.entity_distance,
                        );
                        self.apply_pvp_legacy_rules();
                    }
                    self.clock.end_frame(self.pause);
                    self.poll_panorama();
                    self.complete_screenshot_result();
                    if let Some(result) =
                        self.renderer.as_mut().and_then(|r| r.capture_result.take())
                        && let Some(reply) = self.pending_render_capture.take()
                    {
                        let value = result.unwrap_or_else(|e| serde_json::json!({ "error": e }));
                        let _ = reply.send(value.to_string());
                    }
                    if rendered {
                        if let Some(presented) = presented_elapsed {
                            self.frame_stats.record(presented.as_secs_f32() * 1000.0);
                            if let Some((cpu, gpu)) = perf_times {
                                self.record_perf_frame(
                                    presented.as_secs_f32() * 1000.0,
                                    cpu,
                                    gpu,
                                    &frame_spans,
                                );
                            }
                        }
                        if horizon_threads::alloc_count::ON {
                            self.record_frame_allocs();
                        }
                        if let Some(presented) = presented_elapsed {
                            self.debug_charts
                                .frame_times
                                .log(presented.as_nanos() as i64);
                        }
                        if self.frames == 0 {
                            // The launcher times Play to this line (launcher/src/perf.rs).
                            log::info!(
                                "Horizon: first frame after {} ms",
                                self.started.elapsed().as_millis()
                            );
                        }
                        if self.title.is_some() {
                            self.perf.title_shown();
                        }
                        if self.title.is_none()
                            && self.screen == Screen::Playing
                            && self.player.is_some()
                            && !self.shader_overlay_frame
                        {
                            if let Some(presented) = presented_elapsed {
                                self.perf
                                    .frame(presented.as_secs_f32() * 1000.0, &frame_spans);
                            }
                            if startup::filling() {
                                let mut fill: Vec<(&'static str, usize)> =
                                    self.streaming.stages().to_vec();
                                fill.push(("resident", self.world.chunks.len()));
                                fill.push(("uploads", self.pending_uploads.len()));
                                fill.push(("backlog", self.remote_backlog()));
                                startup::counters("world.fill", &fill);
                            }
                            if startup::on() {
                                startup::view_filled(
                                    self.world.chunks.len(),
                                    self.streaming.pending()
                                        + self.pending_uploads.len()
                                        + self.remote_backlog(),
                                    self.streaming.radius.max(0) as u32,
                                );
                            }
                            self.world_frames += 1;
                        }
                        self.frames += 1;
                        self.fps_frames += 1;
                        horizon_client::crash::debug_crash_tick();
                        if self.fps_at.elapsed() >= Duration::from_secs(1) {
                            self.fps = self.fps_frames as f32 / self.fps_at.elapsed().as_secs_f32();
                            self.fps_frames = 0;
                            self.fps_at = Instant::now();
                        }
                        if self.options.frames.is_some_and(|f| self.frames >= f)
                            || self
                                .options
                                .world_frames
                                .is_some_and(|f| self.world_frames >= f)
                        {
                            self.client_quit.set(ClientQuit::ShuttingDown);
                            event_loop.exit();
                        }
                    }
                }
                _ => {}
            }

            Ok(())
        })();
        if let Some(post) = mouse_post
            && result.is_ok()
        {
            self.screen_mouse_post(post);
        }
        // ScreenEvent.CharacterTyped.Pre: GLFW's char callback comes after its
        // key callback, so a key's characters reach the screen the key left
        // open, after the key's own effects (`KeyboardHandler.charTyped`).
        self.screen_chars_typed(typed.as_deref());
        self.apply_pending_mod_link();
        if let Err(e) = result {
            if self.export.is_some() {
                self.abort_export(Some(e.to_string()));
            }
            self.error = Some(e.into());
            self.exit_on_error(event_loop);
        }
    }

    /// Title navigation after any edit shortcut, shared with the virtual keyboard.
    fn dispatch_title_press(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        physical_key: PhysicalKey,
        text: Option<&str>,
    ) -> Result<()> {
        // `TabNavigationBar.keyPressed` comes before the open
        // tab's own widgets: Ctrl plus a digit or Tab picks a
        // tab instead of reaching them.
        if let PhysicalKey::Code(key) = physical_key {
            let ctrl = self.has_control_down_with_quirk();
            let shift = self.has_shift_down();
            let tab = self
                .title
                .as_mut()
                .and_then(|t| t.tab_bar_key(key, ctrl, shift));
            if let Some(sound) = tab {
                if sound {
                    self.audio.play_button_click();
                }
                return Ok(());
            }
        }
        let (w, h) = self.gui_size();
        match physical_key {
            // `WorldListEntry.keyPressed`: Space joins too, with the button click sound.
            PhysicalKey::Code(code @ (KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space))
                if code != KeyCode::Space
                    || self.title.as_mut().is_some_and(|t| {
                        !t.has_caret_field()
                            && (t.list_focused()
                                || t.focused_button.is_some()
                                || t.player_action_focused())
                    }) =>
            {
                let (action, sound) = self
                    .title
                    .as_mut()
                    .map_or((Action::None, false), |t| t.confirm_key_size((w, h)));
                self.save_title_options();
                if sound {
                    self.audio.play_button_click();
                }
                self.title_action(event_loop, action)?;
            }
            PhysicalKey::Code(
                key @ (KeyCode::Backspace
                | KeyCode::Delete
                | KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::Home
                | KeyCode::End),
            ) if self.title.as_mut().is_some_and(|t| t.has_caret_field()) => {
                self.title_caret_key(key);
            }
            PhysicalKey::Code(
                key @ (KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::ArrowUp
                | KeyCode::ArrowDown),
            ) => {
                let shift = self.has_shift_down();
                if let Some(t) = self.title.as_mut() {
                    t.arrow_key(key, (w, h), shift);
                }
            }
            PhysicalKey::Code(key)
                if self
                    .title
                    .as_mut()
                    .is_some_and(|t| t.page_missing_mods(key, (w, h))) => {}
            PhysicalKey::Code(KeyCode::Backspace) => self.title_edit(None, true),
            PhysicalKey::Code(KeyCode::Tab) => {
                let shift = self.has_shift_down();
                if let Some(t) = self.title.as_mut() {
                    t.tab_dir(shift, (w, h));
                }
            }
            PhysicalKey::Code(KeyCode::Escape) => {
                if let Some(t) = self.title.as_mut() {
                    t.escape();
                    self.reopen_data_packs(event_loop)?;
                }
                self.save_title_options();
            }
            PhysicalKey::Code(KeyCode::F5) => {
                if let Some(t) = self.title.as_mut() {
                    t.refresh_servers();
                }
            }
            _ => self.title_edit(text, false),
        }
        Ok(())
    }

    /// Dispatch a window key left by the screen-specific handlers. Return true
    /// when the title needs the full event for text and edit shortcuts. A release
    /// over the title is consumed without reaching the mappings.
    fn dispatch_window_key(
        &mut self,
        physical_key: PhysicalKey,
        state: ElementState,
        repeat: bool,
    ) -> Result<bool> {
        let pressed = state == ElementState::Pressed;
        if self.title_input_active() {
            return Ok(pressed);
        }
        let PhysicalKey::Code(key) = physical_key else {
            return Ok(false);
        };
        // The resource reload's `LoadingOverlay` gates clicks, scroll, IME and
        // `Minecraft.handleKeybinds`, but `KeyMapping.set` for movement mappings does not
        // check `gui.overlay() == null`: in multiplayer the player can walk while it fades out.
        if self.reload_overlay_shown() {
            let canceled = self.key_press_canceled(key, pressed, repeat);
            self.reload_overlay_key(key, pressed, repeat, canceled);
            return Ok(false);
        }
        if self.key_press_canceled(key, pressed, repeat) {
            if self.options.agent_session.is_some() {
                self.events.note(self.ticks, serde_json::json!({
                    "event":"input-canceled", "hook":"key_mapping_pre",
                    "key":horizon_client::keybinds::key_name(key), "input_seq":self.input_trace.events(), "frame":self.frames
                }));
            }
            return Ok(false);
        }
        self.native_panel_key_event(key, pressed, repeat);
        // Screen.keyPressed sees the physical key, repeats included.
        if pressed
            && self.screen == Screen::Inventory
            && (self.merchant_key(key) || self.recipe_book_key(key))
        {
            return Ok(false);
        }
        // `Minecraft.handleKeybinds`: key.smoothCamera is clicked on a repeat too.
        if pressed
            && horizon_client::keybinds::key_name(key)
                .is_some_and(|n| self.settings.keys.get("key.smoothCamera") == n)
        {
            self.smooth_camera_action();
        }
        // `key.fullbright` is Horizon's, unbound by default: no vanilla mapping
        // translates it, so its press is taken here. It is not swallowed: a key it
        // shares with a mapping still drives that mapping, as vanilla runs every
        // mapping bound to a key.
        if pressed
            && !repeat
            && let Some(name) = horizon_client::keybinds::key_name(key)
        {
            self.fullbright_key_press(name);
        }
        // ScreenEvent.KeyPressed.Post / KeyReleased.Post: no screen arm
        // took the key, so the open screen's `keyPressed` returned
        // false; a cancel marks it handled and the game's own key
        // handling never sees it.
        if self.screen_key_post(key, pressed, repeat) {
            return Ok(false);
        }
        self.mapped_key_event(key, pressed, repeat)?;
        Ok(false)
    }
}
/// clouds.png as filled cells (`CloudRenderer.prepare`: alpha 10 or more).
fn load_clouds(root: &horizon_assets::resource_source::ResourceSource) -> (u32, u32, Vec<bool>) {
    root.read("assets/minecraft/textures/environment/clouds.png")
        .map_err(Into::into)
        .and_then(|bytes| horizon_client::hud::decode_bytes(&bytes))
        .map(|(w, h, px)| {
            (
                w,
                h,
                px.as_chunks::<4>().0.iter().map(|p| p[3] >= 10).collect(),
            )
        })
        .unwrap_or((1, 1, vec![false]))
}
/// misc/forcefield.png for the world border wall (square, power of two, capped before decode and
/// mip-chain generation).
fn load_forcefield(root: &horizon_assets::resource_source::ResourceSource) -> (u32, u32, Vec<u8>) {
    const MAX_FORCEFIELD_SIDE: u32 = 4096;
    let allowed = |w: u32, h: u32| w == h && w.is_power_of_two() && w <= MAX_FORCEFIELD_SIDE;
    root.read("assets/minecraft/textures/misc/forcefield.png")
        .ok()
        .filter(|bytes| {
            horizon_client::hud::png_bytes_size(bytes).is_some_and(|(w, h)| allowed(w, h))
        })
        .and_then(|bytes| horizon_client::hud::decode_bytes(&bytes).ok())
        .filter(|(w, h, _)| allowed(*w, *h))
        .unwrap_or((1, 1, vec![0; 4]))
}
impl<'a> Game<'a> {
    /// A game with no world open, over the loaded resources: the window's,
    /// or an integrated server's on its own thread.
    fn new(
        res: &'a Arc<Resources>,
        pack: PackResources,
        gui: UiResources,
        options: Options,
        settings: Settings,
        audio: Audio,
        prepared: Option<GameCpuResources>,
    ) -> Result<Self> {
        let phase = match Self::mod_phase_for_construction() {
            mod_api::__private::ModPhase::Packages if cfg!(test) => {
                mod_api::__private::ModPhase::World
            }
            mod_api::__private::ModPhase::Packages => mod_api::__private::ModPhase::Setup,
            phase => phase,
        };
        let mod_phase = mod_api::__private::PhaseOwner::new(phase);
        // A scoped hook on this thread asks this game's parts.
        mod_api::__private::mark_game_thread();
        let standalone_geometry = native_block_entity_draw::StandaloneGeometry::new(&pack, &gui);
        let loop_side = options.execution_role.loop_side();
        let root = options.resources.clone();
        let mod_sources = options.mods.clone();
        let registry = pack.assets.registry;
        // Until a world is opened the streamer is idle.
        let mut streaming = Streaming::new(
            Arc::new(TestTerrain::new(registry, res.biomes())?),
            pack.context.clone(),
            1,
        );
        streaming.paused = true;
        let level = Level::default();
        let save = Arc::new(SaveDir::new(
            std::env::current_dir()?
                .join("saves")
                .join(".horizon-title"),
            horizon_client::save::LevelShape::OVERWORLD,
        ));
        let prepared = prepared.map(Ok).unwrap_or_else(|| {
            GameCpuResources::load_for_game(
                &horizon_assets::resource_source::ResourceRoot::new(
                    root.clone(),
                    packs::cache_dir(),
                    pack.source.clone(),
                ),
                None,
                if options.execution_role.is_logical_server() {
                    resource_loader::CatalogLoad::DeferredServer
                } else {
                    resource_loader::CatalogLoad::Client
                },
            )
        })?;
        let world = Game::world_for_mods(res.facts().air, 0);
        let tutorial = tutorial::Tutorial::new(tutorial::Step::from_option(
            settings.file.int("tutorialStep"),
        ));
        let creative = options.creative;
        let inventory = vec![None; 36];
        let now = Instant::now();
        let (look, role) = (options.look, options.execution_role);
        let isolated_desktop = options.agent_session.is_some();
        let slow_frame_ms = options
            .spikes
            .unwrap_or(horizon_client::client_perf::SLOW_FRAME_MS);
        let particles = horizon_client::particles::ParticleEngine::new(
            &pack.source,
            &gui.atlas.sprites,
            &gui.atlas.translucent,
        );
        let resource_source = pack.source.clone();
        let mut game = Game {
            exploits: Default::default(),
            structure_spawns: horizon_client::mobs::spawn_selection::StructureSpawns::load(
                &options.resources,
            ),
            world_biomes: None,
            world_biomes_base: None,
            res: res.clone(),
            rest_loader: None,
            pending_entry: None,
            debug_density: RefCell::default(),
            pending_pack_reload: false,
            frame_attempted: render_settings::FrameAttempt::default(),
            pack_folder: None,
            pack_reload: None,
            reload_overlay_hidden: false,
            reload_overlay_v2_policy: None,
            reload_overlay_draw: None,
            loading_overlay_preview: Cell::new(None),
            loading_overlay_preview_finished: Cell::new(None),
            loading_overlay_preview_policy: Cell::new(None),
            loading_overlay_preview_input: LoadingOverlayPreviewInput::default(),
            server_packs: Default::default(),
            insecure_chat: Default::default(),
            link_prompt: None,
            pending_mod_link: std::cell::RefCell::new(None),
            command_prompt: None,
            code_of_conduct: None,
            dialogs: Default::default(),
            integrated_starting: None,
            world_refused: None,
            world_renderer_ready: false,
            collision: res.collision(),
            motion: res.motion(),
            health_resources: res.motion().health.clone(),
            damage_tag_generation: 1,
            data_map_registries: Vec::new(),
            pack,
            gui,
            instance_groups: Default::default(),
            prepared_world_texts: Default::default(),
            standalone_geometry,
            fog: Default::default(),
            screen_fx: Default::default(),
            item_activation: Default::default(),
            weather_parameters: Default::default(),
            panorama_rotation: Default::default(),
            world,
            streaming,
            lod: None,
            lod_request: None,
            lod_source_attempted: false,
            lod_cache_invalidated: false,
            lod_cache_validated: false,
            lod_first_load: false,
            far_beacons: HashMap::new(),
            lod_observe: Default::default(),
            lod_level: None,
            lod_covered_at: None,
            view_arrival: Default::default(),
            view_arriving: false,
            release_when_settled: false,
            release_last_unload: None,
            release_after_join: None,
            trimmed_at: Instant::now(),
            applied_far_distance: 0,
            options,
            command_harness_scheduled_tick_range: false,
            player: None,
            spawn: None,
            clock: FixedStep::default(),
            previous_position: Vec3::ZERO,
            rope_rot_old: (0.0, 10.0),
            eye: 1.62,
            previous_eye: 1.62,
            yaw: look.map_or(level.rotation[0], |l| l.0),
            pitch: look.map_or(level.rotation[1], |l| l.1),
            inventory,
            selected: 0,
            carried: None,
            craft_grid: vec![None; 9],
            parked_inventory_grid: Default::default(),
            craft_size: 2,
            craft_table: None,
            inv_drag: None,
            bundle_mouse: Default::default(),
            inv_clicks: Default::default(),
            last_inv_click: None,
            inv_double_click: false,
            last_quick_moved: None,
            mod_quick_move_declined: None,
            container: None,
            open_container_slots: None,
            station: None,
            hovered_tooltip: None,
            potions: Default::default(),
            scratch_slot: None,
            mining: None,
            destroying: HashMap::new(),
            destroy_delay: 0,
            use_delay: 0,
            creative,
            mode: if creative {
                horizon_client::command::args::GameMode::Creative
            } else {
                horizon_client::command::args::GameMode::Survival
            },
            keys: Default::default(),
            physical_keys: HashSet::new(),
            rejected_keys: HashSet::new(),
            physical_buttons: HashSet::new(),
            raw_physical_buttons: HashSet::new(),
            agent_mouse_holds: [false; 2],
            drag_button: None,
            right_click_emulation: Default::default(),
            left: false,
            right: false,
            legacy_block_suppressed: None,
            cursor: GuiPointer::default(),
            cursor_icon: horizon_client::widgets::Cursor::Arrow,
            hidden_cursor: None,
            captured: false,
            capture_mode: None,
            regrab_on_refocus: false,
            mouse_grab_hook_active: false,
            keyboard_mouse: true,
            split_window: false,
            view_at: [0, 0],
            split_hud: Default::default(),
            split_auth: None,
            focused: true,
            unclaimed_window: false,
            unclaimed_modifiers: None,
            focus_after_run: None,
            ime_allowed: false,
            ime_area: None,
            focus_lost: None,
            modifiers: winit::keyboard::ModifiersState::empty(),
            fullscreen: horizon_client::window::FullscreenState::new(false),
            video_modes: Default::default(),
            mouse: MouseLook::default(),
            agent_pointer: false,
            smooth_camera: false,
            toggles: Default::default(),
            was_playing: false,
            pause: false,
            debug: false,
            gpu_passes: false,
            gpu_pass_detail: false,
            screen: Screen::Playing,
            screen_state: screen_build::ScreenState::default(),
            window: None,
            resize_state: None,
            renderer: None,
            last_device_recovery: None,
            retried_device_api: None,
            safe_start_proof: settings.device_loss_proof.clone(),
            entity_vertices: Vec::new(),
            entity_draw: Default::default(),
            dynamic_lights: Vec::new(),
            luminance: Default::default(),
            see_through_vertices: Vec::new(),
            shadow_only_vertices: Default::default(),
            entity_spans: Default::default(),
            entity_motion: Default::default(),
            entity_motion_posed: Default::default(),
            skin_models: Default::default(),
            skin_frame: Default::default(),
            distant_entities: Default::default(),
            stand_draws: Default::default(),
            glowing_vertices: Default::default(),
            hand_shading: Default::default(),
            mod_sounds: Default::default(),
            mod_clear_particles: Default::default(),
            pack_ids: None,
            health_hud: hud_layout::HealthHud::default(),
            hud_batch: HudBatch::scratch([1, 1]),
            hud_throttle: Default::default(),
            hotbar_items: Default::default(),
            hud_draws: Vec::new(),
            hud_glyph_scratch: HudGlyphScratch::new(),
            started: now,
            spectator_gui: Default::default(),
            previous: now,
            last_presented: horizon_client::perf_overlay::PresentedClock::new(now),
            last_input: now,
            pad: Default::default(),
            touch_play: Default::default(),
            touch_menu: Default::default(),
            input_source: if isolated_desktop {
                None
            } else {
                play_input::input_source(role)
            },
            frames: 0,
            framerate_limit_answer: None,
            glint_frame: Default::default(),
            kept_block_entities: Default::default(),
            live_scenes: Default::default(),
            scene_world_cache: Default::default(),
            text_patches: Default::default(),
            prepared_model_draws: Default::default(),
            block_instances: Default::default(),
            particle_quads: Default::default(),
            // Only a client draws a view. Region games never submit world geometry.
            world_geometry: (!role.is_logical_server()).then(Default::default),
            debug_renderers: Vec::new(),
            debug_renderers_version: None,
            debug_hitboxes: Vec::new(),
            gizmo_scratch: Default::default(),
            hud_layer_next: None,
            hud_pass: Default::default(),
            hud_layers_drawn: Default::default(),
            mod_view_distances: Default::default(),
            mod_block_draws: Default::default(),
            item_level_cache: Default::default(),
            world_frames: 0,
            shader_overlay_frame: false,
            shader_reload_overlay: None,
            shader_toggle_pending: false,
            fps: 0.0,
            fps_frames: 0,
            fps_at: now,
            ticks: 0,
            texture_ticks: 0,
            error: None,
            message: None,
            save,
            pending_provenance_saves: Vec::new(),
            level,
            player_autosaves: Default::default(),
            pending_autosave_notification: false,
            world_writes: Default::default(),
            session_lock: None,
            world_adopted: false,
            audio,
            loop_context: Arc::new(res.core.item_data.context().loop_context(loop_side, [])),
            setting_overrides: Default::default(),
            damage_hooks: native_hooks::DAMAGE_HOOKS,
            music: {
                // The manager starts with the saved option (MusicManager's constructor).
                let mut music = horizon_client::music::MusicManager::default();
                music.frequency = horizon_client::music::MusicFrequency::parse(
                    &settings.file.name("musicFrequency"),
                );
                music
            },
            music_layers: Default::default(),
            // ToastManager.initializeMusicToast: Pause and Pause and Toast make the toast.
            now_playing: (settings.file.int("musicToast").clamp(0, 2) != 0).then(Default::default),
            music_toast_state: settings.file.int("musicToast").clamp(0, 2) as u8,
            music_notes: Default::default(),
            ambience: Default::default(),
            sound_paused: false,
            mod_sounds_paused: false,
            cart_sounds: HashSet::new(),
            riding_cart_sounds: None,
            riding_sound: None,
            was_fall_flying: false,
            bee_sounds: HashMap::new(),
            guardian_sounds: HashSet::new(),
            guardian_look_scratch: Vec::new(),
            item_cells_scratch: Default::default(),
            dropped: Default::default(),
            next_entity: 0,
            regions: Default::default(),
            ticked_entities_through: u32::MAX,
            contact_drops: 0..0,
            particles,
            pickups: Default::default(),
            sign_edit: None,
            book: None,
            book_last_click: None,
            lectern_pulses: Vec::new(),
            loading_progress: 0.0,
            creation_job: None,
            loading_progress_at: None,
            moving_pistons_stale: false,
            spawn_origin: None,
            spawn_hook_fired: false,
            spawn_hook_cancelled: false,
            world_spawn_pending: false,
            spawn_spiral: Default::default(),
            player_spawn: None,
            pending_spawns: Vec::new(),
            spawn_wait: Vec::new(),
            mobs: Default::default(),
            stand_states: Default::default(),
            mob_index: Default::default(),
            creatures: Default::default(),
            arrow_columns: Default::default(),
            sculk: Default::default(),
            raiding: Default::default(),
            attack_ticks: 100,
            attack_item: None,
            attack_item_broken: false,
            last_hurt_by_player: HashMap::new(),
            lead_killers: HashMap::new(),
            love_cause: HashMap::new(),
            died: Default::default(),
            be_anims: {
                let mut anims = horizon_client::block_entity_anim::BlockEntityAnims::default();
                anims.classify(registry);
                anims
            },
            using: None,
            use_duration: 0,
            use_start: Default::default(),
            crossbow_sounds: [false; 2],
            view: Default::default(),
            limiter: horizon_client::window::FramerateLimiter::new(0),
            frame_clock: Default::default(),
            scope_scale: 0.5,
            frame_ticks: 0.0,
            title: None,
            native_world_request: None,
            native_title_request: None,
            armor: [None, None, None, None],
            offhand: None,
            equipment: Default::default(),
            hotbar_pop: [0; 10],
            hand: Hand::Main,
            shield_cooldown: 0,
            cooldowns: Default::default(),
            command_source: None,
            command_source_eyes: None,
            command_damage_by_shulker_bullet: false,
            native_command_filter: false,
            titles: Default::default(),
            tool_highlight: Default::default(),
            saving_indicator: Default::default(),
            autosaving: false,
            // `computeNextAutosaveInterval` at the clock's 20 ticks a second.
            ticks_until_autosave: 6000,
            autosave_failures: 0,
            applied_modifiers: Vec::new(),
            equipment_modifiers_applied: false,
            experience: Experience::default(),
            orbs: Default::default(),
            orb_grid: Default::default(),
            xp_delay: 0,
            ordered: Default::default(),
            #[cfg(feature = "state-digest")]
            state_dispatch: None,
            level_up_sound: Default::default(),
            swing: Default::default(),
            drawn_swing: Default::default(),
            swings_started: 0,
            swings_asked: 0,
            host_swings_sent: 0,
            predicted_swings: 0,
            blocks_placed: 0,
            click_animations: Some(Default::default()),
            heights: Default::default(),
            sway: Default::default(),
            visible_hands: [(0, None), (0, None)],
            hands_replaced: [false; 2],
            clicks: Default::default(),
            attack_clicks: hand::ATTACK_CLICKS,
            use_clicks: hand::USE_CLICKS,
            hand_strength: Default::default(),
            settings,
            // A missing or unreadable file gives the defaults; mod buttons are
            // merged at read time, never persisted.
            touch_settings: horizon_client_render::touch::Settings::load(
                &Self::touch_settings_path(),
            ),
            tutorial,
            tutorial_toasts: Vec::new(),
            narrator_toast: None,
            toast_holds: Default::default(),
            mod_toasts: Default::default(),
            narration: Default::default(),
            options_from_title: false,
            dragging: false,
            avatar: Default::default(),
            flash: 0,
            custom_sky: Default::default(),
            rain_sound_time: 0,
            lightning_seen: [0; 2],
            sleeping: None,
            sleep_timer: 0,
            player_beds: Vec::new(),
            sleep_seen: (0, 0),
            dim: Dim::Overworld,
            world_root: PathBuf::new(),
            carrier_retention_snapshot: Vec::new(),
            owner_migration: None,
            world_flat: false,
            world_debug: false,
            server_trips: Vec::new(),
            level_teleports: Vec::new(),
            teleport_notes: Vec::new(),
            levels: Default::default(),
            level_pass: Default::default(),
            portals: Default::default(),
            respawn_config: None,
            end_portal_travel: false,
            win: None,
            end: Default::default(),
            block_ticks: Ticks::new(0),
            tick_scratch: TickScratch::default(),
            tick_chunks: Default::default(),
            tickets: Default::default(),
            terrain_tiers: Default::default(),
            random_tick_sections: Default::default(),
            postprocess_ready: Default::default(),
            level_events: Vec::new(),
            queued_explosions: VecDeque::new(),
            falling_vertices: Default::default(),
            falling_slots: Default::default(),
            falling_index: Default::default(),
            tnt_index: Default::default(),
            dropped_index: Default::default(),
            orb_index: Default::default(),
            falling: Default::default(),
            transient_blocks: Default::default(),
            paintings: Default::default(),
            painting_variants: prepared.painting_variants,
            item_frames: Default::default(),
            frame_model: prepared.frame_model,
            glow_frame_model: prepared.glow_frame_model,
            map_frame_model: prepared.map_frame_model,
            glow_map_frame_model: prepared.glow_map_frame_model,
            armor_stands: Default::default(),
            location_equipment: Default::default(),
            force_location_effects: false,
            cushions: Default::default(),
            others: Default::default(),
            armor_stand_assets: prepared.armor_stand_assets,
            waypoint_styles: prepared.waypoint_styles,
            waypoints: Default::default(),
            locator_camera: None,
            native_camera_frame: None,
            local_player_skin_override: None,
            posed_rotation: None,
            hand_follows_camera: Default::default(),
            view_first_person: true,
            posed_roll: 0.0,
            sequence_frame_roll: None,
            sequence_frame_asks: None,
            post_effects: Vec::new(),
            polytone_post_ticks: 0.0,
            spectated_post_effect: None,
            spectated_effect_active: false,
            spectated_camera_last: std::cell::Cell::new(None),
            experience_display: Default::default(),
            experience_bar_pins: Vec::new(),
            boats: Default::default(),
            leash_boats: Vec::new(),
            stand_targets: Vec::new(),
            solid_general_entities: Vec::new(),
            vehicle_boxes: Default::default(),
            boat_models: prepared.boat_models,
            crystal_model: prepared.crystal_model,
            cushion_model: prepared.cushion_model,
            entity_models: prepared.entity_models,
            carts: Default::default(),
            watched_vehicles: Vec::new(),
            jukebox_sounds: HashMap::new(),
            bolts: Vec::new(),
            maps: maps::Maps::default(),
            fight: dragon::Fight::default(),
            dragon: Default::default(),
            crystals: Default::default(),
            breath_clouds: Default::default(),
            dragon_model: prepared.dragon_model,
            map_patches: Vec::new(),
            dynamic_textures: Default::default(),
            dynamic_render_types: Default::default(),
            kept_models: Default::default(),
            name_tag_layouts: Default::default(),
            text_displays: Default::default(),
            interactions: Default::default(),
            remote_knots: Default::default(),
            knot_ids: Default::default(),
            text_display_vertices: 0,
            skin_downloads: RefCell::new({
                let mut downloads = horizon_client::skins::Downloader::new(
                    std::env::current_dir()
                        .unwrap_or_default()
                        .join("assets/skins"),
                );
                downloads.set_resource_root(resource_source.clone());
                downloads
            }),
            skin_profiles: RefCell::new(horizon_client::skins::Resolver::new()),
            player_preview_account: RefCell::default(),
            skin_slots: horizon_client::skins::SkinSlots::new(horizon_client::hud::SKIN_SLOTS),
            cosmetics: Default::default(),
            skin_3d: Default::default(),
            trim_slots: Default::default(),
            cart_models: prepared.cart_models,
            riding: None,
            started_riding: Vec::new(),
            rotation_forced: false,
            posed_rider: None,
            pending_vehicle: None,
            ender_items: vec![None; 27],
            ender_open: None,
            pending: Default::default(),
            spill: Default::default(),
            recipe_ui: Default::default(),
            mount_menu: Default::default(),
            hook: Default::default(),
            remote_hooks: Vec::new(),
            npc_hooks: Vec::new(),
            tridents: Default::default(),
            rockets: Default::default(),
            ominous_spawners: Default::default(),
            creaking: Default::default(),
            spawners: Default::default(),
            spawn_scratch: Default::default(),
            trident_model: prepared.trident_model,
            arrow_model: prepared.arrow_model,
            bee_stinger_model: prepared.bee_stinger_model,
            tnts: Default::default(),
            hoppers: Default::default(),
            transactions: Default::default(),
            block_entity_tick_key: None,
            block_entity_tick_items: None,
            block_entity_tick_shapes: None,
            wasm_dispatch_failures: horizon_mod_runtime::dispatch_failures::DispatchFailures,
            contents_changing: Vec::new(),
            mod_screen: None,
            mod_container_viewers: HashMap::new(),
            item_columns: None,
            pass_stamps: None,
            pickup_columns: None,
            pass_mobs: None,
            geyser_early_launches: Vec::new(),
            spawner_tick_positions: Vec::new(),
            trial_spawner_tick_positions: Vec::new(),
            loop_states: Default::default(),
            creative_screen: prepared.creative_screen,
            creative_narration: Default::default(),
            creative_features: Arc::default(),
            creative_ignore_text: false,
            control: None,
            agent_control_on: false,
            agent_last: None,
            frame_stats: Default::default(),
            alloc_mark: None,
            perf: Default::default(),
            pending_screenshot: None,
            screenshot_sequence: None,
            panorama: None,
            panorama_writing: Vec::new(),
            panorama_tickets: Default::default(),
            export: None,
            native_export: native_export::NativeExport::default(),
            visual_offset: 0,
            pending_render_capture: None,
            pending_sign_edit: None,
            pending_bench: None,
            flight: None,
            control_camera: None,
            control_camera_path: Default::default(),
            ui_wait: Default::default(),
            events: Default::default(),
            input_trace: Default::default(),
            repro: Default::default(),
            profile: profile_capture::Profile::new(slow_frame_ms),
            tick_script: tick_script::TickScript::from_env(),
            agent: agent::Agent::default(),
            view_frustum: None,
            occlusion: Default::default(),
            async_particle_culler: RefCell::new(Default::default()),
            pending_uploads: horizon_client::streaming::PendingUploads::new(),
            upload_pace: Default::default(),
            frame_graph: Default::default(),
            extras: Default::default(),
            pvp: Default::default(),
            legacy_combat: std::cell::Cell::new(false),
            mods: mod_sources,
            mod_jobs: Default::default(),
            recipe_tables: Default::default(),
            panel: Default::default(),
            native_shaders: Default::default(),
            native_input: Default::default(),
            native_lifecycle: Default::default(),
            client_block_notice: Cell::new(None),
            resident_entities: Default::default(),
            lent_mobs: Default::default(),
            held_out: Vec::with_capacity(4),
            native_configs: Default::default(),
            mod_phase,
            native_net: Default::default(),
            native_replaced_screen: None,
            native_mod_screen: None,
            native_mod_screen_menu: None,
            mod_screen_detached_menu: None,
            native_screen_pointer: Default::default(),
            sky_darken_memo: Default::default(),
            water_plane_memo: Default::default(),
            water_plane_scan: Default::default(),
            vehicle_mobs: Default::default(),
            persist: Default::default(),
            missing_professions: Default::default(),
            entity_attachments: Default::default(),
            entity_initialization: Default::default(),
            attachment_indexes: Default::default(),
            remote: None,
            local_chat_tree: None,
            last_server: Default::default(),
            replay: Default::default(),
            lan: None,
            integrated: None,
            level_shapes: Default::default(),
            serving: None,
            serving_flags: None,
            emergency_save: None,
            world_options: None,
            options_to_world_options: false,
            command_block_screen: None,
            block_editor: None,
            structure_templates: HashMap::new(),
            test_defs: Default::default(),
            test_defs_snapshot: false,
            test_timelines: HashMap::new(),
            test_highlights: HashMap::new(),
            game_tests: game_tests::GameTests::default(),
            #[cfg(feature = "friends")]
            friends: None,
            #[cfg(feature = "friends")]
            friends_setup: None,
            #[cfg(feature = "friends")]
            friends_drawn: None,
            social: Default::default(),
            debug_keys: Default::default(),
            debug_charts: Default::default(),
            debug_subscriber: Default::default(),
            debug_entries: horizon_client::debug_entries::DebugEntries::load(
                &std::env::current_dir().unwrap_or_default(),
            ),
            debug_options: None,
            memory_meter: Default::default(),
            debug_columns: Default::default(),
            debug_paint: Default::default(),
            debug_refresh: Default::default(),
            gpu_utilization: Default::default(),
            gpu_culling_auto: horizon_client::autotune::GpuCullingAuto::with_integrated(
                horizon_client::gfx::adapter().is_some_and(|a| a.kind == "integrated"),
            ),
            dynamic_resolution: Default::default(),
            slowdown: Default::default(),
            rendered_mobs: Default::default(),
            distant_mobs: Default::default(),
            screen_blur_requested: Default::default(),
            blur_regions: Default::default(),
            spawn_counts: HashMap::new(),
            spawn_policies: HashMap::new(),
            passages: Default::default(),
            pause_menu: true,
            pause_focus: None,
            death_focus: None,
            focus_screen: 0,
            previous_mode: None,
            gamemode_switcher: None,
            clipboard: horizon_client::clipboard::SystemClipboard::for_session(isolated_desktop),
            user_input: Default::default(),
            text_selection: Default::default(),
            saved_for_exit: false,
            client_quit: std::cell::Cell::new(ClientQuit::Running),
            pointer_request: std::cell::Cell::new(None),
            pending_save: None,
            pending_dropped_files: Vec::new(),
            server_tick_deadline: None,
            frame_drawn: true,
            world_icon: None,
            forced_hit: None,
            tick_hit: Default::default(),
            tick_mob: None,
            tick_selected: 0,
            hotbar_presses: horizon_client::input_queue::InputQueue::new(hand::HOTBAR_PRESSES),
            physical_hotbar_presses: horizon_client::input_queue::HotbarQueue::new(
                hand::PHYSICAL_HOTBAR_PRESSES,
            ),
            hotbar_seq: 0,
            physical_hotbar_stamps: std::array::from_fn(|_| Default::default()),
            mod_hotbar_click: false,
            entity_reach_override: std::cell::Cell::new(None),
            client_targeting: Default::default(),
            crosshair_answer: Default::default(),
            guest_use: None,
            use_failed: false,
            block_use_original: Vec::new(),
            lan_events: Vec::new(),
            lan_songs: Vec::new(),
            lan_cushion_breaks: Vec::new(),
            lan_block_events: Vec::new(),
            lan_entity_events: Vec::new(),
            lan_critical_hits: Vec::new(),
            lan_kinetic_hits: Vec::new(),
            stabbed: HashMap::new(),
            stabbed_projectiles: HashSet::new(),
            stabbed_crystals: HashSet::new(),
            stab_players: Vec::new(),
            player_stabs: Vec::new(),
            known_movement: Vec3::ZERO,
            kinetic_feedback: HashMap::new(),
            lan_global_events: Vec::new(),
            lid_openers: HashMap::new(),
            lan_acting: None,
            acting_abilities: None,
            native_commands: Default::default(),
            lan_building_boxes: Default::default(),
            save_after_guest_turn: Vec::new(),
            lan_guest_swaps: Vec::new(),
            provenance_gone: Vec::new(),
            provenance_finished_guests: Vec::new(),
            lan_outer_ridings: Vec::new(),
            lan_outer_players: Vec::new(),
            lan_interrupted_turns: Vec::new(),
            keep_owner_files: false,
            tick_loop_crashed: false,
            stop_players: None,
            stop_pearls_taken: Default::default(),
            player_state: Default::default(),
            lan_break_pos: None,
            break_collect: None,
            guest_packets: Vec::new(),
            guest_cooldowns: Vec::new(),
            guest_entity_events: Vec::new(),
            guest_equipment_breaks: Vec::new(),
            guest_level_sounds: Vec::new(),
            guest_player_sounds: Vec::new(),
            bound_sounds: Vec::new(),
            lan_acting_name: None,
            lan_acting_uuid: None,
            tnt_refused: None,
            lan_acting_permission: None,
            lan_acting_spawn_protection: None,
            lan_acting_entity: None,
            guest_view_host: None,
            lan_acting_fake: false,
            lan_acting_virtual_operator: false,
            lan_dig_events_held: false,
            fake_action: Default::default(),
            chat_capture: None,
            admin_feedback: Vec::new(),
            console_broadcast: None,
            rcon_source: false,
            server_lists: None,
            permission_service: Default::default(),
            permission_query_state: Default::default(),
            node_answers: Default::default(),
            node_hidden: Default::default(),
            world_tables: None,
            server_loot: Default::default(),
            server_items: None,
            server_motion: None,
            cmds: Default::default(),
            reload_resources: Default::default(),
            ui: chat::UiState::new(),
            combat: Default::default(),
            guest_combat: Default::default(),
            mount: Default::default(),
            stats: Default::default(),
            score: Default::default(),
            fns: Default::default(),
            bosses: Default::default(),
            boss_overlay: Default::default(),
            exec: Default::default(),
            rand_sequences: Default::default(),
            brushing: Default::default(),
            border: Default::default(),
            border_renderer: Default::default(),
            border_section: None,
            border_state: Default::default(),
            tab_list: Default::default(),
            subtitles: Default::default(),
            adv: Default::default(),
            restore_player_state: true,
            stats_ui: Default::default(),
            adv_ui: Default::default(),
            links_ui: Default::default(),
            disconnect_details: None,
            camera_type: Default::default(),
            requested_camera_type: Default::default(),
            fangs: Default::default(),
            player_model: None,
            players_posed: false,
        };
        game.reset_entity_residency();
        Ok(game)
    }
}

/// `key.hotbar.1` to `key.hotbar.9` in a menu.
const HOTBAR_DIGITS: [KeyCode; 9] = [
    KeyCode::Digit1,
    KeyCode::Digit2,
    KeyCode::Digit3,
    KeyCode::Digit4,
    KeyCode::Digit5,
    KeyCode::Digit6,
    KeyCode::Digit7,
    KeyCode::Digit8,
    KeyCode::Digit9,
];
/// The other keys `InputConstants.Key.getNumericKeyValue` gives a digit.
const NUMERIC_KEYS: [KeyCode; 11] = [
    KeyCode::Digit0,
    KeyCode::Numpad0,
    KeyCode::Numpad1,
    KeyCode::Numpad2,
    KeyCode::Numpad3,
    KeyCode::Numpad4,
    KeyCode::Numpad5,
    KeyCode::Numpad6,
    KeyCode::Numpad7,
    KeyCode::Numpad8,
    KeyCode::Numpad9,
];

/// A title-shaped frame: black clear and panorama, only the HUD is drawn.
/// The window's `HWND`, for the boot screen's GDI paint (`horizon_threads`):
/// the raw handle read is safe, the paint is not.
#[cfg(target_os = "windows")]
fn hwnd(window: &Window) -> Option<isize> {
    use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    match window.window_handle() {
        Ok(raw) => match raw.as_raw() {
            RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
            _ => None,
        },
        Err(_) => None,
    }
}

pub use launch_api::{UsageError, exit_code};

pub(crate) fn run_with(
    options: Options,
    native: horizon_mod_package::runtime::Runtime,
    packages: horizon_mod_package::selection::StartupPackages,
) -> Result<()> {
    let mut options = Options::read(options)?;
    options.mods.native = Arc::new(native);
    options.mods.startup_packages = Some(Arc::new(packages));
    // `convert --server` takes the dedicated server's mod side but runs no server: no EULA or
    // server.properties step.
    if options.execution_role == execution_role::ExecutionRole::DedicatedServer
        && options.convert.is_none()
        && !dedicated::preflight(&mut options)?
    {
        return Ok(());
    }
    native_hooks::install_block_contact_hooks();
    // Before any worker starts: on Linux they go behind the server thread
    // and the render thread.
    horizon_threads::put_helpers_behind();
    if options.execution_role.is_client() {
        // The render thread, like the server thread, ahead of the workers on
        // macOS and Windows. While terrain loads, the workers
        // (horizon_threads::jobs) and other programs outnumber the cores, and a frame that gave its core up (in a GPU submit) waited
        // 10 to 200 ms to get one back.
        horizon_threads::favour_current();
        // A frame's long loops share the tick's helper threads (`horizon_client::par::extend_frame`).
        horizon_client::parallel::hand_to_frames();
    }
    // A dedicated server too: vanilla's "Server Shutdown Thread" (`DedicatedServer.initServer`'s
    // shutdown hook) halts the server and saves its players and levels on SIGTERM, SIGINT or SIGHUP.
    // Neither `convert` nor `--warm-cache` runs the event loop that consumes stop
    // requests. Keep the default signal handling for both one-shot commands.
    if (options.execution_role.is_client()
        || options.execution_role == execution_role::ExecutionRole::DedicatedServer)
        && !options.prepare_caches
        && options.convert.is_none()
    {
        horizon_threads::catch_stop_signals();
    }
    let started = Instant::now();
    // A dedicated server times its spans always, so its slow ring holds the steps of a lag spike (microseconds a tick).
    // Wall times only: reading each span's CPU time costs a syscall, and a report asks for it itself.
    let ring_only = options.spikes.is_none()
        && options.execution_role == execution_role::ExecutionRole::DedicatedServer;
    if ring_only {
        options.spikes = Some(dedicated::SLOW_TICK_MS);
    }
    tick_profile::want_spans(
        tick_profile::SPANS_SPIKES,
        options.spikes.is_some() && !ring_only,
    );
    tick_profile::want_spans(tick_profile::SPANS_RING, ring_only);
    // A player who allows performance statistics also says what their slow frames spent their
    // time in: this thread, which draws the frames, times its steps (wall time only).
    if options.execution_role.is_client()
        && horizon_telemetry::Consent::load(&horizon_client::logging::game_home())
            .allows(horizon_telemetry::Kind::Perf)
    {
        horizon_client::spans::record_here(true);
    }
    let vanilla_root = options.resources.clone();
    // Saves from before 1.13 upgrade with vanilla's tables, prepared from the player's jar.
    horizon_world::datafix::set_resources(
        &std::path::absolute(&vanilla_root).unwrap_or_else(|_| vanilla_root.clone()),
    );
    if let Some(error) = missing_resources(&vanilla_root, horizon_hooks::engine::get_the_game()) {
        // The game build started by hand (the release's zip), not by the
        // launcher: a window says where to get it. Scripts and servers get
        // the error.
        if !options.offscreen && !synchronous_startup(&options) {
            log::error!("Horizon: {error}");
            let settings = Settings::load(&Game::options_path());
            return no_resources::show(&vanilla_root, &settings);
        }
        return Err(error.into());
    }
    // A window's start takes the last one's graphics device loss into its settings
    // (`gfx::safe_start`); held in memory too, for a hold its settings file didn't keep.
    let marker_dir = Game::options_path()
        .parent()
        .filter(|_| options.convert.is_none() && owns_device_loss_marker(&options))
        .map(std::path::Path::to_path_buf);
    if let Some(dir) = &marker_dir {
        horizon_client::gfx::safe_start::arm_watchdog_dir(dir);
    }
    let watchdog_api = marker_dir
        .as_deref()
        .and_then(|dir| horizon_client::gfx::safe_start::take_watchdog(dir, std::env::consts::OS));
    let mut early_settings = Settings::load(&Game::options_path());
    if let Some(api) = watchdog_api {
        early_settings.horizon.watchdog_api = Some(api);
        early_settings.horizon.watchdog_driver = None;
    }
    if let Some(dir) = &marker_dir {
        graphics_api::try_chosen(dir, &mut early_settings);
        early_settings.device_loss_proof =
            horizon_client::gfx::safe_start::take(dir, &mut early_settings.horizon);
    }
    let disabled = early_settings.mods.effective_disabled(&options.mods.native);
    options.mods.capture_code_switches(&disabled);
    options
        .mods
        .select(&std::env::current_dir()?, &early_settings.mods.enabled);
    let mod_phase = mod_api::__private::PhaseOwner::new(mod_api::__private::ModPhase::Packages);
    horizon_client::spans::startup::tick("mods.packages");
    api_values::install_packages(options.mods.native.packages(), &options.mods.selected)?;
    horizon_client::spans::startup::tick("mods.registration_data");
    mods::install_registration_data(&vanilla_root)?;
    horizon_engine_slots::seal().expect("engine registration seals once at startup");
    mod_phase.advance(mod_api::__private::ModPhase::Registration)?;
    horizon_client::spans::startup::tick("mods.parts");
    crate::game::part_admission::admit_parts(mod_api::__private::mods())?;
    // The structure types those mods registered, handed to the engine before
    // any world opens, as its StructureRegistry reads them.
    if horizon_world::worldgen::structure::mod_types::install_mod_structure_types(
        native_structure_types::installed_structure_types(),
    )
    .is_err()
    {
        log::warn!("Mod structure types already installed; keeping the first table");
    }
    native_structure_types::install_candidate_selectors();
    native_structure_placement_types::install();
    // The levels they registered, below the data packs of every world opened.
    if horizon_world::worldgen::overrides::install_mod_dimensions(
        native_dimensions::installed_dimensions(),
    )
    .is_err()
    {
        log::warn!("Mod dimensions already installed; keeping the first table");
    }
    // Their chunk generators, biome sources, density functions, feature types,
    // and custom holder-set kinds, which data packs name.
    native_chunk_generator::install();
    native_biome_source::install();
    native_density_function::install();
    native_feature_types::install();
    native_placement_modifier_types::install();
    native_holder_set_kinds::install();
    native_serverbound_packets::warn_unknown_packet_ids();
    horizon_client::spans::startup::tick("mods.components");
    mods::register_components(&vanilla_root)?;
    mods::register_standalone_models(options.execution_role);
    mods::register_layer_definitions(options.execution_role, &vanilla_root);
    mods::register_debug_entries(options.execution_role);
    mods::register_gui_layers(options.execution_role);
    mods::register_map_decoration_types();
    mods::register_range_select_item_model_properties(options.execution_role);
    mods::register_select_item_model_properties(options.execution_role);
    horizon_client::spans::startup::tick("mods.resource_sources");
    mods::register_resource_sources(options.execution_role);
    mods::register_enchantment_damage_effects();
    mods::register_client_presentations(options.execution_role);
    mods::register_meshing(options.execution_role);
    mods::register_particles(options.execution_role);
    horizon_client::spans::startup::tick("mods.freeze");
    mods::freeze_declarations()?;
    mod_phase.advance(mod_api::__private::ModPhase::Setup)?;
    if let Some(convert) = options.convert.as_ref() {
        return world_convert::run(&vanilla_root, &options, convert);
    }
    // Only the caches: before the start's own marks in options.txt, so the player's first
    // launch still is one.
    if options.prepare_caches {
        let cache_dir = std::env::current_dir()?.join(".horizon-cache");
        horizon_client::lan::recipe_snapshot::set_cache_dir(cache_dir.clone());
        Behaviours::set_cache_dir(cache_dir);
        let settings = Settings::load(&Game::options_path());
        return resource_load::prepare_caches(&options, &settings, vanilla_root, started);
    }
    // Minecraft.<init>: read the last start's flag, then mark this one as not
    // finished until onGameLoadFinished. A dedicated server has no options.txt.
    if options.execution_role.is_client() {
        if !Game::options_path().exists() {
            FIRST_LAUNCH.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if unclean_start_recovery(&mut early_settings) {
            log::warn!(
                "Detected unexpected shutdown during last game startup: resetting fullscreen mode and MSAA"
            );
        }
        early_settings.file.set(
            "startedCleanly",
            horizon_client::options_file::V::Bool(false),
        );
        early_settings.save(&Game::options_path());
    }
    // Minecraft's constructor opens the narrator; a server has none.
    if options.execution_role.is_client() && options.agent_session.is_none() {
        narrator::start(&early_settings);
    }
    // Someone is playing: the anonymous ping behind the launcher's "N playing now", and the
    // official server in their list (servers.dat in the game folder, the working directory). Not
    // for a server, a benchmark, a run that quits by itself, a harness's fixture or a run that
    // horizon-ctl drives: those start in a source checkout and wrote the list there.
    if !options.offscreen && !synchronous_startup(&options) {
        let version = horizon_client::telemetry::version();
        let game_dir = horizon_client::logging::player_dir();
        horizon_hooks::engine::started(&horizon_hooks::Started::new(&version, &game_dir));
    }
    // A game window's hooks (Discord's presence): never for a server.
    activity::client_started(&options);
    // Snapshots of derived tables live in the game folder, never beside the
    // shared resources.
    let cache_dir = std::env::current_dir()?.join(".horizon-cache");
    horizon_client::lan::recipe_snapshot::set_cache_dir(cache_dir.clone());
    horizon_client::hud::decode_cache::set_cache_dir(&cache_dir);
    Behaviours::set_cache_dir(cache_dir);
    if !synchronous_startup(&options) {
        return run_loading(options, early_settings, vanilla_root, None, started);
    }
    let mut pack_error = None;
    let selected_root = packs::startup_root(
        &vanilla_root,
        &early_settings.resource_packs,
        &[],
        &options.mods,
    )
    .or_else(|e| {
        log::warn!("Horizon: resource packs not applied: {e}");
        pack_error = Some(e.to_string());
        mods::content_root(&vanilla_root, &options.mods)
    })?;
    let world = launch_world(&options);
    if options.execution_role.is_dedicated_server()
        && let Some(dir) = world.as_deref()
    {
        dedicated::preload_provenance(std::path::Path::new(dir));
    }
    let prepared = selected_root.prepared().to_path_buf();
    let mut loaded = resource_load::load_resources_with_source(
        selected_root,
        Some(&options.mods),
        pack_finders::data_packs(&options.mods),
        world.as_deref(),
        &vanilla_root,
        &early_settings,
        started,
        false,
        mods::LoadRole::startup(options.execution_role),
        &Progress::new(),
        &mut |_, _, _| {},
    )
    .map_err(|error| {
        horizon_client::mod_content::discard_if_named(&prepared, &error.to_string())
            .map_or(error, Into::into)
    })?;
    let gui = loaded.gui.ok_or("missing menu bundle")?;
    options.resources = loaded.root.clone();
    let audio = if !options.execution_role.is_client() || options.windowless() {
        Audio::silent(&loaded.pack.source)
    } else {
        Audio::with_device(
            &loaded.pack.source,
            &early_settings.sound_device,
            early_settings.directional_audio(),
        )
    };
    let resources = loaded.resources;
    let game = start_game(
        &resources,
        loaded.pack,
        gui,
        options,
        loaded.pack_error.or(pack_error),
        audio,
        vanilla_root,
        started,
        loaded.rest_loader,
        None,
        None,
        std::mem::take(&mut loaded.client_applies),
        loaded.entity_models,
    )?;
    if game.is_none() {
        // A dedicated server ran and stopped in there, and its game is dropped.
        horizon_client::spans::startup::mark("stop.game_dropped");
    }
    if let Some(mut game) = game {
        // Minecraft.onGameLoadFinished: a start that made it this far is clean.
        if game.options.execution_role.is_client() {
            game.settings.file.set(
                "startedCleanly",
                horizon_client::options_file::V::Bool(true),
            );
            game.settings.save(&Game::options_path());
        }
        run_event_loop(game)?;
    }
    Ok(())
}

/// The right and left arms of a player model layer (`PlayerModel.rightArm`
/// and `leftArm`, with their sleeves).
fn player_arms(
    root: &std::path::Path,
    key: &str,
    document: Option<&horizon_client::mobs::EntityModelDocument>,
) -> [Option<horizon_client::mobs::Part>; 2] {
    let model = match document {
        Some(document) => document.model(key),
        None => horizon_client::mobs::load_model(root, key),
    };
    ["right_arm", "left_arm"].map(|name| {
        model
            .as_ref()
            .and_then(|m| m.children.iter().find(|c| c.name == name).cloned())
    })
}

/// The most `Player.sleepCounter` reaches: 100 asleep, then up to here over the
/// waking fade.
const MAX_SLEEP_TIMER: u32 = 109;

// Player.tick: cap the sleeping fade at 100, then fade out over 10 waking ticks.
fn tick_sleep_timer(timer: u32, sleeping: bool) -> u32 {
    if sleeping {
        (timer + 1).min(100)
    } else if (1..MAX_SLEEP_TIMER).contains(&timer) {
        timer + 1
    } else {
        0
    }
}

/// Where a ray entering `pos` first meets the block's outline boxes, if it
/// does: a hollow block (torch, fence, flower) lets the ray through.
fn outline_stop(
    origin: [f64; 3],
    dir: [f64; 3],
    reach: f64,
    pos: [i32; 3],
    face: [i32; 3],
    boxes: impl FnOnce() -> Vec<[f64; 6]>,
) -> Option<Hit> {
    let (t, face) = interaction_shapes::entry(origin, dir, &boxes(), reach, face)?;
    Some(Hit {
        pos,
        face,
        point: std::array::from_fn(|i| origin[i] + dir[i] * t),
        inside: false,
    })
}
/// `VoxelShape.clip` of a fluid source's shape for a ray that starts in the
/// source's own block `cell`: the face and point it hits, in `pick_fluid`'s
/// `Hit` terms. The shape is `height` tall (`fluid_shape_height`). A start inside the shape
/// (tested 1e-7 of the way along) hits at the start, on the face opposite
/// `Direction.getApproximateNearest(dir)`; from above it, a ray going down
/// enters through the top while still in this block.
fn clip_start_source(
    eye: [f64; 3],
    dir: [f64; 3],
    reach: f64,
    cell: [i32; 3],
    height: f64,
) -> Option<([i32; 3], [f64; 3])> {
    let probe_y = eye[1] + dir[1] * reach * 1.0e-7;
    if probe_y - f64::from(cell[1]) < height {
        // Direction.values() order; the first of equal dot products wins.
        let normals: [[i32; 3]; 6] = [
            [0, -1, 0],
            [0, 1, 0],
            [0, 0, -1],
            [0, 0, 1],
            [-1, 0, 0],
            [1, 0, 0],
        ];
        let mut nearest = normals[2];
        let mut best = f64::NEG_INFINITY;
        for n in normals {
            let dot =
                f64::from(n[0]) * dir[0] + f64::from(n[1]) * dir[1] + f64::from(n[2]) * dir[2];
            if dot > best {
                best = dot;
                nearest = n;
            }
        }
        return Some((nearest.map(|v| -v), eye));
    }
    if dir[1] >= 0.0 {
        return None;
    }
    let t = (f64::from(cell[1]) + height - eye[1]) / dir[1];
    if t > reach {
        return None;
    }
    let point = [
        eye[0] + dir[0] * t,
        eye[1] + dir[1] * t,
        eye[2] + dir[2] * t,
    ];
    (point[0].floor() as i32 == cell[0] && point[2].floor() as i32 == cell[2])
        .then_some(([0, 1, 0], point))
}

fn reset_world_progress(adv: &mut advancements::AdvState, stats: &mut stats::Stats) {
    *adv = Default::default();
    *stats = Default::default();
}

pub(crate) use closest_space::closest_space_nudge;
#[cfg(test)]
use inventory_input::drop_whole_stack;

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

fn write_level_for_role(
    level: &mut Level,
    dir: &std::path::Path,
    role: execution_role::ExecutionRole,
) -> Result<()> {
    if role.writes_singleplayer_player() {
        level.write(dir)
    } else {
        level.write_without_player(dir)
    }
}

/// [`write_level_for_role`] without the final level file write: the build, for the game's
/// metadata writer.
fn build_level_for_role(
    level: &mut Level,
    dir: &std::path::Path,
    role: execution_role::ExecutionRole,
) -> Result<horizon_client::save::LevelDat> {
    if role.writes_singleplayer_player() {
        level.build_dat(dir, true, false, false)
    } else {
        level.build_dat(dir, false, false, false)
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

impl Game<'_> {
    fn presence_status(&self) -> horizon_client::social::PresenceStatus {
        use horizon_client::social::PresenceStatus;
        if self.integrated.is_some() {
            // `getSingleplayerServer().getMultiplayerScope()`: LAN while the world is
            // opened to LAN (a pause-menu Open to LAN or an invite code).
            if self.lan.is_some() {
                PresenceStatus::PlayingHostedServer
            } else {
                PresenceStatus::PlayingOffline
            }
        } else if self.remote.is_some() {
            // `getCurrentServer().isRealm()`: the connection came from Realms.
            if self.last_server.realm {
                PresenceStatus::PlayingRealms
            } else {
                PresenceStatus::PlayingServer
            }
        } else {
            PresenceStatus::Online
        }
    }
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

/// Stack-only GUI metrics computed without allocating a scratch [`HudBatch`].
#[derive(Clone, Copy)]
struct GuiMetrics {
    /// Window extent in the same units as the pointer, not necessarily the framebuffer.
    screen: [u32; 2],
    gui: horizon_client_input::window::GuiSize,
    scale: f32,
    width: f32,
    height: f32,
}

/// The physical pointer and its projection. Keep both through resize and drag; only
/// the existing widget and mod interfaces take single-precision coordinates.
#[derive(Clone, Copy, Default)]
struct GuiPointer {
    physical: Option<winit::dpi::PhysicalPosition<f64>>,
    position: (f64, f64),
}

impl From<(f32, f32)> for GuiPointer {
    fn from((x, y): (f32, f32)) -> Self {
        Self {
            physical: None,
            position: (x.into(), y.into()),
        }
    }
}

impl GuiPointer {
    /// Drawing uses a pixel, truncated toward zero even outside the window.
    fn pixel_i32(self) -> (i32, i32) {
        // Gui.extractRenderState casts each scaled double to int.
        (self.position.0 as i32, self.position.1 as i32)
    }

    fn pixel(self) -> (f32, f32) {
        let (x, y) = self.pixel_i32();
        (x as f32, y as f32)
    }

    /// Keep a point just inside a half-open widget from rounding onto its far edge.
    fn input(self) -> (f32, f32) {
        let narrow = |v: f64| {
            let f = v as f32;
            if f.fract() == 0.0 && f64::from(f) > v {
                f.next_down()
            } else {
                f
            }
        };
        (narrow(self.position.0), narrow(self.position.1))
    }
}

impl GuiMetrics {
    /// `MouseHandler.getScaledXPos` / `getScaledYPos`. winit reports physical positions,
    /// so use the physical window extent too: no second DPI conversion. The GUI size
    /// comes separately from the framebuffer, rounded up by `Window.setGuiScale`.
    fn project(self, point: winit::dpi::PhysicalPosition<f64>) -> GuiPointer {
        use horizon_client_input::window::scaled_pos;
        let [w, h] = self.gui.size;
        let [sw, sh] = self.screen;
        GuiPointer {
            physical: Some(point),
            position: (
                scaled_pos(point.x, w as i32, sw as i32),
                scaled_pos(point.y, h as i32, sh as i32),
            ),
        }
    }

    /// Scale the movement itself, even when both ends round to the same widget point.
    fn drag_delta(self, previous: GuiPointer, current: GuiPointer) -> [f32; 2] {
        // MouseHandler.handleAccumulatedMovement projects the delta before dispatch.
        let (dx, dy) = match (previous.physical, current.physical) {
            (Some(from), Some(to)) => self.project((to.x - from.x, to.y - from.y).into()).position,
            _ => (
                current.position.0 - previous.position.0,
                current.position.1 - previous.position.1,
            ),
        };
        [dx as f32, dy as f32]
    }

    /// Controller and control-socket points already name GUI pixels. Send the inverse
    /// through winit, keeping an exact edge on that edge's inclusive side after division.
    fn window_position(self, (x, y): (f32, f32)) -> winit::dpi::PhysicalPosition<f64> {
        use horizon_client_input::window::scaled_pos;
        let axis = |v: f32, i: usize| {
            let gui = self.gui.size[i] as i32;
            let screen = self.screen[i] as i32;
            let pos = scaled_pos(f64::from(v), screen, gui);
            if scaled_pos(pos, gui, screen) < f64::from(v) {
                pos.next_up()
            } else {
                pos
            }
        };
        winit::dpi::PhysicalPosition::new(axis(x, 0), axis(y, 1))
    }
}

#[cfg(test)]
mod gui_pointer_tests {
    use super::*;
    use horizon_client_render::hud::GuiScale;
    use winit::dpi::PhysicalPosition;

    #[test]
    fn odd_window_projects_the_whole_gui_and_keeps_fractional_input() {
        let metrics = Game::gui_metrics(
            [1282, 721],
            GuiScale {
                requested: 3,
                unicode: false,
            },
        );
        let at = |x, y| metrics.project(PhysicalPosition::new(x, y));
        let inside = at(940.0, 350.0);
        assert_eq!(inside.position, (402320.0 / 1282.0, 84350.0 / 721.0));
        assert_eq!(inside.pixel(), (313.0, 116.0));
        assert_ne!(inside.input(), inside.pixel());
        let hovered = |p| horizon_client::ui::hovered(p, 114.0, 108.0, 200.0, 20.0);
        assert!(hovered(inside.pixel()));
        assert!(!hovered(at(941.0, 350.0).pixel()));
        assert!(!hovered(at(941.0, 350.0).input()));
        assert_eq!(at(1282.0, 721.0).pixel(), (428.0, 241.0));
        assert_eq!(at(-1.0, -4.0).pixel(), (0.0, -1.0));
        let almost = at(314.0 * 1282.0 / 428.0 - 1e-8, 350.0);
        assert!(hovered(almost.pixel()));
        assert!(hovered(almost.input()));
        let from = at(940.0, 350.0);
        let to = at(940.0 + 1.0 / 65536.0, 350.0);
        assert_eq!(
            metrics.drag_delta(from, to),
            [428.0 / 1282.0 / 65536.0, 0.0]
        );
        let edge = metrics.project(metrics.window_position((314.0, 108.5)));
        assert_eq!(edge.input(), (314.0, 108.5));
        assert!(!hovered(edge.pixel()));
    }

    #[test]
    fn hidpi_window_and_framebuffer_use_their_own_units() {
        let mut metrics = Game::gui_metrics(
            [2564, 1442],
            GuiScale {
                requested: 3,
                unicode: false,
            },
        );
        let physical = metrics.project(PhysicalPosition::new(1282.0, 721.0));
        assert_eq!(physical.position, (427.5, 240.5));
        metrics.screen = [1282, 721];
        let logical = metrics.project(PhysicalPosition::new(641.0, 360.5));
        assert_eq!(logical.position, physical.position);
    }
}

#[cfg(test)]
mod hud_vertex_tests {
    use bytemuck::Zeroable;
    use horizon_client::hud::{HudBatch, HudVertex};
    use horizon_client_render::hud::GuiScale;

    #[test]
    fn the_hud_vertex_room_is_reused() {
        let mut batch = HudBatch::scratch([854, 480]);
        batch.vertices.resize(1000, HudVertex::zeroed());
        let capacity = batch.vertices.capacity();
        batch.reset(
            [854, 480],
            GuiScale {
                requested: 0,
                unicode: false,
            },
        );
        assert!(batch.vertices.is_empty());
        assert!(batch.vertices.capacity() >= capacity);
    }
}

static FIRST_LAUNCH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(super) fn take_first_launch() -> bool {
    FIRST_LAUNCH.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// Resolve `(miss_time, use_delay, right_click_delay)` from a `client_click_input`
/// replacement, keeping `use_delay` and `right_click_delay` synchronized
/// (`use_delay` takes precedence if both differ from `vanilla`).
pub(crate) fn resolve_click_delays(
    vanilla: mod_api::ClickInput,
    adjusted: mod_api::ClickInput,
) -> (i32, u32, i32) {
    let effective_use_delay = if adjusted.use_delay != vanilla.use_delay {
        adjusted.use_delay
    } else if adjusted.right_click_delay != vanilla.right_click_delay {
        u32::try_from(adjusted.right_click_delay.max(0)).unwrap_or(u32::MAX)
    } else {
        adjusted.use_delay
    };
    let right_click_delay = i32::try_from(effective_use_delay).unwrap_or(i32::MAX);
    (adjusted.miss_time, effective_use_delay, right_click_delay)
}

#[cfg(test)]
mod click_delay_tests {
    use super::resolve_click_delays;

    fn base_input() -> mod_api::ClickInput {
        mod_api::ClickInput {
            miss_time: 0,
            right_click_delay: 4,
            use_delay: 4,
            attack_clicks: 0,
            use_clicks: 0,
            attack_down: false,
            use_down: false,
        }
    }

    #[test]
    fn resolve_click_delays_syncs_right_click_delay_and_use_delay() {
        let vanilla = base_input();

        // Mod changes only `right_click_delay` -> syncs into `use_delay` (clamping negatives).
        let only_rcd = mod_api::ClickInput {
            miss_time: 7,
            right_click_delay: 1,
            ..vanilla
        };
        assert_eq!(resolve_click_delays(vanilla, only_rcd), (7, 1, 1));

        let negative_rcd = mod_api::ClickInput {
            right_click_delay: -3,
            ..vanilla
        };
        assert_eq!(resolve_click_delays(vanilla, negative_rcd), (0, 0, 0));

        // Mod changes only `use_delay` -> syncs into `right_click_delay` (saturating to i32::MAX).
        let only_ud = mod_api::ClickInput {
            use_delay: 2,
            ..vanilla
        };
        assert_eq!(resolve_click_delays(vanilla, only_ud), (0, 2, 2));

        let huge_ud = mod_api::ClickInput {
            use_delay: u32::MAX,
            ..vanilla
        };
        assert_eq!(
            resolve_click_delays(vanilla, huge_ud),
            (0, u32::MAX, i32::MAX)
        );

        // When both change, `use_delay` takes precedence.
        let both = mod_api::ClickInput {
            right_click_delay: 9,
            use_delay: 0,
            ..vanilla
        };
        assert_eq!(resolve_click_delays(vanilla, both), (0, 0, 0));
    }
}

fn block_entity_off_screen(reach: &[u8], state: u32) -> bool {
    reach
        .get(state as usize)
        .is_some_and(|flags| flags & 1 != 0)
}

/// For each block state, whether its block entity draws off screen (1: beacons, end gateways,
/// structure and test instance blocks, `BlockEntityRenderer.shouldRenderOffScreen`) and far
/// (2: end gateways), by its name. Worked out once for these facts and reused while they live.
fn block_entity_reach(resources: &Resources) -> Arc<[u8]> {
    resources
        .block_entity_reach
        .get_or_init(|| {
            resources
                .facts()
                .states
                .iter()
                .map(|state| match &*state.name {
                    "minecraft:end_gateway" => 3,
                    "minecraft:beacon"
                    | "minecraft:structure_block"
                    | "minecraft:test_instance_block" => 1,
                    _ => 0,
                })
                .collect()
        })
        .clone()
}

const REPEATED_DEVICE_LOSS: &str = "the graphics device was lost again after recovery";

/// Retry the current API on the first loss. If the replacement loses it again
/// within a minute, let Linux Auto try the next API once, as at startup.
fn alternate_after_loss(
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
const DEVICE_RECOVERY_RETRY_DELAYS: [Duration; 4] = [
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
fn recover_renderer_with_retry<T, E, F, S, A>(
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

#[cfg(test)]
mod device_recovery_tests {
    use super::{DEVICE_RECOVERY_RETRY_DELAYS, alternate_after_loss, recover_renderer_with_retry};
    use horizon_client::graphics::GraphicsApi;
    use std::time::{Duration, Instant};

    #[test]
    fn linux_auto_tries_opengl_once_after_losing_vulkan_again() {
        use GraphicsApi::{OpenGl, Vulkan};
        let start = Instant::now();
        let again = start + Duration::from_secs(3);
        let (mut last, mut retried) = (None, None);
        let mut lose =
            |at, api| alternate_after_loss(&mut last, &mut retried, at, Some(api), true, "linux");
        assert_eq!(lose(start, Vulkan).unwrap(), None);
        assert_eq!(lose(again, Vulkan).unwrap(), Some(OpenGl));
        assert!(lose(again, OpenGl).is_err());
        assert_eq!(lose(again + Duration::from_secs(60), Vulkan).unwrap(), None);

        for (first, auto, os) in [
            (Some(Vulkan), false, "linux"),
            (Some(Vulkan), true, "windows"),
            (Some(OpenGl), true, "linux"),
            (None, true, "linux"),
        ] {
            let (mut last, mut retried) = (None, None);
            let mut lose =
                |at, api| alternate_after_loss(&mut last, &mut retried, at, api, auto, os);
            lose(start, first).unwrap();
            assert!(lose(again, Some(Vulkan)).is_err());
        }
    }

    #[test]
    fn preferred_backend_succeeds_on_retry_without_fallback() {
        let mut calls = Vec::new();
        let mut sleeps = Vec::new();
        let result = recover_renderer_with_retry(
            Some(GraphicsApi::Vulkan),
            GraphicsApi::Auto,
            &DEVICE_RECOVERY_RETRY_DELAYS,
            |d| sleeps.push(d),
            |&(api, _)| Some(api),
            |api| {
                calls.push(api);
                if calls.len() < 3 {
                    Err("driver resetting")
                } else {
                    Ok((GraphicsApi::Vulkan, "vulkan-recovered"))
                }
            },
        );
        assert_eq!(result, Ok((GraphicsApi::Vulkan, "vulkan-recovered")));
        assert_eq!(
            calls,
            vec![
                GraphicsApi::Vulkan,
                GraphicsApi::Vulkan,
                GraphicsApi::Vulkan
            ]
        );
        assert_eq!(sleeps, DEVICE_RECOVERY_RETRY_DELAYS[..2]);
    }

    #[test]
    fn preferred_backend_retries_when_search_returns_another_backend() {
        let mut calls = Vec::new();
        let mut sleeps = Vec::new();
        let result = recover_renderer_with_retry(
            Some(GraphicsApi::Vulkan),
            GraphicsApi::Auto,
            &DEVICE_RECOVERY_RETRY_DELAYS,
            |d| sleeps.push(d),
            |&(api, _)| Some(api),
            |api| -> Result<(GraphicsApi, &'static str), &'static str> {
                calls.push(api);
                if calls.len() < 3 {
                    Ok((GraphicsApi::OpenGl, "premature-gl"))
                } else {
                    Ok((GraphicsApi::Vulkan, "vulkan-recovered"))
                }
            },
        );
        assert_eq!(result, Ok((GraphicsApi::Vulkan, "vulkan-recovered")));
        assert_eq!(
            calls,
            vec![
                GraphicsApi::Vulkan,
                GraphicsApi::Vulkan,
                GraphicsApi::Vulkan
            ]
        );
        assert_eq!(sleeps, DEVICE_RECOVERY_RETRY_DELAYS[..2]);
    }

    #[test]
    fn preferred_backend_exhausts_retries_then_falls_back_once() {
        let mut calls = Vec::new();
        let mut sleeps = Vec::new();
        let result = recover_renderer_with_retry(
            Some(GraphicsApi::Vulkan),
            GraphicsApi::Auto,
            &DEVICE_RECOVERY_RETRY_DELAYS,
            |d| sleeps.push(d),
            |&(api, _)| Some(api),
            |api| {
                calls.push(api);
                if api == GraphicsApi::Auto {
                    Ok((GraphicsApi::OpenGl, "auto-fallback"))
                } else {
                    Err("vulkan still gone")
                }
            },
        );
        assert_eq!(result, Ok((GraphicsApi::OpenGl, "auto-fallback")));
        assert_eq!(
            calls,
            vec![
                GraphicsApi::Vulkan,
                GraphicsApi::Vulkan,
                GraphicsApi::Vulkan,
                GraphicsApi::Vulkan,
                GraphicsApi::Vulkan,
                GraphicsApi::Auto,
            ]
        );
        assert_eq!(sleeps, DEVICE_RECOVERY_RETRY_DELAYS);
    }

    #[test]
    fn preferred_matching_fallback_makes_no_extra_call() {
        let mut calls = Vec::new();
        let mut sleeps = Vec::new();
        let result: Result<(GraphicsApi, &'static str), &'static str> = recover_renderer_with_retry(
            Some(GraphicsApi::Dx12),
            GraphicsApi::Dx12,
            &[Duration::from_millis(10), Duration::from_millis(20)],
            |d| sleeps.push(d),
            |&(api, _)| Some(api),
            |api| {
                calls.push(api);
                Err("dx12 failed")
            },
        );
        assert_eq!(result, Err("dx12 failed"));
        assert_eq!(
            calls,
            vec![GraphicsApi::Dx12, GraphicsApi::Dx12, GraphicsApi::Dx12]
        );
        assert_eq!(
            sleeps,
            vec![Duration::from_millis(10), Duration::from_millis(20)]
        );
    }

    #[test]
    fn missing_preferred_retries_fallback_with_backoff() {
        let mut calls = Vec::new();
        let mut sleeps = Vec::new();
        let result = recover_renderer_with_retry(
            None,
            GraphicsApi::Auto,
            &[Duration::from_millis(10), Duration::from_millis(20)],
            |d| sleeps.push(d),
            |&(api, _)| Some(api),
            |api| {
                calls.push(api);
                if calls.len() == 2 {
                    Ok((GraphicsApi::Vulkan, "recovered"))
                } else {
                    Err("not yet")
                }
            },
        );
        assert_eq!(result, Ok((GraphicsApi::Vulkan, "recovered")));
        assert_eq!(calls, vec![GraphicsApi::Auto, GraphicsApi::Auto]);
        assert_eq!(sleeps, vec![Duration::from_millis(10)]);
    }

    #[test]
    fn software_adapter_actual_api_none_does_not_short_circuit_preferred_gpu_retries() {
        let mut calls = Vec::new();
        let mut sleeps = Vec::new();
        let result = recover_renderer_with_retry(
            Some(GraphicsApi::Dx12),
            GraphicsApi::Auto,
            &[Duration::from_millis(10), Duration::from_millis(20)],
            |d| sleeps.push(d),
            |&(actual, _)| actual,
            |api| {
                calls.push(api);
                if api == GraphicsApi::Dx12 && calls.len() == 1 {
                    // Software adapter (e.g. WARP on Dx12) reports None from graphics_api().
                    Ok((None, "warp"))
                } else if api == GraphicsApi::Dx12 && calls.len() == 2 {
                    Ok((Some(GraphicsApi::Dx12), "dx12-gpu"))
                } else {
                    Err("failed")
                }
            },
        );
        assert_eq!(result, Ok((Some(GraphicsApi::Dx12), "dx12-gpu")));
        assert_eq!(calls, vec![GraphicsApi::Dx12, GraphicsApi::Dx12]);
        assert_eq!(sleeps, vec![Duration::from_millis(10)]);
    }
}
