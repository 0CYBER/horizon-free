//! A player's break for native mods (`PlayerRef::destroy_block`): what a vein miner needs to
//! break the blocks around the one its player broke as that player breaks them, taking their
//! drops and experience in `block_drops`.
use super::Game;
use mod_api::PlayerRef;
use std::cell::Cell;

/// How many player breaks may be inside one another on the server thread. A `break_block` or
/// `block_drops` listener may break again as the player, which runs the hooks again, and the
/// block it started from is still there: a listener with no guard of its own would recurse until
/// the stack overflows. At the limit the call is refused (false). A guarded miner nests one
/// level deep, so this is far beyond any use, and each level costs only a few frames of the
/// thread's stack. A Horizon safeguard: NeoForge has none, and there the same listener crashes
/// the server.
const MAX_NESTED_BREAKS: u32 = 8;

thread_local! {
    /// The player breaks now inside one another on this thread.
    static NESTED_BREAKS: Cell<u32> = const { Cell::new(0) };
}

/// One level of [`NESTED_BREAKS`], given back when dropped, a panic unwinding included.
struct NestedBreak;

impl NestedBreak {
    /// A level, or none at [`MAX_NESTED_BREAKS`].
    fn enter() -> Option<Self> {
        NESTED_BREAKS.with(|depth| {
            (depth.get() < MAX_NESTED_BREAKS).then(|| {
                depth.set(depth.get() + 1);
                Self
            })
        })
    }
}

impl Drop for NestedBreak {
    fn drop(&mut self) {
        NESTED_BREAKS.with(|depth| depth.set(depth.get() - 1));
    }
}

