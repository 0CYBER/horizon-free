//! Game modes beyond survival and creative (`GameType`): adventure players
//! cannot build, spectators fly through blocks and only watch.
use super::{Game, Screen};
use horizon_client::{collisions::SceneCollisions, command::args::GameMode, items::ItemStack};
use horizon_world::world_movement::in_range_of_ground;

pub(super) fn mode_from_id(id: i32) -> GameMode {
    GameMode::from_id(id).unwrap_or(GameMode::Survival)
}
/// `ChunkMap.skipPlayer`: a player is skipped when `player.isSpectator() &&
/// !level.getGameRules().getBoolean(SPECTATORS_GENERATE_CHUNKS)`. A skipped
/// player holds no distance-manager ticket and streams no chunks around
/// itself, but still receives the chunks other players load (chunk sending
/// is untouched).
pub(super) fn loads_chunks(spectators_generate_chunks: bool, spectator: bool) -> bool {
    !spectator || spectators_generate_chunks
}

/// Fail closed at the new projectile caller when the existing matcher cannot
/// evaluate an entire conjunct. This does not change held-item interpretation.
pub(super) fn projectile_predicate_supported(tag: &horizon_core::nbt::Tag) -> bool {
    use horizon_core::nbt::Tag;
    let supported = |p: &Tag| {
        matches!(p, Tag::Compound(_))
            && ["nbt", "components", "predicates"]
                .iter()
                .all(|key| p.get(key).is_none())
            && match p.get("blocks") {
                None | Some(Tag::String(_)) => true,
                Some(Tag::List(ids)) => ids.iter().all(|id| matches!(id, Tag::String(_))),
                _ => false,
            }
            && match p.get("state") {
                None => true,
                Some(Tag::Compound(properties)) => properties.values().all(|value| match value {
                    Tag::String(_) => true,
                    Tag::Compound(_) => ["min", "max"].iter().all(|key| {
                        value
                            .get(key)
                            .is_none_or(|bound| matches!(bound, Tag::String(_)))
                    }),
                    _ => false,
                }),
                _ => false,
            }
    };
    match tag {
        Tag::Compound(_) => supported(tag),
        Tag::List(predicates) => !predicates.is_empty() && predicates.iter().all(supported),
        _ => false,
    }
}
/// `InventoryScreen.containerTick`: a survival inventory left open when the
/// player gains infinite materials becomes the creative one, so the player
/// stays in a menu. `CreativeModeInventoryScreen.containerTick` is the way
/// back: without infinite materials, in any mode (spectator included), the
/// creative screen is replaced by the survival one. Vanilla has no other
/// branch: a spectator's open survival inventory stays open. Only the bare
/// survival inventory swaps: Horizon also draws container, station and
/// mount screens on `Screen::Inventory`, and vanilla's other screens never
/// swap (`bare_inventory` is that distinction).
fn inventory_after_mode(screen: Screen, creative: bool, bare_inventory: bool) -> Screen {
    match screen {
        Screen::Inventory if creative && bare_inventory => Screen::Creative,
        Screen::Creative if !creative => Screen::Inventory,
        _ => screen,
    }
}

/// Vertical velocity upon entering spectator mode: clears the residual downward gravity
/// velocity held while standing on solid ground so `no_physics` does not pull the player down.
fn spectator_entry_velocity_y(on_ground: bool, velocity_y: f64) -> f64 {
    if on_ground && velocity_y < 0.0 {
        0.0
    } else {
        velocity_y
    }
}

