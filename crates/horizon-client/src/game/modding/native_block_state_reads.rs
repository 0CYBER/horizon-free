//! Block-state facts a mod reads without a position (light, friction, solid render, the
//! correct-tool rule) and a player's harvest rule: the game's own tables (`StateFacts`, the
//! world's `Items::correct_for_drops` as the dig reads it).
use super::Game;
use super::native_server::PlayerRead;
use horizon_client::items::ItemStack;
use horizon_core::geometry::VoxelShape;
use horizon_world::registry::BlockStateId;
use mod_api::{BlockLanding, Identifier, LevelRef, PathType, PlayerRef, StateCollision};

/// Convert a [`VoxelShape`] into block-local `[min_x, min_y, min_z, max_x, max_y, max_z]` boxes.
pub(in crate::game) fn voxel_shape_boxes(shape: &VoxelShape) -> Vec<[f64; 6]> {
    shape
        .boxes()
        .iter()
        .map(|bounds| {
            let min = bounds.min_position();
            let max = bounds.max_position();
            [min.x, min.y, min.z, max.x, max.y, max.z]
        })
        .collect()
}

impl Game<'_> {
    /// `BlockState.getLightEmission()`. None for an unknown state.
    pub(super) fn block_state_light_emission(&self, state: BlockStateId) -> Option<u8> {
        self.pack.assets.registry.state(state)?;
        Some(self.res.facts().get(state).emission)
    }
    /// `Block.getFriction()`. None for an unknown state.
    pub(super) fn block_state_friction(&self, state: BlockStateId) -> Option<f32> {
        self.pack.assets.registry.state(state)?;
        Some(self.res.facts().get(state).friction)
    }
    /// `BlockState.getCollisionShape(level, pos, CollisionContext.empty())` classified as fixed,
    /// contextual, or positional. None for an unknown state.
    pub(super) fn block_state_collision(&self, state: BlockStateId) -> Option<StateCollision> {
        self.pack.assets.registry.state(state)?;
        let Some(shape) = self.collision.empty_context_shape(state).ok()? else {
            return Some(StateCollision::Positional);
        };
        let boxes = voxel_shape_boxes(&shape);
        Some(if self.collision.has_context_rule(state) {
            StateCollision::Contextual(boxes)
        } else {
            StateCollision::Fixed(boxes)
        })
    }
    /// Static landing properties from `BlockBehaviour.Properties` (`bounceRestitution` and
    /// `fallDistanceReduction`). None for an unknown state.
    pub(super) fn block_state_landing(&self, state: BlockStateId) -> Option<BlockLanding> {
        self.pack.assets.registry.state(state)?;
        let coefficients = self.motion.blocks.get(state).ok()?.coefficients;
        Some(BlockLanding::new(
            coefficients.bounce_restitution,
            coefficients.fall_distance_reduction,
        ))
    }
    /// `WalkNodeEvaluator.getPathTypeFromState` (state-only, after state-only `isPathfindable`
    /// parts). None until world resources finish loading or for an unknown state.
    pub(super) fn block_state_path_type(&self, state: BlockStateId) -> Option<PathType> {
        self.pack.assets.registry.state(state)?;
        Some(self.res.rest.get()?.mob_data.path_type(state))
    }
    /// `Block.getSpeedFactor()`. None for an unknown state.
    pub(super) fn block_state_speed_factor(&self, state: BlockStateId) -> Option<f32> {
        self.pack.assets.registry.state(state)?;
        Some(
            self.motion
                .blocks
                .get(state)
                .ok()?
                .coefficients
                .speed_factor,
        )
    }
    /// `Block.getJumpFactor()`. None for an unknown state.
    pub(super) fn block_state_jump_factor(&self, state: BlockStateId) -> Option<f32> {
        self.pack.assets.registry.state(state)?;
        Some(self.motion.blocks.get(state).ok()?.coefficients.jump_factor)
    }
    /// `BlockState.isSolidRender()`. None for an unknown state.
    pub(super) fn block_state_solid_render(&self, state: BlockStateId) -> Option<bool> {
        self.pack.assets.registry.state(state)?;
        Some(self.res.facts().get(state).solid_render)
    }
    /// `BlockState.propagatesSkylightDown()`. None for an unknown state.
    pub(super) fn block_state_propagates_skylight_down(&self, state: BlockStateId) -> Option<bool> {
        self.pack.assets.registry.state(state)?;
        Some(self.res.facts().get(state).skylight_down)
    }
    /// `BlockState.isAir()`. None for an unknown state.
    pub(super) fn block_state_is_air(&self, state: BlockStateId) -> Option<bool> {
        self.pack.assets.registry.state(state)?;
        Some(self.res.behaviours().is_air(state))
    }
    /// `instanceof BonemealableBlock`. None for an unknown state.
    pub(super) fn block_state_is_bonemealable(&self, state: BlockStateId) -> Option<bool> {
        self.pack.assets.registry.state(state)?;
        Some(
            self.res
                .behaviours()
                .data(state)
                .implements(horizon_world::level::classes::Interface::Bonemealable),
        )
    }
    /// `BlockTags.FIRE` (`minecraft:fire`, `minecraft:soul_fire`): the state's block is in the tag.
    /// None for an unknown state.
    pub(super) fn block_state_is_fire(&self, state: BlockStateId) -> Option<bool> {
        self.pack.assets.registry.state(state)?;
        let name = &self.res.facts().get(state).name;
        Some(self.items().block_in_tag("minecraft:fire", name))
    }
    /// `BlockState.isRedstoneConductor` for the state alone (without a level). None for an unknown
    /// state.
    pub(super) fn block_state_is_redstone_conductor(&self, state: BlockStateId) -> Option<bool> {
        self.pack.assets.registry.state(state)?;
        Some(
            self.res.behaviours().facts(state).flags
                & horizon_world::level::data::state_flags::CONDUCTOR
                != 0,
        )
    }
    /// `BlockState.requiresCorrectToolForDrops()`. None for an unknown state.
    pub(super) fn block_state_requires_correct_tool(&self, state: BlockStateId) -> Option<bool> {
        self.pack.assets.registry.state(state)?;
        Some(self.res.facts().get(state).requires_tool)
    }
    /// `ItemStack.isCorrectToolForDrops(state)`. None for an unknown state.
    pub(super) fn block_state_correct_tool_for_drops(
        &self,
        state: BlockStateId,
        stack: &ItemStack,
    ) -> Option<bool> {
        self.pack.assets.registry.state(state)?;
        let name = &self.res.facts().get(state).name;
        Some(self.items().correct_for_drops(Some(stack), name))
    }
    /// `BlockState.getLightDampening()`. None for an unknown state.
    pub(super) fn block_state_light_dampening(&self, state: BlockStateId) -> Option<u8> {
        self.pack.assets.registry.state(state)?;
        Some(self.res.facts().get(state).dampening)
    }
    /// `BlockState.isSuffocating` for the state alone (without a level position). None for an
    /// unknown state or when the answer depends on a position or block entity.
    pub(super) fn block_state_is_suffocating(&self, state: BlockStateId) -> Option<bool> {
        self.pack.assets.registry.state(state)?;
        self.mob_suffocation().constant(state)
    }
    /// `BlockState.isValidSpawn` for `state` and `entity_type`. None for an unknown state or an
    /// entity type with no spawn species.
    pub(super) fn block_state_is_valid_spawn(
        &self,
        state: BlockStateId,
        entity_type: &str,
    ) -> Option<bool> {
        self.pack.assets.registry.state(state)?;
        let species = horizon_client::mobs::spawn_rules::species_of_vanilla_id(entity_type)
            .or_else(|| self.res.mob_types().get(entity_type).map(|t| t.species))?;
        Some(horizon_client::mobs::spawn_rules::is_valid_spawn_on(
            species,
            self.res.facts(),
            self.res.mob_data(),
            state,
        ))
    }
    /// `BlockState.isSuffocating(level, pos)` for a supplied `state` at `pos` (which need not
    /// be the block stored there). Reads active and parked server levels and the client's
    /// current or viewed level, never loads chunks. On a viewed level, whose shulker
    /// animation state is not maintained (its block events change nothing yet), an answer
    /// that needs a position or block entity is None rather than a guessed closed box;
    /// constant answers still read. None for an unloaded or out-of-height position, a stale
    /// handle, an unknown state, or a collision query error.
    pub(super) fn level_state_is_suffocating(
        &self,
        level: LevelRef,
        state: BlockStateId,
        pos: [i32; 3],
    ) -> Option<bool> {
        self.pack.assets.registry.state(state)?;
        let world = self.native_level_view_world(level)?;
        if !world.is_loaded_at(pos[0], pos[1], pos[2]) {
            return None;
        }
        let suffocation = self.mob_suffocation();
        let viewed = !self.is_logical_server()
            && self
                .remote
                .as_ref()
                .is_some_and(|remote| remote.logged_in && level.dimension() != remote.level_key);
        if viewed && suffocation.constant(state).is_none() {
            return None;
        }
        let mut scene = horizon_client::collisions::SceneCollisions {
            world,
            binding: suffocation.collisions(),
            subject: None,
        };
        suffocation.is_suffocating(&mut scene, state, pos).ok()
    }
    /// Whether `state`'s block belongs to `class` (`block instanceof ...`), read from the game's
    /// exported block-behaviour tables. None for an unknown state.
    pub(super) fn block_state_block_class(
        &self,
        state: BlockStateId,
        class: mod_api::BlockClass,
    ) -> Option<bool> {
        self.pack.assets.registry.state(state)?;
        Some(block_matches_class(
            self.res.behaviours().data(state),
            class,
        ))
    }
    /// `PoiTypes.forState(state)`: the POI type identifier `state` belongs to,
    /// including states mods added via `extend_poi_types` and custom profession
    /// workstations. None for an unclassified or unknown state.
    pub(super) fn block_state_poi_type(&self, state: BlockStateId) -> Option<Identifier> {
        if let Some(id) = self.poi_type(state) {
            return Identifier::parse(id).ok();
        }
        // A remote join never stages `world_tables`, so `stations()` is the
        // vanilla startup snapshot and its POI snapshot holds no custom
        // profession workstations (those are compiled in by
        // `prepare_professions` for a local world). The declarations the
        // remote join already collected (`client_professions`) name the same
        // workstations, so read them directly when they are initialized;
        // never initialize them here, or an early read would cache an empty
        // collection ahead of mod registration. Vanilla and
        // `extend_poi_types` states already answered above, so this only
        // fills the custom-workstation gap.
        let state = self.pack.assets.registry.state(state)?;
        let declarations = self.mods.profession_declarations.get()?;
        declarations
            .iter()
            .flat_map(|(_, definition)| &definition.workstations)
            .find_map(|workstation| {
                (workstation.block.to_string() == state.name
                    && workstation
                        .properties
                        .iter()
                        .all(|(key, value)| state.properties.get(key) == Some(value)))
                .then(|| workstation.poi.0.clone())
            })
    }
    /// `BlockState.getPistonPushReaction()`, read from the already-resolved per-state reaction
    /// cache with no chunk load and no provider dispatch. None for an unknown state or while a
    /// `piston_push_reaction` provider is active.
    pub(super) fn block_state_push_reaction(
        &self,
        state: BlockStateId,
    ) -> Option<mod_api::PushReaction> {
        if Self::piston_push_reaction_active() {
            return None;
        }
        self.pack.assets.registry.state(state)?;
        Some(match self.res.behaviours().piston_reaction(state) {
            horizon_world::level::PushReaction::PushPull => mod_api::PushReaction::PushPull,
            horizon_world::level::PushReaction::Push => mod_api::PushReaction::Push,
            horizon_world::level::PushReaction::Popped => mod_api::PushReaction::Popped,
            horizon_world::level::PushReaction::Immoveable => mod_api::PushReaction::Immoveable,
            horizon_world::level::PushReaction::IgnoreEntity => mod_api::PushReaction::IgnoreEntity,
        })
    }
    /// `IBlockExtension.getEnchantPowerBonus` for the supplied state alone (fixed origin
    /// position), preserving non-finite provider answers. None for an unknown state or while an
    /// `enchant_power_bonus` provider is active.
    pub(super) fn block_state_enchant_power_bonus(&self, state: BlockStateId) -> Option<f32> {
        self.pack.assets.registry.state(state)?;
        self.enchant_power_for_state(state)
    }
    /// `Player.hasCorrectToolForDrops(state)` for the stack in the player's selected slot,
    /// without the mods' harvest hooks. None for an unknown state or an unavailable player.
    pub(super) fn player_has_correct_tool_for_drops(
        &self,
        player: PlayerRef,
        state: BlockStateId,
    ) -> Option<bool> {
        self.pack.assets.registry.state(state)?;
        // The selected hotbar stack (`Inventory.getSelectedItem`), never the acting hand: an
        // off-hand use leaves the player's tool rule as it was.
        let held = match self.player_read_both(player)? {
            PlayerRead::Acting { .. } => self.stack_in(self.selected),
            PlayerRead::Guest(guest) => guest.inventory.get(guest.selected)?.as_ref(),
        };
        let facts = self.res.facts().get(state);
        Some(
            self.items()
                .has_correct_tool_for_drops(held, facts.requires_tool, &facts.name),
        )
    }
    /// `BlockBehaviour.getDestroyProgress(state, player, level, pos)` for a supplied `state`,
    /// using the player's selected hotbar slot, effects, mining modifiers, and harvest /
    /// break-speed hooks. None for an unknown state, stale/unavailable/dead player, a level
    /// other than the active one, or a re-entrant call from inside a harvest or break-speed hook.
    pub(super) fn player_destroy_progress(
        &mut self,
        player: PlayerRef,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Option<f32> {
        if Game::in_destroy_progress_hook() {
            return None;
        }
        self.pack.assets.registry.state(state)?;
        if self.is_logical_server() {
            if !self.level_handle_current(level) || level.dimension() != self.dim.key() {
                return None;
            }
            // `native_as_player_handle` swaps the guest's player state without switching
            // `self.dim` / `self.world`, so check the player's own recorded dimension first
            // rather than measuring a cross-dimension guest against this level's blocks.
            let player_dim = match self.player_handle_read(player)? {
                PlayerRead::Acting { .. } => match self.lan_acting {
                    Some(conn) => super::Dim::from_name(self.command_guest(conn)?.dimension).key(),
                    None => self.dim.key(),
                },
                PlayerRead::Guest(guest) => super::Dim::from_name(guest.dimension).key(),
            };
            if player_dim != level.dimension() {
                return None;
            }
            let mut progress = None;
            self.native_as_player_handle(player, |game| {
                progress = Some(game.destroy_progress_for_state(pos, state));
            });
            return progress;
        }
        if !self.remote.as_ref().is_some_and(|r| r.logged_in)
            || !self.level_handle_current(level)
            || level.dimension() != self.native_level_key()
            || self.local_player()? != player
            // A dead local player stays logged in (`local_player` resolves by
            // identity, not health); the server branch refuses them, so this
            // branch does too.
            || self
                .player
                .as_ref()
                .is_none_or(|p| p.health.health() <= 0.0)
        {
            return None;
        }
        Some(self.destroy_progress_for_state(pos, state))
    }
}