impl Game<'_> {
    /// `ServerPlayerGameMode.destroyBlock` at `pos` as `player` breaks it, as FTB Ultimine does
    /// (`PlayersBackendMut::player_destroy_block` says what holds and what is refused). With
    /// `into_inventory`, the drops `block_drops` leaves go to the player's inventory, and what
    /// doesn't fit drops from them as `Inventory.placeItemBackInInventory` drops it. Refused
    /// (false) once [`MAX_NESTED_BREAKS`] breaks are inside one another.
    pub(super) fn player_destroy_block(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
        into_inventory: bool,
    ) -> bool {
        if !self.native_authoritative() || !self.native_player_current(player) {
            return false;
        }
        let Some(_nested) = NestedBreak::enter() else {
            return false;
        };
        let mut broke = false;
        self.native_as_player_handle(player, |game| {
            broke = game.break_as_acting_player(pos, into_inventory);
        });
        broke
    }

    fn acting_player_can_start_break(&self, pos: [i32; 3]) -> bool {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        // A survival player never finishes mining a block with no hardness:
        // their client never sends the break.
        if self.res.behaviours().is_air(state)
            || (!self.creative && self.res.facts().get(state).hardness < 0.0)
        {
            return false;
        }
        // ServerPlayerGameMode.handleBlockBreakAction's `mayInteract`.
        !self
            .lan_acting_spawn_protection
            .is_some_and(|radius| self.spawn_protects(radius, self.dim.id(), pos))
    }

    fn break_as_acting_player(&mut self, pos: [i32; 3], into_inventory: bool) -> bool {
        if !self.world.loaded(pos[0], pos[2]) || !self.acting_player_can_start_break(pos) {
            return false;
        }
        // A break inside another's hook keeps where the outer one's drops go.
        let outer = std::mem::replace(&mut self.break_collect, into_inventory.then(Vec::new));
        let broke = self.player_break_block(pos).unwrap_or_else(|e| {
            log::warn!("a mod's break at {pos:?} failed: {e}");
            false
        });
        let drops = std::mem::replace(&mut self.break_collect, outer).unwrap_or_default();
        for stack in drops {
            self.give_or_drop(stack);
        }
        broke
    }

    /// Whether `player` can be asked a veto question: here, alive, and in the level in place.
    /// `None` for a stale handle. Asked before the nesting limit in both veto queries, so a
    /// dead or other-level player answers `None` at every depth (as `native_as_player_handle`
    /// would refuse them below the limit), not `Some(true)` at it.
    fn veto_ask_player(&self, player: PlayerRef) -> Option<bool> {
        use super::native_server::PlayerRead;
        Some(match self.player_handle_read(player)? {
            PlayerRead::Guest(guest) => !guest.dead && guest.dimension == self.dim.id(),
            PlayerRead::Acting { .. } => !self
                .player
                .as_ref()
                .is_none_or(|p| p.health.health() <= 0.0),
        })
    }

    /// `CommonHooks.fireBlockBreak`, asked where `ServerPlayerGameMode.destroyBlock` asks it:
    /// runs the player's break checks and `break_block` listeners as `player` without removing
    /// the block or wearing the tool. Answers `Some(true)` when refused or canceled, `Some(false)`
    /// when allowed, and `None` for a stale/absent/dead/other-level player, an unloaded block, or
    /// on a client. Shares [`MAX_NESTED_BREAKS`] with `player_destroy_block`.
    pub(super) fn player_break_canceled(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
    ) -> Option<bool> {
        if !self.native_authoritative() || !self.veto_ask_player(player)? {
            return None;
        }
        if !self.world.is_loaded_at(pos[0], pos[1], pos[2]) {
            return None;
        }
        let Some(_nested) = NestedBreak::enter() else {
            return Some(true);
        };
        let mut canceled = None;
        self.native_as_player_handle(player, |game| {
            if !game.acting_player_can_start_break(pos) {
                canceled = Some(true);
                return;
            }
            let allowed = game.break_block_allowed(pos, false).unwrap_or_else(|e| {
                log::warn!("a mod's break check at {pos:?} failed: {e}");
                None
            });
            canceled = Some(allowed.is_none());
        });
        canceled
    }

    /// `EventHooks.onBlockPlace`: posts `entity_place` as a single placement by `player` of
    /// `state` at `pos` against the block at `pos` shifted by `face`'s opposite, without placing
    /// anything or checking any other game placement rule. Answers `Some(true)` when canceled,
    /// `Some(false)` otherwise, and `None` for a stale/absent/dead/other-level player, an unloaded
    /// block, an unknown state, or on a client. Shares [`MAX_NESTED_BREAKS`] with
    /// `player_destroy_block`.
    pub(super) fn player_place_canceled(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
        face: mod_api::BlockFace,
        state: horizon_world::registry::BlockStateId,
    ) -> Option<bool> {
        if !self.native_authoritative() || !self.veto_ask_player(player)? {
            return None;
        }
        self.pack.assets.registry.state(state)?;
        if !self.world.is_loaded_at(pos[0], pos[1], pos[2]) {
            return None;
        }
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        let [dx, dy, dz] = super::native_entity_refs::block_face_direction(face)
            .opposite()
            .normal();
        let against_pos = at.offset(dx, dy, dz);
        if !self
            .world
            .is_loaded_at(against_pos.x, against_pos.y, against_pos.z)
        {
            return None;
        }
        let Some(_nested) = NestedBreak::enter() else {
            return Some(true);
        };
        let mut canceled = None;
        self.native_as_player_handle(player, |game| {
            let against = game
                .world
                .block(against_pos.x, against_pos.y, against_pos.z);
            // Name the placer directly, as the break hooks name the acting player: resolving
            // the id through the resident table loses the host player (entity 0), whose placer
            // would then read as nobody.
            let mut was_canceled = false;
            if mod_api::__private::listened(mod_api::HookId::EntityPlace) {
                game.native_entity_place(
                    Some(player.entity()),
                    at,
                    state,
                    against,
                    mod_api::Placement::Single,
                    &mut was_canceled,
                );
            }
            canceled = Some(was_canceled);
        });
        canceled
    }
}