impl Game<'_> {
    /// `InventoryScreen.containerTick` and `CreativeModeInventoryScreen.containerTick`
    /// on a mode change: the inventory the player has open follows the mode.
    fn mode_changed_under_inventory(&mut self) {
        // A prompt over the inventory is the current screen in vanilla
        // (`Gui.setScreen` replaced it), so no inventory tick runs under
        // it; the tick swap catches up once the prompt is answered.
        if self.prompt_open() {
            return;
        }
        let from = self.screen;
        match inventory_after_mode(from, self.creative, self.bare_inventory_open()) {
            Screen::Creative => self.enter_creative_screen(),
            // `ItemPickerMenu` and the new `InventoryScreen` share
            // `player.inventoryMenu`, and `removed` does nothing on a client
            // player: the carried stack stays on the cursor.
            next if next != from => self.set_screen(next),
            _ => {}
        }
    }

    /// `InventoryScreen.containerTick`'s swap and the mode change's: the
    /// survival inventory left behind becomes the creative one, its carried
    /// stack put away first, as the creative screen's constructor ran. The
    /// swap goes through `set_screen`, so a mod may cancel it or open its
    /// own screen instead; only a creative screen that actually opens puts
    /// the carried stack away, and what the inventory cannot take drops
    /// (`Inventory.placeItemBackInInventory`, via `give_or_drop`).
    pub(super) fn enter_creative_screen(&mut self) {
        self.set_screen(Screen::Creative);
        if self.screen != Screen::Creative {
            return;
        }
        if let Some(c) = self.carried.take() {
            self.give_or_drop(c);
        }
        self.refresh_creative_tabs();
        self.creative_screen.reopen();
        self.refresh_saved_hotbars();
    }

    /// The bare survival `InventoryScreen` is open: no chest, station, mount
    /// or crafting-table menu drawn on the same `Screen` (their side state
    /// is what `screen_label` tells those apart by, and a 3×3 crafting grid
    /// is a crafting table's), and no prompt over it (a prompt is the
    /// current screen in vanilla, so the covered inventory never ticks).
    /// Only its `containerTick` swaps to the creative screen in vanilla;
    /// the container screens' ticks do not.
    pub(super) fn bare_inventory_open(&self) -> bool {
        self.screen == Screen::Inventory
            && self.station.is_none()
            && self.container.is_none()
            && !self.mount_active()
            && self.craft_size != 3
            && !self.prompt_open()
    }

    pub(in crate::game) fn spectator(&self) -> bool {
        self.mode == GameMode::Spectator
    }
    /// `Abilities.mayBuild`.
    pub(super) fn may_build(&self) -> bool {
        self.acting_abilities.map_or(
            matches!(self.mode, GameMode::Survival | GameMode::Creative),
            |a| a.may_build,
        )
    }
    /// `Abilities.instabuild`. A client and the in-frame world derive it from the mode.
    pub(super) fn instabuild(&self) -> bool {
        self.acting_abilities
            .map_or(self.creative, |a| a.instabuild)
    }
    /// `Abilities.mayfly`. The acting player's abilities when it acts;
    /// otherwise the local player's, which the mode changes and a server's
    /// abilities packet set (`player.may_fly`), or the mode's own setting
    /// before a player exists.
    pub(super) fn may_fly(&self) -> bool {
        self.acting_abilities.map_or_else(
            || {
                self.player
                    .as_ref()
                    .map_or(self.creative || self.spectator(), |p| p.may_fly)
            },
            |a| a.may_fly,
        )
    }
    pub(super) fn mode_id(&self) -> i32 {
        self.mode.id()
    }
    pub(super) fn set_mode_id(&mut self, id: i32) {
        self.set_mode(mode_from_id(id));
    }
    /// `ServerPlayer.setGameMode` and `GameType.updatePlayerAbilities`.
    pub(super) fn set_mode(&mut self, mode: GameMode) {
        let was_spectator = self.spectator();
        let changed = mode != self.mode;
        // MultiPlayerGameMode.setLocalMode: the mode it leaves.
        if changed {
            self.previous_mode = Some(self.mode);
        }
        self.mode = mode;
        self.creative = mode == GameMode::Creative;
        // GameType.updatePlayerAbilities applies at once.
        if let Some(a) = self.acting_abilities.as_mut() {
            a.update_for_mode(mode.id());
        }
        if let Some(p) = self.player.as_mut() {
            p.invulnerable = mode == GameMode::Creative || mode == GameMode::Spectator;
            p.may_fly = p.invulnerable;
        }
        if mode == GameMode::Spectator {
            self.mining = None;
            self.stop_active_item_use();
            self.left = false;
            // Dismount first so a mounted player's post-dismount ground state decides
            // whether any residual downward velocity is cleared.
            self.dismount_for_spectator();
            if let Some(p) = self.player.as_mut() {
                p.velocity.y = spectator_entry_velocity_y(p.ground.on_ground, p.velocity.y);
                p.flying = true;
                p.spectator = true;
            }
            if changed && !was_spectator {
                // `ServerPlayer.setGameMode(SPECTATOR)`: a spectator keeps no
                // parrot on its shoulder. The guest tick reaches the same
                // removal a tick later; the local player has no such tick.
                self.remove_entities_on_shoulder();
            }
        } else if let Some(p) = self.player.as_mut() {
            p.spectator = false;
            if was_spectator {
                p.flying_speed = 0.05;
            }
            if !self.creative {
                p.flying = false;
            } else if was_spectator {
                p.flying = true;
            }
        }
        if changed && was_spectator && mode != GameMode::Spectator {
            // `ServerPlayer.setGameMode` leaving spectator: the worn armor's
            // location-changed effects run now, not at the next move or
            // landing (the guest tick takes this flag once and runs both the
            // disk and Soul Speed paths with it).
            self.force_location_effects = true;
        }
        // ServerPlayerGameMode.changeGameModeForPlayer: a player left flying
        // by the change lands when the ground is within a block.
        let flying = self
            .player
            .as_ref()
            .filter(|p| p.flying)
            .map(|p| p.bounds());
        if changed
            && mode != GameMode::Spectator
            && let Some(bounds) = flying
        {
            let mut scene = SceneCollisions {
                world: &self.world,
                binding: self.collision,
                subject: None,
            };
            if in_range_of_ground(&mut scene, bounds)
                && let Some(p) = self.player.as_mut()
            {
                p.flying = false;
                if let Some(a) = self.acting_abilities.as_mut() {
                    a.flying = false;
                }
            }
        }
        // InventoryScreen.containerTick: the open inventory follows the mode. Here, not in
        // the command, so the window hears it too: it changes mode through the server's
        // game event (`set_mode_id`), never through `set_game_mode`.
        self.mode_changed_under_inventory();
    }
}