fn block_matches_class(
    block: &horizon_world::level::data::BlockData,
    class: mod_api::BlockClass,
) -> bool {
    match class {
        mod_api::BlockClass::Fallable => {
            block.implements(horizon_world::level::classes::Interface::Fallable)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_guest_turn_tests::with_guests;
    use crate::game::api_values::TryIntoApi;
    use horizon_client::items::ItemStack;
    use mod_api::{BlockClass, BlockState, HostBlockStates};

    /// Each read answers from vanilla's tables for a block whose answer is known.
    #[test]
    #[ignore = "daily"]
    fn block_state_reads_answer_vanillas_facts_through_the_host() {
        with_guests(|game| {
            let registry = game.pack.assets.registry;
            let state = |name: &str| -> BlockState {
                registry
                    .default_state(name)
                    .unwrap()
                    .try_into_api()
                    .unwrap()
            };
            let (stone, obsidian, dirt) = (
                state("minecraft:stone"),
                state("minecraft:obsidian"),
                state("minecraft:dirt"),
            );
            let (glowstone, ice, glass) = (
                state("minecraft:glowstone"),
                state("minecraft:ice"),
                state("minecraft:glass"),
            );
            let facts = game.block_states();
            assert_eq!(facts.light_emission(glowstone), Some(15));
            assert_eq!(facts.light_emission(stone), Some(0));
            assert_eq!(facts.friction(ice), Some(0.98));
            assert_eq!(facts.friction(stone), Some(0.6));
            let (soul_sand, honey) = (state("minecraft:soul_sand"), state("minecraft:honey_block"));
            assert_eq!(facts.speed_factor(stone), Some(1.0));
            assert_eq!(facts.speed_factor(soul_sand), Some(0.4));
            assert_eq!(facts.speed_factor(honey), Some(0.4));
            assert_eq!(facts.jump_factor(stone), Some(1.0));
            assert_eq!(facts.jump_factor(soul_sand), Some(1.0));
            assert_eq!(facts.jump_factor(honey), Some(0.5));
            assert_eq!(facts.is_solid_render(stone), Some(true));
            assert_eq!(facts.is_solid_render(glass), Some(false));
            assert_eq!(facts.propagates_skylight_down(glass), Some(true));
            assert_eq!(
                facts.propagates_skylight_down(state("minecraft:air")),
                Some(true)
            );
            assert_eq!(facts.propagates_skylight_down(stone), Some(false));
            assert_eq!(facts.is_air(state("minecraft:air")), Some(true));
            assert_eq!(facts.is_air(state("minecraft:cave_air")), Some(true));
            assert_eq!(facts.is_air(stone), Some(false));
            assert_eq!(facts.is_air(state("minecraft:short_grass")), Some(false));
            assert_eq!(facts.is_bonemealable(state("minecraft:wheat")), Some(true));
            assert_eq!(
                facts.is_bonemealable(state("minecraft:oak_sapling")),
                Some(true)
            );
            assert_eq!(
                facts.is_bonemealable(state("minecraft:grass_block")),
                Some(true)
            );
            assert_eq!(
                facts.is_bonemealable(state("minecraft:rooted_dirt")),
                Some(true)
            );
            assert_eq!(facts.is_bonemealable(stone), Some(false));
            assert_eq!(
                facts.is_bonemealable(state("minecraft:oak_planks")),
                Some(false)
            );
            let unknown: BlockState =
                mod_api::BlockStateRecord::new(stone.block(), u16::MAX).into();
            assert_eq!(facts.propagates_skylight_down(unknown), None);
            assert_eq!(facts.is_air(unknown), None);
            assert_eq!(facts.is_bonemealable(unknown), None);
            assert_eq!(
                game.block_state_propagates_skylight_down(horizon_world::registry::BlockStateId(
                    u32::MAX
                )),
                None
            );
            assert_eq!(
                game.block_state_is_air(horizon_world::registry::BlockStateId(u32::MAX)),
                None
            );
            assert_eq!(
                game.block_state_is_bonemealable(horizon_world::registry::BlockStateId(u32::MAX)),
                None
            );
            assert_eq!(facts.is_fire(state("minecraft:fire")), Some(true));
            assert_eq!(facts.is_fire(state("minecraft:soul_fire")), Some(true));
            assert_eq!(facts.is_fire(stone), Some(false));
            assert_eq!(facts.is_fire(state("minecraft:air")), Some(false));
            assert_eq!(facts.is_redstone_conductor(stone), Some(true));
            assert_eq!(facts.is_redstone_conductor(glass), Some(false));
            assert_eq!(
                facts.is_redstone_conductor(state("minecraft:air")),
                Some(false)
            );
            assert_eq!(facts.requires_correct_tool(obsidian), Some(true));
            assert_eq!(facts.requires_correct_tool(dirt), Some(false));
            // A wooden pickaxe mines stone's drops but not obsidian's (it needs diamond).
            let wooden = ItemStack::new("minecraft:wooden_pickaxe", 1)
                .try_into_api()
                .unwrap();
            assert_eq!(facts.is_correct_tool_for_drops(stone, &wooden), Some(true));
            assert_eq!(
                facts.is_correct_tool_for_drops(obsidian, &wooden),
                Some(false)
            );
            for fallable in [
                "minecraft:sand",
                "minecraft:red_sand",
                "minecraft:gravel",
                "minecraft:red_concrete_powder",
                "minecraft:anvil",
                "minecraft:chipped_anvil",
                "minecraft:damaged_anvil",
                "minecraft:dragon_egg",
                "minecraft:suspicious_sand",
                "minecraft:suspicious_gravel",
                "minecraft:pointed_dripstone",
            ] {
                assert_eq!(
                    facts.block_class(state(fallable), BlockClass::Fallable),
                    Some(true),
                    "{fallable} should be Fallable"
                );
            }
            for non_fallable in [
                "minecraft:stone",
                "minecraft:air",
                "minecraft:dirt",
                "minecraft:red_concrete",
            ] {
                assert_eq!(
                    facts.block_class(state(non_fallable), BlockClass::Fallable),
                    Some(false),
                    "{non_fallable} should not be Fallable"
                );
            }
            assert_eq!(
                facts.push_reaction(stone),
                Some(mod_api::PushReaction::PushPull)
            );
            assert_eq!(
                facts.push_reaction(state("minecraft:torch")),
                Some(mod_api::PushReaction::Popped)
            );
            assert_eq!(
                facts.enchant_power_bonus(state("minecraft:bookshelf")),
                Some(1.0)
            );
            assert_eq!(facts.enchant_power_bonus(stone), Some(0.0));

            // Light dampening: stone 15, water and leaves 1, glass and air 0.
            let water = state("minecraft:water");
            let leaves = state("minecraft:oak_leaves");
            let air = state("minecraft:air");
            assert_eq!(facts.light_dampening(stone), Some(15));
            assert_eq!(facts.light_dampening(water), Some(1));
            assert_eq!(facts.light_dampening(leaves), Some(1));
            assert_eq!(facts.light_dampening(glass), Some(0));
            assert_eq!(facts.light_dampening(air), Some(0));

            // Constant suffocation: stone and mud yes, glass/leaves/moving piston no,
            // shulker box needs a position so None.
            let mud = state("minecraft:mud");
            let moving_piston = state("minecraft:moving_piston");
            let shulker = state("minecraft:shulker_box");
            let piston_retracted = state("minecraft:piston");
            assert_eq!(facts.is_suffocating(stone), Some(true));
            assert_eq!(facts.is_suffocating(mud), Some(true));
            assert_eq!(facts.is_suffocating(glass), Some(false));
            assert_eq!(facts.is_suffocating(leaves), Some(false));
            assert_eq!(facts.is_suffocating(moving_piston), Some(false));
            assert_eq!(facts.is_suffocating(piston_retracted), Some(true));
            assert_eq!(facts.is_suffocating(shulker), None);

            // Spawn validity: stone yes, slab/glowstone no, leaves for ocelot/parrot,
            // ice for polar bear, magma for fire-immune mobs, non-mob entity None.
            let slab = state("minecraft:stone_slab");
            let magma = state("minecraft:magma_block");
            assert_eq!(facts.is_valid_spawn(stone, "minecraft:zombie"), Some(true));
            assert_eq!(facts.is_valid_spawn(slab, "minecraft:zombie"), Some(false));
            assert_eq!(
                facts.is_valid_spawn(glowstone, "minecraft:zombie"),
                Some(false)
            );
            assert_eq!(facts.is_valid_spawn(leaves, "minecraft:ocelot"), Some(true));
            assert_eq!(facts.is_valid_spawn(leaves, "minecraft:parrot"), Some(true));
            assert_eq!(
                facts.is_valid_spawn(leaves, "minecraft:zombie"),
                Some(false)
            );
            assert_eq!(
                facts.is_valid_spawn(ice, "minecraft:polar_bear"),
                Some(true)
            );
            assert_eq!(facts.is_valid_spawn(ice, "minecraft:zombie"), Some(false));
            assert_eq!(facts.is_valid_spawn(magma, "minecraft:blaze"), Some(true));
            assert_eq!(facts.is_valid_spawn(magma, "minecraft:zombie"), Some(false));
            assert_eq!(facts.is_valid_spawn(stone, "minecraft:arrow"), None);

            // Guest 12's hand: empty harvests dirt but not stone; a wooden pickaxe stone too.
            let player = game.player(12).unwrap();
            let hold = |game: &mut super::Game<'_>, stack: Option<ItemStack>| {
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |guest| guest.inventory[guest.selected] = stack)
                    .unwrap();
            };
            hold(game, None);
            assert_eq!(player.has_correct_tool_for_drops(game, dirt), Some(true));
            assert_eq!(player.has_correct_tool_for_drops(game, stone), Some(false));
            hold(game, Some(ItemStack::new("minecraft:wooden_pickaxe", 1)));
            assert_eq!(player.has_correct_tool_for_drops(game, stone), Some(true));
            assert_eq!(
                player.has_correct_tool_for_drops(game, obsidian),
                Some(false)
            );
        });
    }

    /// The acting player's tool rule reads the selected slot even while the off hand acts
    /// (`Player.hasCorrectToolForDrops` asks `Inventory.getSelectedItem`).
    #[test]
    #[ignore = "daily"]
    fn the_acting_players_tool_rule_reads_the_selected_slot_during_an_off_hand_use() {
        super::super::native_entity_refs::tests::with_game(|game| {
            use horizon_client::motion::PlayerMotion;
            use horizon_core::geometry::Vec3;

            game.options.dedicated = Some(Vec::new());
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(4.5, 64.0, 4.5)).unwrap());
            game.lan_acting_uuid = Some(123);
            game.lan_acting_entity = Some(0);
            game.lan_acting_name = Some("Miner".into());
            game.lan_acting_permission = Some(0);
            game.inventory[game.selected] = Some(ItemStack::new("minecraft:wooden_pickaxe", 1));
            game.offhand = Some(ItemStack::new("minecraft:stick", 1));
            game.hand = crate::game::Hand::Off;
            let player = game.native_acting_player().unwrap();
            let stone: BlockState = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap()
                .try_into_api()
                .unwrap();
            assert_eq!(player.has_correct_tool_for_drops(game, stone), Some(true));
        });
    }

    /// Stone conducts redstone and glass doesn't, read at a position of the level.
    #[test]
    #[ignore = "daily"]
    fn a_level_handle_reads_whether_a_block_conducts_redstone() {
        super::super::native_entity_refs::tests::with_game(|game| {
            use horizon_client::chunk::Chunk;
            use std::sync::Arc;

            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let registry = game.pack.assets.registry;
            game.world
                .set(5, 64, 5, registry.default_state("minecraft:stone").unwrap())
                .unwrap();
            game.world
                .set(6, 64, 5, registry.default_state("minecraft:glass").unwrap())
                .unwrap();
            let level = game.level(game.dim.id()).unwrap();
            assert_eq!(level.is_redstone_conductor(game, [5, 64, 5]), Some(true));
            assert_eq!(level.is_redstone_conductor(game, [6, 64, 5]), Some(false));
            // A chunk the level doesn't hold has no block to read.
            assert_eq!(level.is_redstone_conductor(game, [500, 64, 5]), None);

            // `LevelRef::state_is_suffocating`: tests a supplied state (not the stored block) at
            // a level position, consulting the shulker box block entity there when needed.
            use horizon_client::block_entity_anim::{Shulker, ShulkerStatus};
            let state = |name: &str| -> BlockState {
                registry
                    .default_state(name)
                    .unwrap()
                    .try_into_api()
                    .unwrap()
            };
            let stone = state("minecraft:stone");
            let glass = state("minecraft:glass");
            let shulker = state("minecraft:shulker_box");
            let pos = [7, 64, 5];

            // State-only read of a shulker box stays None (needs a position).
            assert_eq!(game.block_states().is_suffocating(shulker), None);

            // Supplied states over an air cell, without modifying the world.
            assert_eq!(level.state_is_suffocating(game, stone, pos), Some(true));
            assert_eq!(level.state_is_suffocating(game, glass, pos), Some(false));
            // No shulker block entity at `pos` counts as closed (`Blocks.shulkerBox`).
            assert_eq!(level.state_is_suffocating(game, shulker, pos), Some(true));

            // With a shulker box block entity at `pos`, only Closed suffocates; stone ignores it.
            for status in [
                ShulkerStatus::Closed,
                ShulkerStatus::Opening,
                ShulkerStatus::Opened,
                ShulkerStatus::Closing,
            ] {
                game.world.shulkers.insert(
                    pos,
                    Shulker {
                        status,
                        ..Default::default()
                    },
                );
                assert_eq!(
                    level.state_is_suffocating(game, shulker, pos),
                    Some(status == ShulkerStatus::Closed),
                );
                assert_eq!(level.state_is_suffocating(game, stone, pos), Some(true));
            }
            // Adjacent loaded cell with no shulker box block entity still counts as closed.
            assert_eq!(
                level.state_is_suffocating(game, shulker, [8, 64, 5]),
                Some(true)
            );
            // Unloaded chunk and out-of-height positions return None.
            assert_eq!(level.state_is_suffocating(game, stone, [500, 64, 5]), None);
            assert_eq!(level.state_is_suffocating(game, stone, [7, 1000, 5]), None);
        });
    }

    /// `PlayerRef::destroy_progress` matches digging that block for a supplied state, returns 0.0
    /// for unbreakable bedrock, differs between bare hand and pickaxe, ignores the offhand, and
    /// returns None for an unknown state or a dead player.
    #[test]
    #[ignore = "daily"]
    fn player_destroy_progress_matches_digging_for_supplied_state() {
        super::super::native_entity_refs::tests::with_game(|game| {
            use horizon_client::chunk::Chunk;
            use horizon_client::motion::PlayerMotion;
            use horizon_core::geometry::Vec3;
            use std::sync::Arc;

            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let mut body = PlayerMotion::new(game.motion, Vec3::new(4.5, 64.0, 4.5)).unwrap();
            body.ground.on_ground = true;
            game.player = Some(body);
            game.lan_acting_uuid = Some(123);
            game.lan_acting_entity = Some(0);
            game.lan_acting_name = Some("Miner".into());
            game.lan_acting_permission = Some(0);

            let registry = game.pack.assets.registry;
            let stone_id = registry.default_state("minecraft:stone").unwrap();
            let bedrock_id = registry.default_state("minecraft:bedrock").unwrap();
            let stone: BlockState = stone_id.try_into_api().unwrap();
            let bedrock: BlockState = bedrock_id.try_into_api().unwrap();
            let unknown = BlockState::from(mod_api::BlockStateRecord::new(stone.block(), u16::MAX));

            let stone_pos = [5, 64, 5];
            let air_pos = [6, 64, 5];
            game.world
                .set(stone_pos[0], stone_pos[1], stone_pos[2], stone_id)
                .unwrap();

            let level = game.level(game.dim.id()).unwrap();
            let player = game.native_acting_player().unwrap();

            // Iron pickaxe in selected slot (stick in offhand while offhand acts: selected slot wins).
            game.inventory[game.selected] = Some(ItemStack::new("minecraft:iron_pickaxe", 1));
            game.offhand = Some(ItemStack::new("minecraft:stick", 1));
            game.hand = crate::game::Hand::Off;

            let dig_progress = game.destroy_progress(stone_pos);
            let query_progress = player
                .destroy_progress(game, level, air_pos, stone)
                .expect("valid query");
            assert_eq!(query_progress, dig_progress);
            assert!(query_progress > 0.0);

            // Unbreakable state (bedrock) returns 0.0.
            assert_eq!(
                player.destroy_progress(game, level, air_pos, bedrock),
                Some(0.0)
            );

            // Bare hand differs from pickaxe on stone.
            game.inventory[game.selected] = None;
            let hand_progress = player
                .destroy_progress(game, level, air_pos, stone)
                .expect("bare hand query");
            assert!(hand_progress > 0.0);
            assert!(hand_progress < query_progress);

            // Unknown state returns None.
            assert_eq!(player.destroy_progress(game, level, air_pos, unknown), None);

            // Dead player returns None.
            game.player
                .as_mut()
                .unwrap()
                .set_health(0.0, false)
                .unwrap();
            assert_eq!(player.destroy_progress(game, level, air_pos, stone), None);
        });
    }

    /// A guest placed in another dimension is refused rather than measured against the active
    /// level's blocks (e.g. submerged-mining water checks).
    #[test]
    #[ignore = "daily"]
    fn player_destroy_progress_refuses_a_guest_in_another_dimension() {
        with_guests(|game| {
            let stone: BlockState = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap()
                .try_into_api()
                .unwrap();
            let level = game.level(game.dim.id()).unwrap();
            let guest = game.player(12).unwrap();
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| {
                    g.inventory[g.selected] = Some(ItemStack::new("minecraft:iron_pickaxe", 1));
                })
                .unwrap();
            assert!(
                guest
                    .destroy_progress(game, level, [5, 64, 5], stone)
                    .is_some_and(|p| p > 0.0)
            );
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| g.dimension = "minecraft:the_nether".into())
                .unwrap();
            assert_eq!(guest.destroy_progress(game, level, [5, 64, 5], stone), None);
        });
    }

    /// On a remote client the local player answers while alive and refuses once
    /// dead: `local_player` resolves by identity even after death on a remote
    /// server, so the dead case is refused explicitly, as on the server.
    #[test]
    #[ignore = "daily"]
    fn player_destroy_progress_on_a_remote_client_refuses_a_dead_local_player() {
        use crate::game::native_client_session::tests::logged_client;
        use crate::game::native_entity_refs::tests::with_client_game;
        use horizon_client::motion::PlayerMotion;
        use horizon_core::geometry::Vec3;

        with_client_game(|game| {
            let _server = logged_client(game);
            let mut body = PlayerMotion::new(game.motion, Vec3::new(4.5, 64.0, 4.5)).unwrap();
            body.ground.on_ground = true;
            game.player = Some(body);
            game.inventory[game.selected] = Some(ItemStack::new("minecraft:iron_pickaxe", 1));
            let stone: BlockState = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap()
                .try_into_api()
                .unwrap();
            let level = game.native_client_level().unwrap();
            let player = game.local_player().unwrap();
            assert!(
                player
                    .destroy_progress(game, level, [5, 64, 5], stone)
                    .is_some_and(|p| p > 0.0)
            );
            game.player
                .as_mut()
                .unwrap()
                .set_health(0.0, false)
                .unwrap();
            assert_eq!(
                player.destroy_progress(game, level, [5, 64, 5], stone),
                None
            );
        });
    }

    /// Neither the block's harvest part nor the global harvest and break-speed listeners
    /// can re-enter `PlayerRef::destroy_progress`.
    #[test]
    #[ignore = "daily"]
    fn player_destroy_progress_from_inside_hooks_returns_none() {
        use super::super::native_entity_refs::tests::{run_fresh_cases, with_game_at};
        use horizon_world::registry::BlockStateId;
        use mod_api::{BlockPart, HostSide, Registrar};
        use std::sync::Mutex;

        if run_fresh_cases(
            "game::native_block_state_reads::tests::player_destroy_progress_from_inside_hooks_returns_none",
            "HORIZON_DESTROY_PROGRESS_CHILD",
            &["game"],
        ) {
            return;
        }

        static ANSWERS: Mutex<Vec<(&str, Option<f32>)>> = Mutex::new(Vec::new());
        fn probe(hook: &'static str, host: HostSide<'_>, pos: [i32; 3], state: BlockState) {
            if let HostSide::Server(host) = host {
                let player = host.players().acting_player().unwrap();
                let level = player.level(host).unwrap();
                let answer = player.destroy_progress(host, level, pos, state);
                ANSWERS.lock().unwrap().push((hook, answer));
            }
        }

        struct HarvestPart;
        #[mod_api::horizon_part]
        impl BlockPart for HarvestPart {
            fn can_harvest_block(
                &self,
                host: HostSide<'_>,
                event: &mut mod_api::CanHarvestBlockEvent,
            ) {
                probe("can_harvest_block", host, event.pos, event.state);
            }
        }

        struct ReentrantProbe;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for ReentrantProbe {
            fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                let stone = r.block_key("minecraft:stone");
                r.block_part(stone, HarvestPart);
            }

            fn player_harvest_check(
                &self,
                host: HostSide<'_>,
                event: &mut mod_api::PlayerHarvestCheckEvent,
            ) {
                let state = BlockStateId(event.state).try_into_api().unwrap();
                probe("harvest_check", host, event.pos, state);
            }

            fn player_break_speed(
                &self,
                host: HostSide<'_>,
                event: &mut mod_api::PlayerBreakSpeedEvent,
            ) -> mod_api::Flow {
                let state = BlockStateId(event.state).try_into_api().unwrap();
                probe("break_speed", host, event.pos, state);
                mod_api::Flow::Continue
            }
        }

        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "reentrant_probe",
            Box::new(ReentrantProbe),
        )]
        .into();
        mod_platform::__private::install(mods.clone());
        crate::game::api_values::install_parts(&mods).unwrap();
        let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let root = crate::game::mods::content_root(&base, &Default::default())
            .unwrap()
            .prepared()
            .to_path_buf();
        with_game_at(root, |game| {
            use horizon_client::motion::PlayerMotion;
            use horizon_core::geometry::Vec3;

            game.options.dedicated = Some(Vec::new());
            let mut body = PlayerMotion::new(game.motion, Vec3::new(4.5, 64.0, 4.5)).unwrap();
            body.ground.on_ground = true;
            game.player = Some(body);
            game.lan_acting_uuid = Some(123);
            game.lan_acting_entity = Some(0);
            game.lan_acting_name = Some("Miner".into());
            game.lan_acting_permission = Some(0);
            game.inventory[game.selected] = Some(ItemStack::new("minecraft:iron_pickaxe", 1));

            let stone: BlockState = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap()
                .try_into_api()
                .unwrap();
            let level = game.level(game.dim.id()).unwrap();
            let player = game.native_acting_player().unwrap();

            let outer = player.destroy_progress(game, level, [5, 64, 5], stone);
            assert!(outer.is_some_and(|p| p > 0.0));
            assert_eq!(
                ANSWERS.lock().unwrap().as_slice(),
                &[
                    ("can_harvest_block", None),
                    ("harvest_check", None),
                    ("break_speed", None),
                ]
            );
        });
    }

    /// `BlockStates::collision` classifies fixed, contextual and positional shapes and answers
    /// `None` for an unknown state.
    #[test]
    #[ignore = "daily"]
    fn block_state_collision_classifies_fixed_contextual_and_positional() {
        with_guests(|game| {
            let registry = game.pack.assets.registry;
            let state = |name: &str| -> BlockState {
                registry
                    .default_state(name)
                    .unwrap()
                    .try_into_api()
                    .unwrap()
            };
            let facts = game.block_states();
            let stone = state("minecraft:stone");
            assert_eq!(
                facts.collision(stone),
                Some(mod_api::StateCollision::Fixed(vec![[
                    0.0, 0.0, 0.0, 1.0, 1.0, 1.0
                ]]))
            );
            assert_eq!(
                facts.collision(state("minecraft:air")),
                Some(mod_api::StateCollision::Fixed(Vec::new()))
            );
            assert_eq!(
                facts.collision(state("minecraft:stone_slab")),
                Some(mod_api::StateCollision::Fixed(vec![[
                    0.0, 0.0, 0.0, 1.0, 0.5, 1.0
                ]]))
            );
            match facts.collision(state("minecraft:oak_fence")) {
                Some(mod_api::StateCollision::Fixed(boxes)) => {
                    assert!(!boxes.is_empty());
                    assert!(boxes.iter().any(|b| b[4] == 1.5));
                }
                other => panic!("expected fixed fence collision, got {other:?}"),
            }
            match facts.collision(state("minecraft:scaffolding")) {
                Some(mod_api::StateCollision::Contextual(boxes)) => {
                    assert!(!boxes.is_empty());
                }
                other => panic!("expected contextual scaffolding collision, got {other:?}"),
            }
            assert_eq!(
                facts.collision(state("minecraft:powder_snow")),
                Some(mod_api::StateCollision::Contextual(Vec::new()))
            );
            assert_eq!(
                facts.collision(state("minecraft:water")),
                Some(mod_api::StateCollision::Contextual(Vec::new()))
            );
            for positional in [
                "minecraft:bamboo",
                "minecraft:pointed_dripstone",
                "minecraft:shulker_box",
                "minecraft:moving_piston",
            ] {
                assert_eq!(
                    facts.collision(state(positional)),
                    Some(mod_api::StateCollision::Positional),
                    "expected positional collision for {positional}"
                );
            }
            let unknown = mod_api::BlockStateRecord::new(stone.block(), u16::MAX).into();
            assert_eq!(facts.collision(unknown), None);
        });
    }

    /// `BlockStates::landing` reads vanilla's static `BlockBehaviour.Properties` landing values
    /// and answers `None` for an unknown state.
    #[test]
    #[ignore = "daily"]
    fn block_state_landing_reads_static_properties() {
        with_guests(|game| {
            let registry = game.pack.assets.registry;
            let state = |name: &str| -> BlockState {
                registry
                    .default_state(name)
                    .unwrap()
                    .try_into_api()
                    .unwrap()
            };
            let facts = game.block_states();
            let stone = state("minecraft:stone");
            assert_eq!(
                facts.landing(stone),
                Some(mod_api::BlockLanding::new(0.0, 0.0))
            );
            // Hay bale reduces fall damage via `HayBlock.fallOn`, not `Properties`.
            assert_eq!(
                facts.landing(state("minecraft:hay_block")),
                Some(mod_api::BlockLanding::new(0.0, 0.0))
            );
            assert_eq!(
                facts.landing(state("minecraft:slime_block")),
                Some(mod_api::BlockLanding::new(1.0, 0.0))
            );
            assert_eq!(
                facts.landing(state("minecraft:red_bed")),
                Some(mod_api::BlockLanding::new(0.75, 0.5))
            );
            assert_eq!(
                facts.landing(state("minecraft:shelf_mushroom")),
                Some(mod_api::BlockLanding::new(0.75, 0.5))
            );
            let unknown = mod_api::BlockStateRecord::new(stone.block(), u16::MAX).into();
            assert_eq!(facts.landing(unknown), None);
        });
    }

    /// `BlockStates::path_type` reads vanilla's static per-state `PathType` and answers `None`
    /// for an unknown state.
    #[test]
    #[ignore = "daily"]
    fn block_state_path_type_reads_static_classification() {
        with_guests(|game| {
            let registry = game.pack.assets.registry;
            let state = |name: &str| -> BlockState {
                registry
                    .default_state(name)
                    .unwrap()
                    .try_into_api()
                    .unwrap()
            };
            let facts = game.block_states();
            let stone = state("minecraft:stone");
            assert_eq!(facts.path_type(stone), Some(mod_api::PathType::Blocked));
            assert_eq!(
                facts.path_type(state("minecraft:air")),
                Some(mod_api::PathType::Open)
            );
            assert_eq!(
                facts.path_type(state("minecraft:oak_leaves")),
                Some(mod_api::PathType::Leaves)
            );
            assert_eq!(
                facts.path_type(state("minecraft:oak_fence")),
                Some(mod_api::PathType::Fence)
            );
            assert_eq!(
                facts.path_type(state("minecraft:water")),
                Some(mod_api::PathType::Water)
            );
            assert_eq!(
                facts.path_type(state("minecraft:lava")),
                Some(mod_api::PathType::Lava)
            );
            let unknown = mod_api::BlockStateRecord::new(stone.block(), u16::MAX).into();
            assert_eq!(facts.path_type(unknown), None);
        });
    }

    /// `BlockStates::poi_type` answers vanilla POI types (bed head -> home, bell -> meeting,
    /// lectern -> librarian), `None` for unclassified or unknown states, and includes states
    /// mods add to a POI type and custom profession workstations, without loading any chunk.
    #[test]
    #[ignore = "daily"]
    fn block_state_poi_type_reads_vanilla_and_mod_extensions() {
        super::super::native_entity_refs::tests::with_game(|game| {
            use horizon_world::poi::{PoiExtension, with_extensions};
            use mod_api::{BlockStateRecord, Identifier};

            let id = |s: &str| Identifier::parse(s).unwrap();
            let parse =
                |s: &str| -> BlockState { game.block_state_id(s).unwrap().try_into_api().unwrap() };
            let facts = game.block_states();

            let bed_head = parse("minecraft:red_bed[part=head]");
            let bed_foot = parse("minecraft:red_bed[part=foot]");
            let bell = parse("minecraft:bell");
            let lectern = parse("minecraft:lectern");
            let stone = parse("minecraft:stone");
            let unknown: BlockState = BlockStateRecord::new(stone.block(), u16::MAX).into();

            assert!(game.world.chunks.is_empty());
            assert_eq!(facts.poi_type(bed_head), Some(id("minecraft:home")));
            assert_eq!(facts.poi_type(bed_foot), None);
            assert_eq!(facts.poi_type(bell), Some(id("minecraft:meeting")));
            assert_eq!(facts.poi_type(lectern), Some(id("minecraft:librarian")));
            assert_eq!(facts.poi_type(stone), None);
            assert_eq!(facts.poi_type(unknown), None);

            let stone_world_state = game
                .pack
                .assets
                .registry
                .state(
                    game.pack
                        .assets
                        .registry
                        .default_state("minecraft:stone")
                        .unwrap(),
                )
                .unwrap()
                .clone();
            with_extensions(
                vec![PoiExtension {
                    state: stone_world_state,
                    poi: "minecraft:armorer".into(),
                }],
                |refusals| {
                    assert!(refusals.is_empty());
                    assert_eq!(
                        game.block_states().poi_type(stone),
                        Some(id("minecraft:armorer"))
                    );
                },
            );
            assert_eq!(game.block_states().poi_type(stone), None);

            // A remote join stages no `world_tables`, so the stations snapshot
            // never gains a mod profession's custom workstation POI. The
            // declarations collected for the remote join name it instead.
            game.mods.profession_declarations = std::sync::Arc::new(std::sync::OnceLock::new());
            game.mods
                .profession_declarations
                .set(vec![(
                    "test".into(),
                    mod_api::ProfessionDefinition {
                        key: mod_api::ProfessionKey(id("test:claimer")),
                        workstations: vec![mod_api::ProfessionWorkstation {
                            poi: mod_api::PoiKey(id("test:claimed")),
                            block: id("minecraft:stone"),
                            properties: Vec::new(),
                        }],
                        held_poi: Vec::new(),
                        acquirable_poi: vec![mod_api::PoiKey(id("test:claimed"))],
                        requested_items: Vec::new(),
                        secondary_blocks: Vec::new(),
                        work_sound: None,
                        trades: Vec::new(),
                    },
                )])
                .expect("fresh declarations lock");
            assert_eq!(
                game.block_states().poi_type(stone),
                Some(id("test:claimed"))
            );
            // Vanilla classification still wins over a workstation match.
            assert_eq!(
                game.block_states().poi_type(bed_head),
                Some(id("minecraft:home"))
            );
            assert_eq!(game.block_states().poi_type(unknown), None);
            assert!(game.world.chunks.is_empty());
        });
    }

    /// Host reads for `push_reaction` and `enchant_power_bonus`: stone and a popped block for
    /// reaction (served from the resolved cache with no chunk load or re-dispatch), bookshelf for
    /// power, a provider returning infinity passed through raw, and nested same-kind queries
    /// refused while either provider is active.
    #[test]
    #[ignore = "daily"]
    fn block_state_push_reaction_and_enchant_power_bonus_host_reads() {
        use super::super::native_entity_refs::tests::{run_fresh_cases, with_game_role};
        use horizon_core::position::BlockPos;
        use mod_api::{
            BlockPart, BlockStateRecord, EnchantPowerBonusEvent, Hooks, Host, ModEntry, Mods,
            PistonPushReactionEvent, PushReaction, Registrar,
        };
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        const CHILD: &str = "HORIZON_BLOCK_STATE_PUSH_ENCHANT_CHILD";
        if run_fresh_cases(
            "game::native_block_state_reads::tests::block_state_push_reaction_and_enchant_power_bonus_host_reads",
            CHILD,
            &["run"],
        ) {
            return;
        }

        static PUSH_CALLS: AtomicUsize = AtomicUsize::new(0);
        static PUSH_SAW_ACTIVE: AtomicBool = AtomicBool::new(false);
        static ENCHANT_SAW_ORIGIN: AtomicBool = AtomicBool::new(false);
        static ENCHANT_NESTED_REFUSED: AtomicBool = AtomicBool::new(false);
        static ENCHANT_CROSS_KIND_OK: AtomicBool = AtomicBool::new(false);

        struct PushProvider;
        #[mod_api::horizon_part]
        impl BlockPart for PushProvider {
            fn piston_push_reaction(
                &self,
                _: &mut PistonPushReactionEvent,
            ) -> Option<PushReaction> {
                PUSH_CALLS.fetch_add(1, Ordering::Relaxed);
                PUSH_SAW_ACTIVE.store(
                    super::Game::piston_push_reaction_active(),
                    Ordering::Relaxed,
                );
                Some(PushReaction::Immoveable)
            }
        }

        struct InfinityPowerProvider;
        #[mod_api::horizon_part]
        impl BlockPart for InfinityPowerProvider {
            fn enchant_power_bonus(&self, host: &dyn Host, event: &mut EnchantPowerBonusEvent) {
                let origin = mod_api::BlockPos::new(0, 0, 0);
                ENCHANT_SAW_ORIGIN.store(
                    event.pos == origin && event.table_pos == origin,
                    Ordering::Relaxed,
                );
                // Nested same-kind query must be refused while this provider is active.
                ENCHANT_NESTED_REFUSED.store(
                    host.block_states()
                        .enchant_power_bonus(event.state)
                        .is_none(),
                    Ordering::Relaxed,
                );
                // Cross-kind query remains allowed.
                ENCHANT_CROSS_KIND_OK.store(
                    host.block_states().push_reaction(event.state) == Some(PushReaction::PushPull),
                    Ordering::Relaxed,
                );
                event.power = f32::INFINITY;
            }
        }

        struct StateReadMod;
        #[mod_api::__subscriptions]
        impl Hooks for StateReadMod {
            fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                let gold = r.block_key("minecraft:gold_block");
                r.block_part(gold, PushProvider);
                let emerald = r.block_key("minecraft:emerald_block");
                r.block_part(emerald, InfinityPowerProvider);
            }
        }

        let mods: Mods = vec![ModEntry::new("state_read_test", Box::new(StateReadMod))].into();
        mod_platform::__private::install(mods.clone());
        crate::game::api_values::install_parts(&mods).unwrap();
        crate::entry::install_client_hooks();
        let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let root = crate::game::mods::content_root(&base, &Default::default())
            .unwrap()
            .prepared()
            .to_path_buf();
        with_game_role(
            root,
            crate::game::execution_role::ExecutionRole::Client,
            |game| {
                game.native_lifecycle
                    .begin_open(mod_api::Authority::RemoteClient);
                game.resolve_parts().unwrap();
                assert!(game.world.chunks.is_empty());

                let registry = game.pack.assets.registry;
                let state = |name: &str| -> BlockState {
                    registry
                        .default_state(name)
                        .unwrap()
                        .try_into_api()
                        .unwrap()
                };
                let stone = state("minecraft:stone");
                let torch = state("minecraft:torch");
                let gold = state("minecraft:gold_block");
                let bookshelf = state("minecraft:bookshelf");
                let emerald = state("minecraft:emerald_block");
                let unknown: BlockState = BlockStateRecord::new(stone.block(), u16::MAX).into();

                let calls_after_resolve = PUSH_CALLS.load(Ordering::Relaxed);
                assert!(calls_after_resolve >= 1);
                assert!(PUSH_SAW_ACTIVE.load(Ordering::Relaxed));

                let facts = game.block_states();
                assert_eq!(facts.push_reaction(stone), Some(PushReaction::PushPull));
                assert_eq!(facts.push_reaction(torch), Some(PushReaction::Popped));
                assert_eq!(facts.push_reaction(gold), Some(PushReaction::Immoveable));
                assert_eq!(facts.push_reaction(unknown), None);
                // Resolved cache served the read without running the provider again.
                assert_eq!(PUSH_CALLS.load(Ordering::Relaxed), calls_after_resolve);

                // A nested push_reaction query while a piston_push_reaction provider is active
                // is refused, and succeeds again once the provider returns.
                {
                    let _guard = super::Game::enter_piston_push_reaction_guard()
                        .expect("outer piston_push_reaction guard should enter");
                    assert_eq!(facts.push_reaction(stone), None);
                }
                assert_eq!(facts.push_reaction(stone), Some(PushReaction::PushPull));

                // Enchanting power: vanilla bookshelf, stone, unknown, and raw infinity provider.
                assert_eq!(facts.enchant_power_bonus(bookshelf), Some(1.0));
                assert_eq!(facts.enchant_power_bonus(stone), Some(0.0));
                assert_eq!(facts.enchant_power_bonus(unknown), None);
                let raw_emerald = facts
                    .enchant_power_bonus(emerald)
                    .expect("emerald_block should return raw provider answer");
                assert!(
                    raw_emerald.is_infinite() && raw_emerald.is_sign_positive(),
                    "expected +inf passed through raw, got {raw_emerald}"
                );
                assert!(ENCHANT_SAW_ORIGIN.load(Ordering::Relaxed));
                assert!(ENCHANT_NESTED_REFUSED.load(Ordering::Relaxed));
                assert!(ENCHANT_CROSS_KIND_OK.load(Ordering::Relaxed));

                // Table/particle path still sanitizes non-finite provider answers to own default.
                let emerald_id = registry.default_state("minecraft:emerald_block").unwrap();
                let origin = BlockPos::new(0, 0, 0);
                assert_eq!(game.enchant_power(emerald_id, origin, origin), 0.0);

                // Neither read loaded any chunks.
                assert!(game.world.chunks.is_empty());
            },
        );
    }
}