impl Game<'_> {
    /// `ServerPlayerGameMode.destroyBlock`'s `Level.removeBlock`, then `Block.destroy`: the mods'
    /// `player_destroyed_block` hears the removal once it succeeded, before a creative player's
    /// return and the drops. It is told the block the removal took out, read here, after
    /// `playerWillDestroy` and the mods' `break_block` had their say, together with that block's
    /// block entity data. True when the block was removed. `will_destroy` is the state the
    /// block's own `playerWillDestroy` steps handed on (`Block.playerWillDestroy`'s particles and
    /// `block_destroy` game event carry it).
    pub(in crate::game) fn remove_block_as_player(
        &mut self,
        pos: [i32; 3],
        will_destroy: horizon_world::registry::BlockStateId,
        creative: bool,
        correct_tool: bool,
    ) -> bool {
        let source = self
            .lan_acting_uuid
            .map(horizon_world::level::LevelEventPlayer);
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let block_entity = self.removed_block_entity_data(pos, state);
        let removed = self.with_level(|b, level, ticks| {
            b.player_destroy_block_as(
                level,
                ticks,
                horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]),
                will_destroy,
                creative,
                correct_tool,
                source,
            )
        });
        if removed {
            self.native_player_destroyed_block(pos, state, block_entity);
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::*;
    use horizon_client::{command::args::GameMode, items::ItemStack, motion::PlayerMotion};
    use horizon_core::geometry::Vec3;

    /// A server's game with its own player in survival standing at the
    /// origin chunk, holding `held`: their handle.
    fn with_player(game: &mut Game<'_>, held: ItemStack) -> PlayerRef {
        // The shared fixture does not open a server or register a ticking chunk.
        game.options.dedicated = Some(Vec::new());
        let _ = game
            .block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0));
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(4.5, 64.0, 4.5)).unwrap());
        game.lan_acting_uuid = Some(123);
        // The host acts, whose entity the hooks name as 0 while no guest acts.
        game.lan_acting_entity = Some(0);
        game.lan_acting_name = Some("Breaker".into());
        game.lan_acting_permission = Some(0);
        game.set_mode(GameMode::Survival);
        game.inventory[game.selected] = Some(held);
        game.native_acting_player().unwrap()
    }
    fn place(game: &mut Game<'_>, pos: [i32; 3], block: &str) {
        let state = game.pack.assets.registry.default_state(block).unwrap();
        game.world.set(pos[0], pos[1], pos[2], state).unwrap();
    }
    fn block(game: &Game<'_>, pos: [i32; 3]) -> String {
        let state = game.world.block(pos[0], pos[1], pos[2]);
        game.res.facts().get(state).name.to_string()
    }
    fn carried(game: &Game<'_>, item: &str) -> u32 {
        let held = game.inventory.iter().flatten();
        held.filter(|s| &*s.item == item).map(|s| s.count).sum()
    }
    fn popped(game: &Game<'_>, item: &str) -> bool {
        game.dropped.iter().any(|e| &*e.stack.item == item)
    }

    /// Stone broken with a diamond pickaxe drops cobblestone, wears the
    /// pickaxe by one and counts as mined (`Block.playerDestroy`,
    /// `ItemStack.mineBlock`), as a player's own break does.
    #[test]
    #[ignore = "daily"]
    fn a_mod_breaks_stone_as_the_player_with_their_pickaxe() {
        with_game(|game| {
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            let player = with_player(game, ItemStack::new("minecraft:diamond_pickaxe", 1));
            let pos = [6, 64, 4];
            place(game, pos, "minecraft:stone");
            assert!(game.player_destroy_block(player, pos, false));
            assert_eq!(block(game, pos), "minecraft:air");
            assert!(popped(game, "minecraft:cobblestone"));
            assert_eq!(game.held().unwrap().damage, 1);
            assert_eq!(game.stats.get("mined", "minecraft:stone"), 1);
        });
    }

    /// Into the inventory: silk touch keeps the stone whole, and a diamond
    /// ore gives its diamond and still its experience (3 to 7 points).
    #[test]
    #[ignore = "daily"]
    fn drops_go_into_the_inventory_rolled_for_the_tools_enchantments() {
        with_game(|game| {
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            let mut silk = ItemStack::new("minecraft:diamond_pickaxe", 1);
            silk.enchant("minecraft:silk_touch", 1);
            let player = with_player(game, silk);
            let (stone, ore) = ([6, 64, 4], [7, 64, 4]);
            place(game, stone, "minecraft:stone");
            assert!(game.player_destroy_block(player, stone, true));
            assert_eq!(carried(game, "minecraft:stone"), 1);
            assert!(!popped(game, "minecraft:stone"));

            game.inventory[game.selected] = Some(ItemStack::new("minecraft:diamond_pickaxe", 1));
            place(game, ore, "minecraft:diamond_ore");
            assert!(game.player_destroy_block(player, ore, true));
            assert_eq!(carried(game, "minecraft:diamond"), 1);
            assert!(!game.orbs.is_empty(), "the ore's experience");
        });
    }

    /// The player's own checks hold: an adventure player whose tool has no
    /// `can_break`, a survival player at bedrock, air, and someone who isn't
    /// playing break nothing.
    #[test]
    #[ignore = "daily"]
    fn the_players_checks_hold() {
        with_game(|game| {
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            let player = with_player(game, ItemStack::new("minecraft:diamond_pickaxe", 1));
            let (stone, bedrock, air) = ([6, 64, 4], [7, 64, 4], [8, 64, 4]);
            place(game, stone, "minecraft:stone");
            place(game, bedrock, "minecraft:bedrock");
            assert!(!game.player_destroy_block(player, bedrock, false));
            assert_eq!(block(game, bedrock), "minecraft:bedrock");
            assert!(!game.player_destroy_block(player, air, false));
            let epoch = game.native_lifecycle.epoch().unwrap();
            let stranger =
                mod_api::__private::game::player_ref(mod_api::EntityRef::new(epoch, 21), 124);
            assert!(!game.player_destroy_block(stranger, stone, false));
            game.set_mode(GameMode::Adventure);
            assert!(!game.player_destroy_block(player, stone, false));
            assert_eq!(block(game, stone), "minecraft:stone");
            assert_eq!(game.held().unwrap().damage, 0, "nothing wore the pickaxe");
        });
    }

    /// A vein miner as the issue's contract builds one: the player's break of the vein's
    /// origin starts it, the mod breaks every block of the vein as the player (the origin
    /// too, then cancels the outer break), takes each break's drops and experience in
    /// `block_drops`, and sets them down at the origin merged within stack sizes.
    struct VeinMiner {
        vein: Vec<[i32; 3]>,
        busy: std::sync::atomic::AtomicBool,
        kept: std::sync::Mutex<(Vec<mod_api::ItemStack>, u32)>,
    }

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for VeinMiner {
        fn break_block(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::BreakBlockEvent<'_>,
        ) -> mod_api::Flow {
            use std::sync::atomic::Ordering;
            let origin = self.vein[0];
            if event.pos != origin || self.busy.swap(true, Ordering::Relaxed) {
                return mod_api::Flow::Continue;
            }
            let player = host.players().acting_player().expect("the breaker acts");
            for &pos in &self.vein {
                player.destroy_block(host, pos, false);
            }
            self.busy.store(false, Ordering::Relaxed);
            let (stacks, experience) = std::mem::take(&mut *self.kept.lock().unwrap());
            let mut merged: Vec<mod_api::ItemStack> = Vec::new();
            for stack in stacks {
                let max = host.max_stack_size(stack.item()).unwrap_or(64);
                let mut rest = stack.count();
                for into in merged.iter_mut().filter(|m| m.is_stackable_with(&stack)) {
                    let room = max.saturating_sub(into.count()).min(rest);
                    into.grow(room).unwrap();
                    rest -= room;
                }
                if rest > 0 {
                    let mut left = stack.clone();
                    left.set_count(rest).unwrap();
                    merged.push(left);
                }
            }
            let level = player.level(host).expect("the player's level");
            for stack in merged {
                level.pop_resource(host, origin, stack).unwrap();
            }
            let [x, y, z] = origin.map(|v| f64::from(v) + 0.5);
            level.award_experience(host, x, y, z, experience);
            mod_api::Flow::Cancel
        }
        fn block_drops(
            &self,
            _: &dyn mod_api::LevelHost,
            event: &mut mod_api::BlockDropsEvent<'_>,
        ) -> mod_api::Flow {
            let pos = [event.pos.x, event.pos.y, event.pos.z];
            if self.busy.load(std::sync::atomic::Ordering::Relaxed)
                && event.breaker == Some(123)
                && self.vein.contains(&pos)
            {
                let mut kept = self.kept.lock().unwrap();
                kept.0.extend(event.drops.drain(..).map(|drop| drop.stack));
                kept.1 += std::mem::take(&mut event.experience);
            }
            mod_api::Flow::Continue
        }
    }

    /// The issue's acceptance (arismoko/horizon#2953): a vein miner breaks N blocks as the player and gathers
    /// their drops, merged within stack sizes, and their experience at the origin, with no
    /// drop or orb anywhere else. The pickaxe wears once per block, as the player's own breaks.
    #[test]
    #[ignore = "daily"]
    fn a_vein_miner_sets_a_veins_drops_and_experience_down_at_the_origin() {
        // Five diamond ores in a row, then sixty-six stone: more cobblestone than one stack.
        let mut vein: Vec<[i32; 3]> = (0..5).map(|i| [2 + i, 64, 2]).collect();
        vein.extend((0..66).map(|i| [i % 11 + 2, 65 + i / 11, 2]));
        let ores = 5;
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "vein",
            Box::new(VeinMiner {
                vein: vein.clone(),
                busy: false.into(),
                kept: Default::default(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                game.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
                );
                with_player(game, ItemStack::new("minecraft:diamond_pickaxe", 1));
                for (i, &pos) in vein.iter().enumerate() {
                    let block = if i < ores {
                        "minecraft:diamond_ore"
                    } else {
                        "minecraft:stone"
                    };
                    place(game, pos, block);
                }
                let origin = vein[0];
                // The player's own break of the origin: the mod broke it, and the vein.
                assert!(!game.player_break_block(origin).unwrap());
                assert!(vein.iter().all(|&pos| block(game, pos) == "minecraft:air"));
                assert_eq!(game.held().unwrap().damage, vein.len() as u32);
                assert_eq!(game.stats.get("mined", "minecraft:stone"), 66);

                let near = |at: [f64; 3], by: f64| {
                    (0..3).all(|i| (at[i] - (f64::from(origin[i]) + 0.5)).abs() <= by)
                };
                let mut stacks: Vec<(String, u32)> = Vec::new();
                for item in game.dropped.iter() {
                    let at = [item.position.x, item.position.y, item.position.z];
                    assert!(near(at, 0.5), "every drop pops at the origin: {at:?}");
                    stacks.push((item.stack.item.to_string(), item.stack.count));
                }
                stacks.sort();
                assert_eq!(
                    stacks,
                    [
                        ("minecraft:cobblestone".to_owned(), 2),
                        ("minecraft:cobblestone".to_owned(), 64),
                        ("minecraft:diamond".to_owned(), ores as u32),
                    ]
                );
                // Each diamond ore gives 3 to 7 points, all of them awarded at the origin.
                let points: u32 = game.orbs.iter().map(|o| o.points()).sum();
                assert!(
                    (3 * ores as u32..=7 * ores as u32).contains(&points),
                    "{points}"
                );
                assert!(game.orbs.iter().all(|o| {
                    let p = o.position;
                    near([p.x, p.y, p.z], 0.01)
                }));
            });
        });
    }

    /// A listener that breaks the block it hears about as the player, with no guard: the block
    /// is still there, so each break hears the next. The engine refuses the break past its limit
    /// instead of overflowing the stack, and the listener ran once per allowed level.
    struct Unguarded;

    /// How many times `Unguarded` heard a break.
    static UNGUARDED_HEARD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Unguarded {
        fn break_block(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::BreakBlockEvent<'_>,
        ) -> mod_api::Flow {
            UNGUARDED_HEARD.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let player = host.players().acting_player().expect("the breaker acts");
            player.destroy_block(host, event.pos, false);
            mod_api::Flow::Cancel
        }
    }

    #[test]
    #[ignore = "daily"]
    fn an_unguarded_listener_is_cut_off_at_the_nesting_limit() {
        let mods: mod_api::Mods =
            vec![mod_api::ModEntry::new("unguarded", Box::new(Unguarded))].into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                game.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
                );
                let player = with_player(game, ItemStack::new("minecraft:diamond_pickaxe", 1));
                let pos = [6, 64, 4];
                place(game, pos, "minecraft:stone");
                assert!(!game.player_destroy_block(player, pos, false));
                assert_eq!(
                    UNGUARDED_HEARD.load(std::sync::atomic::Ordering::Relaxed),
                    8
                );
                assert_eq!(block(game, pos), "minecraft:stone");
            });
        });
    }

    /// Scoped `exp_drop` part for the veto-ask test: must never be called by `break_canceled`.
    #[derive(Clone)]
    struct VetoExpPart(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    #[mod_api::horizon_part]
    impl mod_api::BlockPart for VetoExpPart {
        fn exp_drop(
            &self,
            _level: &dyn mod_api::LevelHost,
            _event: &mut mod_api::ExpDropEvent<'_>,
        ) -> Option<i32> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            None
        }
    }

    /// Listener for the veto-ask test: cancels breaks at `guarded`, cancels placements of glass,
    /// registers a scoped `exp_drop` part on diamond ore, and records every placement it hears
    /// (placer, pos, state name, against name).
    struct VetoListener {
        guarded: [i32; 3],
        places: std::sync::Arc<
            std::sync::Mutex<Vec<(Option<mod_api::EntityRef>, [i32; 3], String, String)>>,
        >,
        exp_part: VetoExpPart,
    }

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for VetoListener {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            let key = r.block_key("minecraft:diamond_ore");
            r.block_part(key, self.exp_part.clone());
        }

        fn break_block(
            &self,
            _host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::BreakBlockEvent<'_>,
        ) -> mod_api::Flow {
            if event.pos == self.guarded {
                mod_api::Flow::Cancel
            } else {
                mod_api::Flow::Continue
            }
        }

        fn entity_place(
            &self,
            _host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityPlaceEvent,
        ) -> mod_api::Flow {
            let state_name = mod_api::__private::block_key_id(event.state.block())
                .unwrap_or_default()
                .to_owned();
            let against_name = mod_api::__private::block_key_id(event.placed_against.block())
                .unwrap_or_default()
                .to_owned();
            self.places.lock().unwrap().push((
                event.placer,
                [event.pos.x, event.pos.y, event.pos.z],
                state_name.clone(),
                against_name,
            ));
            if state_name == "minecraft:glass" {
                mod_api::Flow::Cancel
            } else {
                mod_api::Flow::Continue
            }
        }
    }

    /// `PlayerRef::break_canceled` and `PlayerRef::place_canceled` answer without modifying the
    /// level or inventories, honouring both game checks and mod listeners.
    #[test]
    #[ignore = "daily"]
    fn the_veto_asks_answer_without_changing_the_level() {
        let guarded = [6, 64, 4];
        let free = [7, 64, 4];
        let above_free = [7, 65, 4];
        let unloaded = [160, 64, 160];
        let places = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let exp_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "veto_listener",
            Box::new(VetoListener {
                guarded,
                places: std::sync::Arc::clone(&places),
                exp_part: VetoExpPart(std::sync::Arc::clone(&exp_calls)),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods.clone(), || {
            crate::game::api_values::install_parts(&mods).unwrap();
            with_game(|game| {
                game.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
                );
                let player = with_player(game, ItemStack::new("minecraft:diamond_pickaxe", 1));
                place(game, guarded, "minecraft:stone");
                place(game, free, "minecraft:stone");

                // Break asks: free stone is allowed, guarded stone is canceled; nothing changes.
                assert_eq!(game.player_break_canceled(player, free), Some(false));
                assert_eq!(game.player_break_canceled(player, guarded), Some(true));
                assert_eq!(block(game, free), "minecraft:stone");
                assert_eq!(block(game, guarded), "minecraft:stone");
                assert_eq!(game.held().unwrap().damage, 0);

                assert_eq!(game.player_break_canceled(player, above_free), Some(true));
                let bedrock = [9, 64, 4];
                place(game, bedrock, "minecraft:bedrock");
                assert_eq!(game.player_break_canceled(player, bedrock), Some(true));

                // Unloaded position and absent player answer None.
                assert_eq!(game.player_break_canceled(player, unloaded), None);
                let epoch = game.native_lifecycle.epoch().unwrap();
                let stranger =
                    mod_api::__private::game::player_ref(mod_api::EntityRef::new(epoch, 21), 124);
                assert_eq!(game.player_break_canceled(stranger, free), None);

                // Place asks: glass is canceled, dirt is allowed; nothing is placed and the
                // listener heard both as this player's placement against stone.
                let glass = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:glass")
                    .unwrap();
                let dirt = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:dirt")
                    .unwrap();
                assert_eq!(
                    game.player_place_canceled(player, above_free, mod_api::BlockFace::Up, glass),
                    Some(true)
                );
                assert_eq!(
                    game.player_place_canceled(player, above_free, mod_api::BlockFace::Up, dirt),
                    Some(false)
                );
                assert_eq!(block(game, above_free), "minecraft:air");
                assert_eq!(
                    game.player_place_canceled(player, unloaded, mod_api::BlockFace::Up, dirt),
                    None
                );
                assert_eq!(
                    game.player_place_canceled(stranger, above_free, mod_api::BlockFace::Up, dirt),
                    None
                );
                assert_eq!(
                    game.player_place_canceled(
                        player,
                        above_free,
                        mod_api::BlockFace::Up,
                        horizon_world::registry::BlockStateId(u32::MAX),
                    ),
                    None
                );
                // The destination is loaded, but the neighbour to its west is not.
                assert_eq!(
                    game.player_place_canceled(player, [0, 65, 4], mod_api::BlockFace::East, dirt),
                    None
                );
                let heard = places.lock().unwrap().clone();
                assert_eq!(
                    heard,
                    vec![
                        (
                            Some(player.entity()),
                            above_free,
                            "minecraft:glass".to_owned(),
                            "minecraft:stone".to_owned(),
                        ),
                        (
                            Some(player.entity()),
                            above_free,
                            "minecraft:dirt".to_owned(),
                            "minecraft:stone".to_owned(),
                        ),
                    ]
                );

                // A position outside the build height in a loaded column is unavailable,
                // not answered from the column alone.
                assert_eq!(game.player_break_canceled(player, [6, 10_000, 4]), None);
                assert_eq!(
                    game.player_place_canceled(
                        player,
                        [6, 10_000, 4],
                        mod_api::BlockFace::Up,
                        dirt
                    ),
                    None
                );

                // A held debug stick refuses the break without selecting a property on the
                // held stack (a real break still takes the click).
                let stairs = [8, 64, 4];
                place(game, stairs, "minecraft:oak_stairs");
                game.set_mode(GameMode::Creative);
                game.ui.registries.permission = 4;
                game.inventory[game.selected] = Some(ItemStack::new("minecraft:debug_stick", 1));
                assert_eq!(game.player_break_canceled(player, stairs), Some(true));
                assert_eq!(block(game, stairs), "minecraft:oak_stairs");
                assert_eq!(
                    game.held()
                        .and_then(horizon_client::items::ItemStack::data)
                        .and_then(|data| data.debug_stick_property("minecraft:oak_stairs")),
                    None,
                    "the ask selected no debug-stick property"
                );

                // At the nesting limit a living player is refused (`Some(true)`), but a dead
                // player answers `None` at every depth.
                game.set_mode(GameMode::Survival);
                game.inventory[game.selected] =
                    Some(ItemStack::new("minecraft:diamond_pickaxe", 1));
                {
                    let _guards: Vec<_> = (0..MAX_NESTED_BREAKS)
                        .map(|_| NestedBreak::enter().unwrap())
                        .collect();
                    assert_eq!(game.player_break_canceled(player, free), Some(true));
                    assert_eq!(
                        game.player_place_canceled(
                            player,
                            above_free,
                            mod_api::BlockFace::Up,
                            dirt
                        ),
                        Some(true)
                    );
                    game.player
                        .as_mut()
                        .unwrap()
                        .set_health(0.0, false)
                        .unwrap();
                    assert_eq!(game.player_break_canceled(player, free), None);
                    assert_eq!(
                        game.player_place_canceled(
                            player,
                            above_free,
                            mod_api::BlockFace::Up,
                            dirt
                        ),
                        None
                    );
                }

                game.player
                    .as_mut()
                    .unwrap()
                    .set_health(20.0, false)
                    .unwrap();
                // Asking on a block with a scoped `exp_drop` listener (diamond ore) must neither
                // fire `exp_drop` nor advance `level.world.random`.
                use horizon_core::random::RandomSource;
                let ore = [10, 64, 4];
                place(game, ore, "minecraft:diamond_ore");
                game.set_mode(GameMode::Survival);
                let mut reference_rng = horizon_core::random::LevelRandom::for_level(
                    horizon_core::random::LegacyRandom::new(42),
                );
                game.world.random = horizon_core::random::LevelRandom::for_level(
                    horizon_core::random::LegacyRandom::new(42),
                );
                assert_eq!(game.player_break_canceled(player, ore), Some(false));
                assert_eq!(
                    exp_calls.load(std::sync::atomic::Ordering::Relaxed),
                    0,
                    "break_canceled must not fire scoped exp_drop listeners"
                );
                assert_eq!(
                    game.world.random.next_long(),
                    reference_rng.next_long(),
                    "break_canceled must not advance level.world.random"
                );

                // In adventure mode, the stone break is refused by the player's own checks.
                game.set_mode(GameMode::Adventure);
                assert_eq!(game.player_break_canceled(player, free), Some(true));
                assert_eq!(block(game, free), "minecraft:stone");
            });
        });
    }

    /// Canceling `break_block` for a guest keeps the block on the server and sends a
    /// `BlockUpdate` correction to that guest (vanilla `ServerPlayerGameMode.destroyAndAck`).
    #[test]
    #[ignore = "daily"]
    fn canceled_guest_break_block_sends_block_update_correction() {
        use horizon_client::lan::{Joined, Out, PlayerSender, guest::Guest};
        use horizon_protocol::packets::{configuration::ClientInformation, play::Clientbound as C};
        use std::sync::{
            Arc,
            atomic::{AtomicI32, AtomicUsize, Ordering},
        };

        struct CancelAll;
        static CANCELED: AtomicUsize = AtomicUsize::new(0);

        #[mod_api::__subscriptions]
        impl mod_api::Hooks for CancelAll {
            fn break_block(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: &mut mod_api::BreakBlockEvent<'_>,
            ) -> mod_api::Flow {
                CANCELED.fetch_add(1, Ordering::Relaxed);
                mod_api::Flow::Cancel
            }
        }

        CANCELED.store(0, Ordering::Relaxed);
        let mods: mod_api::Mods =
            vec![mod_api::ModEntry::new("cancel-break", Box::new(CancelAll))].into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                game.world.chunks.insert(
                    (0, 0),
                    Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
                );
                let (tx, rx) = std::sync::mpsc::channel();
                let mut guest = Guest::new(
                    Joined {
                        conn: 99,
                        uuid: 99,
                        name: "Breaker".into(),
                        properties: Vec::new(),
                        info: ClientInformation::new(8),
                        brand: String::new(),
                        sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                        latency: Arc::new(AtomicI32::new(0)),
                        address: "127.0.0.1:1".parse().unwrap(),
                        expected: false,
                    },
                    2099,
                    [6.5, 64.0, 4.5],
                    0,
                );
                guest.placed = true;
                guest.loaded = true;
                guest.game_mode = 1; // creative instant-break
                game.lan.as_mut().unwrap().hub.guests.push(guest);
                game.bind_lan_residents();

                let pos = [6, 64, 4];
                place(game, pos, "minecraft:stone");
                let stone_state = game.world.block(pos[0], pos[1], pos[2]).0 as i32;
                // Drain any initial packets.
                let _ = rx.try_iter().count();

                let broken = game
                    .as_guest(99, |g| g.player_break_block(pos))
                    .unwrap()
                    .unwrap();
                assert!(!broken, "canceled break must return Ok(false)");
                assert_eq!(CANCELED.load(Ordering::Relaxed), 1);
                assert_eq!(block(game, pos), "minecraft:stone");

                let mut updates = Vec::new();
                for item in rx.try_iter() {
                    let bodies = match item {
                        Out::Packet(b) => vec![b],
                        Out::Packets(bs) => bs,
                        Out::Disconnect(_) => continue,
                    };
                    for body in bodies {
                        let mut reader = horizon_protocol::buf::Reader::new(&body);
                        let id = reader.varint().unwrap();
                        if let C::BlockUpdate(u) = C::decode(id, reader.rest()).unwrap() {
                            updates.push((u.pos, u.state));
                        }
                    }
                }
                assert!(
                    updates.contains(&(pos, stone_state)),
                    "guest must receive BlockUpdate correction for canceled break; got {updates:?}"
                );
            });
        });
    }
}