impl Game<'_> {
    /// `ItemStack.canBreakBlockInAdventureMode` / `canPlaceOnBlockInAdventureMode`
    /// for the main-hand stack: some predicate of its `can_break` or
    /// `can_place_on` component (`AdventureModePredicate`: one block predicate
    /// or a list) matches the block at `pos`, as `BlockPredicate.matches(BlockInWorld)`
    /// tests it: the state, then `nbt` against the block entity's
    /// `saveWithFullMetadata` (no block entity fails). `components` is not
    /// looked at on this path.
    fn adventure_predicate(&self, component: &str, pos: [i32; 3]) -> bool {
        self.held()
            .is_some_and(|stack| self.stack_adventure_predicate(stack, component, pos))
    }
    /// `adventure_predicate` for any `stack`, not only the main hand's.
    fn stack_adventure_predicate(&self, stack: &ItemStack, component: &str, pos: [i32; 3]) -> bool {
        let Some(tag) = stack.data().and_then(|d| d.other(component)) else {
            return false;
        };
        self.adventure_predicate_at(tag, pos)
    }
    /// The existing supported block/state portion of `AdventureModePredicate.test`.
    /// The held-item wrapper and the projectile caller supply their own live value.
    pub(super) fn adventure_predicate_at(
        &self,
        tag: &horizon_core::nbt::Tag,
        pos: [i32; 3],
    ) -> bool {
        use horizon_core::nbt::Tag;
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let name = &self.res.facts().get(state).name;
        let properties = self
            .pack
            .assets
            .registry
            .state(state)
            .map(|s| &s.properties);
        let matches = |p: &Tag| {
            let block_ok = match p.get("blocks") {
                None => true,
                Some(Tag::String(id)) => self.block_in_holder_set(&id.to_string_lossy(), name),
                Some(Tag::List(ids)) => ids.iter().any(|id| match id {
                    Tag::String(id) => self.block_in_holder_set(&id.to_string_lossy(), name),
                    _ => false,
                }),
                Some(_) => false,
            };
            // StatePropertiesPredicate: every property exact, or in a min/max range.
            let state_ok = match p.get("state") {
                None => true,
                Some(Tag::Compound(want)) => want.iter().all(|(key, matcher)| {
                    let Some(have) = properties.and_then(|p| p.get(&key.to_string_lossy())) else {
                        return false;
                    };
                    match matcher {
                        Tag::String(value) => *have == value.to_string_lossy(),
                        Tag::Compound(_) => {
                            let bound = |k: &str| match matcher.get(k) {
                                Some(Tag::String(v)) => Some(v.to_string_lossy()),
                                _ => None,
                            };
                            let in_range = |have: &str, v: Option<String>, above: bool| {
                                v.is_none_or(|v| match (have.parse::<i64>(), v.parse::<i64>()) {
                                    (Ok(h), Ok(b)) if above => h >= b,
                                    (Ok(h), Ok(b)) => h <= b,
                                    _ => false,
                                })
                            };
                            in_range(have, bound("min"), true)
                                && in_range(have, bound("max"), false)
                        }
                        _ => false,
                    }
                }),
                Some(_) => false,
            };
            // NbtPredicate (TagParser.LENIENT_CODEC: SNBT or a compound),
            // NbtUtils.compareNbt(pattern, data, true).
            let nbt_ok = || match p.get("nbt") {
                None => true,
                Some(Tag::String(snbt)) => horizon_core::nbt::parse_snbt(&snbt.to_string_lossy())
                    .is_ok_and(|(pattern, _)| {
                        horizon_client::nbt_path::compare_nbt(
                            &pattern,
                            self.block_entity_nbt(pos).as_ref(),
                        )
                    }),
                Some(pattern @ Tag::Compound(_)) => horizon_client::nbt_path::compare_nbt(
                    pattern,
                    self.block_entity_nbt(pos).as_ref(),
                ),
                Some(_) => false,
            };
            block_ok && state_ok && nbt_ok()
        };
        match tag {
            Tag::List(list) => list.iter().any(matches),
            single => matches(single),
        }
    }
    /// A `HolderSet<Block>` entry: a block id or a `#tag`.
    fn block_in_holder_set(&self, entry: &str, block: &str) -> bool {
        let namespaced = |id: &str| {
            if id.contains(':') {
                id.to_owned()
            } else {
                format!("minecraft:{id}")
            }
        };
        match entry.strip_prefix('#') {
            Some(tag) => self.res.items().block_in_tag(&namespaced(tag), block),
            None => namespaced(entry) == block,
        }
    }
    /// `Player.blockActionRestricted` for the block at `pos`: spectators never
    /// act on blocks, adventure players only with a main-hand item whose
    /// `can_break` matches it.
    pub(super) fn block_action_restricted(&self, pos: [i32; 3]) -> bool {
        if self.spectator() {
            return true;
        }
        !self.may_build() && !self.can_break_in_adventure(pos)
    }
    /// `ItemStack.canBreakBlockInAdventureMode`: an adventure player may break,
    /// or prime TNT at, only a block their held stack's `can_break` matches.
    pub(super) fn can_break_in_adventure(&self, pos: [i32; 3]) -> bool {
        self.adventure_predicate("minecraft:can_break", pos)
    }
    /// `ItemStack.useOn` in adventure mode: the used item's `can_place_on`
    /// matches the clicked block (`Player.mayUseItemAt`).
    pub(super) fn can_place_on_in_adventure(&self, clicked: [i32; 3]) -> bool {
        self.adventure_predicate("minecraft:can_place_on", clicked)
    }
    /// `Player.mayUseItemAt(pos, face, stack)` for a player who `may_build`
    /// or not: builders always may, anyone else only when `stack`'s
    /// `can_place_on` matches the block clicked, the one `pos` lies against.
    pub(super) fn may_use_item_at(
        &self,
        may_build: bool,
        pos: [i32; 3],
        face: horizon_core::geometry::Direction,
        stack: &ItemStack,
    ) -> bool {
        may_build
            || self.stack_adventure_predicate(
                stack,
                "minecraft:can_place_on",
                relative(pos, face.opposite()),
            )
    }
    /// `ItemStack.canPlaceOnBlockInAdventureMode` of the stack a use names.
    pub(super) fn stack_can_place_on_in_adventure(
        &self,
        stack: &ItemStack,
        clicked: [i32; 3],
    ) -> bool {
        self.stack_adventure_predicate(stack, "minecraft:can_place_on", clicked)
    }
    /// `ItemStack.useOn`'s gate before any item's own `useOn`: a player who
    /// may build, or an adventure player whose held item's `can_place_on`
    /// matches the clicked block.
    pub(super) fn may_use_on(&self, clicked: [i32; 3]) -> bool {
        self.may_build() || self.can_place_on_in_adventure(clicked)
    }
    /// `ServerPlayer.setGameMode(SPECTATOR)`: `stopRiding`. The server alone does it: a client
    /// changes its mode in `MultiPlayerGameMode.setLocalMode`, which leaves the ride as it is,
    /// and gets out on the server's `SetPassengers`.
    fn dismount_for_spectator(&mut self) {
        if self.remote.is_some() {
            return;
        }
        let Some(id) = self.riding else {
            return;
        };
        if let Some(i) = self.boats.iter().position(|b| b.id == id) {
            self.dismount(i);
        } else if let Some(i) = self.carts.iter().position(|c| c.id == id) {
            self.dismount_cart(i);
        } else {
            self.riding = None;
        }
    }
}

// BlockPos.relative uses Java's wrapping integer arithmetic, including for mod input.
fn relative(pos: [i32; 3], face: horizon_core::geometry::Direction) -> [i32; 3] {
    let [dx, dy, dz] = face.normal();
    [
        pos[0].wrapping_add(dx),
        pos[1].wrapping_add(dy),
        pos[2].wrapping_add(dz),
    ]
}

#[cfg(test)]
#[path = "tests/adventure_gate_tests.rs"]
mod adventure_gate_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn face_offsets_wrap_at_integer_boundaries() {
        use horizon_core::geometry::Direction::*;
        for (face, axis, positive) in [
            (East, 0, true),
            (West, 0, false),
            (Up, 1, true),
            (Down, 1, false),
            (South, 2, true),
            (North, 2, false),
        ] {
            for boundary in [i32::MIN, i32::MAX] {
                let mut pos = [5; 3];
                pos[axis] = boundary;
                let mut expected = pos;
                expected[axis] = match (positive, boundary) {
                    (true, i32::MAX) => i32::MIN,
                    (false, i32::MIN) => i32::MAX,
                    (true, _) => i32::MIN + 1,
                    (false, _) => i32::MAX - 1,
                };
                assert_eq!(
                    super::relative(pos, face),
                    expected,
                    "{face:?} at {boundary}"
                );
            }
        }
    }

    use super::{Screen, inventory_after_mode, loads_chunks, projectile_predicate_supported};

    // Added after the frozen old Game proof: unsupported conjuncts must not
    // become permission from their otherwise matching blocks portion.
    #[test]
    fn projectile_predicates_require_a_complete_supported_match() {
        for extra in [
            "nbt:{marker:1}",
            "components:{}",
            "predicates:{}",
            "state:{age:{min:1}}",
        ] {
            let text = format!("{{blocks:\"minecraft:chorus_flower\",{extra}}}");
            let (tag, _) = horizon_core::nbt::parse_snbt(&text).unwrap();
            assert!(!projectile_predicate_supported(&tag), "{text}");
        }
        for text in ["7", "[]", "{blocks:[7]}"] {
            let (tag, _) = horizon_core::nbt::parse_snbt(text).unwrap();
            assert!(!projectile_predicate_supported(&tag), "{text}");
        }
        let (tag, _) = horizon_core::nbt::parse_snbt(
            "{blocks:\"minecraft:chorus_flower\",state:{age:{min:\"0\",max:\"5\"}}}",
        )
        .unwrap();
        assert!(projectile_predicate_supported(&tag));
    }

    /// `InventoryScreen.containerTick`: the survival inventory becomes the
    /// creative one when the player gets infinite materials, and any other
    /// screen is left where it is.
    #[test]
    fn a_survival_inventory_becomes_the_creative_one() {
        assert!(inventory_after_mode(Screen::Inventory, true, true) == Screen::Creative);
        let stays = inventory_after_mode(Screen::Inventory, false, true);
        assert!(stays == Screen::Inventory, "survival keeps its inventory");
        // A container/station/mount screen drawn on `Screen::Inventory` is
        // not `InventoryScreen`: it never swaps.
        let covered = inventory_after_mode(Screen::Inventory, true, false);
        assert!(covered == Screen::Inventory, "a covered inventory stays");
        // Vanilla's only branch is `hasInfiniteMaterials`: a spectator's open
        // inventory stays open.
        // `CreativeModeInventoryScreen.containerTick`: no infinite materials
        // replaces the creative screen with the survival one, spectator
        // included; infinite materials keep it.
        assert!(inventory_after_mode(Screen::Creative, false, true) == Screen::Inventory);
        assert!(inventory_after_mode(Screen::Creative, true, true) == Screen::Creative);
        for screen in [
            Screen::Playing,
            Screen::Paused,
            Screen::Stats,
            Screen::Advancements,
        ] {
            assert!(inventory_after_mode(screen, true, true) == screen);
        }
    }

    /// `ChunkMap.skipPlayer`: only a spectator with `spectators_generate_chunks`
    /// off stops loading chunks around itself.
    #[test]
    fn a_skipped_spectator_loads_no_chunks() {
        assert!(!loads_chunks(false, true), "spectator, rule off");
        assert!(loads_chunks(true, true), "spectator, rule on");
        assert!(
            loads_chunks(false, false),
            "survival, creative or adventure"
        );
        assert!(
            loads_chunks(true, false),
            "survival, creative or adventure, rule on"
        );
    }

    /// `AbstractContainerMenu.removed` does nothing on a client player and
    /// both screens share `player.inventoryMenu`: leaving creative keeps the
    /// carried stack on the cursor.
    #[test]
    #[ignore = "daily"]
    fn leaving_creative_keeps_the_carried_stack() {
        use horizon_client::{command::args::GameMode, items::ItemStack};
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        game.set_mode(GameMode::Creative);
        game.screen = Screen::Creative;
        game.carried = Some(ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: "minecraft:stone".into(),
            count: 3,
            damage: 0,
            extra: None,
        });
        game.set_mode(GameMode::Survival);
        assert!(game.screen == Screen::Inventory);
        let kept = game.carried.as_ref().expect("the cursor stack is kept");
        assert_eq!((&*kept.item, kept.count), ("minecraft:stone", 3));
    }

    /// `CreativeModeInventoryScreen.containerTick` is the other way back: the
    /// tick swaps to the survival screen and the cursor stack stays.
    #[test]
    #[ignore = "daily"]
    fn the_tick_swap_out_of_creative_keeps_the_carried_stack() {
        use horizon_client::items::ItemStack;
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        // The window's lead runs on a client's own game only.
        game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
        game.screen = Screen::Creative;
        game.creative = false;
        game.carried = Some(ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: "minecraft:stone".into(),
            count: 3,
            damage: 0,
            extra: None,
        });
        let _ = game.tick();
        assert!(game.screen == Screen::Inventory);
        assert_eq!(game.carried.as_ref().map(|c| c.count), Some(3));
    }

    /// `CreativeModeInventoryScreen.containerTick` keys on
    /// `Player.hasInfiniteMaterials` (`abilities.instabuild`), not the mode:
    /// losing it with the mode still creative swaps the screen out on the
    /// next tick, and keeping it keeps the creative screen.
    #[test]
    #[ignore = "daily"]
    fn losing_instabuild_without_a_mode_change_swaps_the_creative_screen_out() {
        use horizon_client::lan::abilities::PlayerAbilities;
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
        game.screen = Screen::Creative;
        game.creative = true;
        let mut abilities = PlayerAbilities::default();
        abilities.update_for_mode(1);
        game.acting_abilities = Some(abilities);
        let _ = game.tick();
        assert!(
            game.screen == Screen::Creative,
            "instabuild keeps the screen"
        );
        game.acting_abilities.as_mut().unwrap().instabuild = false;
        let _ = game.tick();
        assert!(game.screen == Screen::Inventory);
    }

    /// `InventoryScreen.containerTick`: gaining infinite materials with the
    /// mode still survival swaps the open survival inventory to the creative
    /// one on the next tick.
    #[test]
    #[ignore = "daily"]
    fn gaining_instabuild_without_a_mode_change_swaps_the_survival_inventory_to_creative() {
        use horizon_client::lan::abilities::PlayerAbilities;
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
        game.screen = Screen::Inventory;
        game.creative = false;
        let _ = game.tick();
        assert!(game.screen == Screen::Inventory, "no instabuild, no swap");
        let mut abilities = PlayerAbilities::default();
        abilities.update_for_mode(1);
        game.acting_abilities = Some(abilities);
        let _ = game.tick();
        assert!(game.screen == Screen::Creative);
    }

    /// Horizon draws container and station screens on `Screen::Inventory`,
    /// but vanilla's swap lives in `InventoryScreen.containerTick` alone:
    /// gaining infinite materials with one of those screens open keeps it
    /// across the tick, and only the bare survival inventory swaps.
    #[test]
    #[ignore = "daily"]
    fn instabuild_tick_keeps_container_and_station_screens() {
        use crate::game::stations::{Kind, Station};
        use horizon_client::lan::abilities::PlayerAbilities;
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
        game.screen = Screen::Inventory;
        game.creative = false;
        let mut abilities = PlayerAbilities::default();
        abilities.update_for_mode(1);
        game.acting_abilities = Some(abilities);
        game.container = Some((0, 64, 0));
        let _ = game.tick();
        assert!(
            game.screen == Screen::Inventory,
            "a container screen is not the survival inventory"
        );
        game.container = None;
        game.station = Some(Station::new_kind(Kind::Anvil, [0, 64, 0]));
        let _ = game.tick();
        assert!(
            game.screen == Screen::Inventory,
            "a station screen is not the survival inventory"
        );
        game.station = None;
        let _ = game.tick();
        assert!(
            game.screen == Screen::Creative,
            "the bare inventory swaps once nothing covers it"
        );
    }

    /// A prompt over the inventory is the current screen in vanilla, so
    /// neither inventory's tick runs under it: an instabuild flip while a
    /// prompt covers the bare inventory (or the creative screen) swaps
    /// nothing, and the swap happens on the tick after the prompt closes.
    #[test]
    #[ignore = "daily"]
    fn prompt_over_inventory_defers_the_instabuild_swap() {
        use horizon_client::lan::abilities::PlayerAbilities;
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
        game.screen = Screen::Inventory;
        game.creative = false;
        let mut abilities = PlayerAbilities::default();
        abilities.update_for_mode(1);
        game.acting_abilities = Some(abilities);
        game.link_prompt = Some("https://example.invalid/".into());
        let _ = game.tick();
        assert!(game.screen == Screen::Inventory, "no swap under a prompt");
        game.link_prompt = None;
        let _ = game.tick();
        assert!(
            game.screen == Screen::Creative,
            "the bare inventory swaps once the prompt closes"
        );
        game.acting_abilities.as_mut().unwrap().instabuild = false;
        game.link_prompt = Some("https://example.invalid/".into());
        let _ = game.tick();
        assert!(
            game.screen == Screen::Creative,
            "no swap back under a prompt"
        );
        game.link_prompt = None;
        let _ = game.tick();
        assert!(game.screen == Screen::Inventory);
    }

    /// Entering the creative screen puts the carried stack away; what a
    /// full inventory cannot take drops into the world
    /// (`Inventory.placeItemBackInInventory`) instead of vanishing.
    #[test]
    #[ignore = "daily"]
    fn entering_creative_drops_the_carried_stack_a_full_inventory_cannot_take() {
        use horizon_client::items::ItemStack;
        let stack = |item: &str, count: u32| ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: item.into(),
            count,
            damage: 0,
            extra: None,
        };
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
            )
            .unwrap(),
        );
        game.screen = Screen::Inventory;
        for slot in game.inventory.iter_mut() {
            *slot = Some(stack("minecraft:stone", 64));
        }
        game.offhand = Some(stack("minecraft:stone", 64));
        game.carried = Some(stack("minecraft:diamond", 3));
        let dropped_before = game.dropped.len();
        game.enter_creative_screen();
        assert!(game.screen == Screen::Creative);
        assert!(game.carried.is_none(), "the cursor stack is put away");
        assert_eq!(
            game.dropped.len(),
            dropped_before + 1,
            "the remainder drops"
        );
        let dropped = game.dropped.last().expect("a dropped stack");
        assert_eq!(
            (&*dropped.stack.item, dropped.stack.count),
            ("minecraft:diamond", 3)
        );
    }

    #[test]
    fn entering_spectator_on_ground_clears_residual_gravity_velocity() {
        assert_eq!(super::spectator_entry_velocity_y(true, -0.0784), 0.0);
        assert_eq!(super::spectator_entry_velocity_y(true, 0.42), 0.42);
        assert_eq!(super::spectator_entry_velocity_y(false, -0.35), -0.35);
    }

    #[test]
    #[ignore = "daily"]
    fn switching_to_spectator_on_ground_preserves_y_position() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        crate::game::native_entity_refs::tests::with_game(|game| {
            let start_y = 64.0_f64;
            let mut player = horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(0.5, start_y, 0.5),
            )
            .unwrap();
            player.ground.on_ground = true;
            // Stationary ground ticks leave residual downward gravity velocity (`-gravity * drag`).
            player.velocity.y = -0.0784;
            game.player = Some(player);
            game.set_mode(horizon_client::command::args::GameMode::Survival);
            game.set_mode(horizon_client::command::args::GameMode::Spectator);

            let mut player = game.player.take().unwrap();
            for _ in 0..5 {
                horizon_client::motion::MotionWorld {
                    entities: &[],
                    player: &mut player,
                    scene: &mut game.world,
                    assets: &game.pack.assets,
                    collision_binding: game.collision,
                    resources: game.motion,
                    health: &game.health_resources,
                    loop_context: &game.loop_context,
                    damage_hooks: &game.damage_hooks,
                    tag_items: Some(game.res.items()),
                    block_registries: Some(&game.pack.block_registries),
                }
                .controlled_simulation_tick(Default::default())
                .unwrap();
            }

            assert!(player.spectator);
            assert!(player.flying);
            assert_eq!(player.velocity.y, 0.0);
            assert_eq!(player.position.y, start_y);
        });
    }
}
