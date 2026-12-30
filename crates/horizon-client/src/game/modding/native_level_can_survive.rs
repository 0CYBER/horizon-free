//! Read-only `BlockState.canSurvive(level, pos)` query through `LevelRef::can_survive`, and
//! `BonemealableBlock.isValidBonemealTarget` through `LevelRef::is_valid_bonemeal_target`.
//!
//! Evaluates vanilla survival, both light layers (sky and block), support shapes, and
//! `BlockPart` callbacks (`can_survive`, `can_sustain_plant`, `may_place_on`, `fire_odds`)
//! against the addressed active or parked server level without mutating live state or
//! loading chunks.
use super::api_values::{TryIntoApi, TryIntoEngine};
use super::{Dim, Game};
use horizon_client::world::World;
use horizon_core::{
    dimension::Dimension as LevelDimension, geometry::Direction, position::BlockPos,
    random::LegacyRandom,
};
use horizon_world::{level::LevelAccess, registry::BlockStateId};
use mod_api::{LevelHost, LevelReadError, LevelRef};
use std::cell::Cell;

thread_local! {
    /// Prevents recursive re-entry into `level_can_survive` from Part callbacks.
    static CAN_SURVIVE_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

struct ReentryGuard;

impl ReentryGuard {
    fn enter() -> Option<Self> {
        CAN_SURVIVE_ACTIVE.with(|active| {
            if active.get() {
                None
            } else {
                active.set(true);
                Some(Self)
            }
        })
    }
}

impl Drop for ReentryGuard {
    fn drop(&mut self) {
        CAN_SURVIVE_ACTIVE.with(|active| active.set(false));
    }
}

/// Read-only view of one level: a server's (active or parked) for `LevelRef::can_survive`, or the
/// level in place on either side for `LevelRef::is_valid_bonemeal_target`.
struct SurvivalView<'g, 'a> {
    game: &'g Game<'a>,
    level: LevelRef,
    world: &'g World,
    ticks: &'g horizon_world::level::Ticks,
    dimension: LevelDimension,
    darken: i32,
    missing: Cell<bool>,
    /// `LevelAccess::random` requires a generator; survival reads draw none.
    random: LegacyRandom,
}

super::native_tags::impl_tags!(SurvivalView<'_, '_>, view, view.game.native_tag_items());

impl horizon_world::level::BlockEntityNeighbors for SurvivalView<'_, '_> {}

impl SurvivalView<'_, '_> {
    fn track(&self, x: i32, y: i32, z: i32) {
        if (self.world.shape.min_y..self.world.shape.max_y()).contains(&y)
            && !self.world.loaded(x, z)
        {
            self.missing.set(true);
        }
    }
}

impl LevelAccess for SurvivalView<'_, '_> {
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.track(pos.x, pos.y, pos.z);
        self.world.block(pos.x, pos.y, pos.z)
    }
    fn set_raw(&mut self, _pos: BlockPos, _state: BlockStateId) -> Option<BlockStateId> {
        None
    }
    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.world.loaded(pos.x, pos.z)
    }
    fn min_y(&self) -> i32 {
        self.world.shape.min_y
    }
    fn max_y(&self) -> i32 {
        self.world.shape.max_y()
    }
    fn random(&mut self) -> &mut LegacyRandom {
        &mut self.random
    }
    fn game_time(&self) -> i64 {
        self.world.game_time
    }
    fn block_light(&self, pos: BlockPos) -> i32 {
        self.track(pos.x, pos.y, pos.z);
        i32::from(self.world.light(pos.x, pos.y, pos.z) & 15)
    }
    fn sky_light(&self, pos: BlockPos) -> i32 {
        self.track(pos.x, pos.y, pos.z);
        i32::from(self.world.light(pos.x, pos.y, pos.z) >> 4)
    }
    fn sky_darken(&self) -> i32 {
        self.darken
    }
    fn dimension(&self) -> LevelDimension {
        self.dimension
    }
    fn infiniburn(&self) -> Option<&horizon_world::level::data::BlockSet> {
        self.world.infiniburn.as_deref()
    }
    fn block_tag_contains(&self, tag: &str, block: &str) -> Option<bool> {
        Some(self.game.items().block_in_tag(tag, block))
    }
    fn fluid_tag_contains(&self, tag: &str, fluid: &str) -> Option<bool> {
        Some(self.game.items().fluid_in_tag(tag, fluid))
    }
    fn shulker_is_closed(&self, pos: BlockPos) -> Option<bool> {
        self.track(pos.x, pos.y, pos.z);
        self.world
            .shulkers
            .get(&[pos.x, pos.y, pos.z])
            .map(|s| s.status == horizon_client::block_entity_anim::ShulkerStatus::Closed)
    }
    fn shulker_lid_progress(&self, pos: BlockPos) -> Option<f32> {
        self.track(pos.x, pos.y, pos.z);
        self.world
            .shulkers
            .get(&[pos.x, pos.y, pos.z])
            .map(|s| s.progress)
    }
    fn is_client_side(&self) -> bool {
        !self.game.is_logical_server()
    }
    fn is_valid_bonemeal_target(&self, pos: BlockPos, state: BlockStateId) -> Option<bool> {
        let hook = mod_api::HookId::IsValidBonemealTarget;
        if !super::api_values::block_state::block_listens(hook, state) {
            return None;
        }
        let state = state.try_into_api().ok()?;
        let side = if self.is_client_side() {
            mod_api::LevelSide::Client(self)
        } else {
            mod_api::LevelSide::Server(self)
        };
        let mut valid = None;
        mod_api::dispatch_is_valid_bonemeal_target(side, self.dimension, pos, state, &mut valid);
        valid
    }
    fn before_can_survive(
        &self,
        _ticks: &horizon_world::level::Ticks,
        pos: BlockPos,
        state: BlockStateId,
        survives: &mut Option<bool>,
    ) {
        if !super::api_values::block_state::block_listens(mod_api::HookId::CanSurvive, state) {
            return;
        }
        let Ok(state) = state.try_into_api() else {
            return;
        };
        mod_api::dispatch_can_survive(self, self.dimension, pos, state, survives);
    }
    fn before_can_sustain_plant(
        &self,
        state: BlockStateId,
        ground: BlockStateId,
        ground_pos: BlockPos,
        sustains: &mut Option<bool>,
    ) {
        if !super::api_values::block_state::block_listens(mod_api::HookId::CanSustainPlant, ground)
        {
            return;
        }
        let (Ok(state), Ok(ground)) = (state.try_into_api(), ground.try_into_api()) else {
            return;
        };
        mod_api::dispatch_can_sustain_plant(
            self,
            self.dimension,
            state,
            ground,
            ground_pos,
            sustains,
        );
    }
    fn before_may_place_on(
        &self,
        state: BlockStateId,
        ground: BlockStateId,
        ground_pos: BlockPos,
        may: &mut Option<bool>,
    ) {
        if !super::api_values::block_state::block_listens(mod_api::HookId::MayPlaceOn, state) {
            return;
        }
        let (Ok(state), Ok(ground)) = (state.try_into_api(), ground.try_into_api()) else {
            return;
        };
        mod_api::dispatch_may_place_on(self, self.dimension, state, ground, ground_pos, may);
    }
    fn before_fire_odds(
        &self,
        state: BlockStateId,
        pos: BlockPos,
        face: Direction,
        odds: &mut Option<(i32, i32)>,
    ) {
        if !super::api_values::block_state::block_listens(mod_api::HookId::FireOdds, state) {
            return;
        }
        let Ok(state) = state.try_into_api() else {
            return;
        };
        mod_api::dispatch_fire_odds(self, self.dimension, state, pos, face, odds);
    }
}

impl LevelHost for SurvivalView<'_, '_> {
    fn block_entity_data(&self, entity: mod_api::BlockEntityRef) -> Option<mod_api::Compound> {
        use mod_api::__private::game::Fields;
        let fields = entity.fields();
        if fields.level != self.level {
            return None;
        }
        let [x, y, z] = fields.position;
        self.track(x, y, z);
        self.game.block_entity_data(entity)
    }
    fn block_entity_data_at(&self, [x, y, z]: [i32; 3]) -> Option<mod_api::Compound> {
        self.track(x, y, z);
        let block = &self
            .game
            .pack
            .assets
            .registry
            .state(self.world.block(x, y, z))?
            .name;
        super::native_block_entity_refs::block_entity_data_at(self.world, block, [x, y, z])
    }
    fn block_state(&self, [x, y, z]: [i32; 3]) -> Option<mod_api::BlockState> {
        self.track(x, y, z);
        self.world.block(x, y, z).try_into_api().ok()
    }
    fn state_block(&self, state: mod_api::BlockState) -> Option<&str> {
        self.game
            .pack
            .assets
            .registry
            .state(state.try_into_engine(&()).ok()?)
            .map(|s| &*s.name)
    }
    fn state_property(&self, state: mod_api::BlockState, key: &str) -> Option<&str> {
        super::native_hooks::state_property(
            &self.game.pack.assets.registry,
            state.try_into_engine(&()).ok()?,
            key,
        )
    }
    fn block_state_id(&self, name: &str) -> Option<mod_api::BlockState> {
        self.game.block_state_id(name)?.try_into_api().ok()
    }
    fn block_state_default(&self, block: mod_api::BlockKey) -> Option<mod_api::BlockState> {
        self.game.block_state_default(block)?.try_into_api().ok()
    }
    fn state_string(&self, state: mod_api::BlockState) -> Option<String> {
        self.game
            .block_state_string(state.try_into_engine(&()).ok()?)
    }
    fn min_y(&self) -> i32 {
        self.world.shape.min_y
    }
    fn height(&self) -> i32 {
        self.world.shape.height
    }
    fn block_in_tag(&self, block: mod_api::BlockKey, tag: &str) -> Option<bool> {
        super::native_world_read::block_in_tag(block, tag)
    }
    fn tags(&self) -> &dyn mod_api::Tags {
        self
    }
    fn fluid_state(&self, [x, y, z]: [i32; 3]) -> Option<mod_api::FluidState> {
        self.track(x, y, z);
        self.world
            .is_loaded_at(x, y, z)
            .then(|| self.world.block(x, y, z))
            .and_then(|state| self.game.state_fluid_state(state))
    }
    fn state_fluid_state(&self, state: mod_api::BlockState) -> Option<mod_api::FluidState> {
        self.game
            .state_fluid_state(state.try_into_engine(&()).ok()?)
    }
    fn fluid_in_tag(&self, fluid: &str, tag: &str) -> Option<bool> {
        Some(super::native_world_read::fluid_in_tag(
            self.game.items(),
            fluid,
            tag,
        ))
    }
    fn state_with_property(
        &self,
        state: mod_api::BlockState,
        key: &str,
        value: &str,
    ) -> Option<mod_api::BlockState> {
        super::native_hooks::with_property(
            &self.game.pack.assets.registry,
            state.try_into_engine(&()).ok()?,
            key,
            value,
        )?
        .try_into_api()
        .ok()
    }
    fn brightness(&self, layer: mod_api::LightLayer, pos: [i32; 3]) -> i32 {
        self.track(pos[0], pos[1], pos[2]);
        super::native_level_refs::world_brightness(self.world, layer, pos)
    }
    fn raw_brightness(&self, pos: [i32; 3], sky_darken: i32) -> i32 {
        self.brightness(mod_api::LightLayer::Block, pos)
            .max(self.brightness(mod_api::LightLayer::Sky, pos) - sky_darken)
    }
    fn is_loaded(&self, [x, y, z]: [i32; 3]) -> bool {
        self.world.is_loaded_at(x, y, z)
    }
    fn is_raining_at(&self, pos: [i32; 3]) -> bool {
        self.track(pos[0], pos[1], pos[2]);
        self.game
            .level_is_raining_at(self.level, pos)
            .unwrap_or(false)
    }
    fn enabled_features(&self) -> mod_api::FeatureFlags {
        mod_api::FeatureFlags::new(self.game.enabled_feature_ids().clone())
    }
    fn try_signal(&self, pos: [i32; 3], direction: Direction) -> Option<i32> {
        Some(
            self.game
                .res
                .behaviours()
                .signals(self, self.ticks)
                .signal(BlockPos::new(pos[0], pos[1], pos[2]), direction),
        )
    }
    fn try_direct_signal(&self, pos: [i32; 3], direction: Direction) -> Option<i32> {
        Some(
            self.game
                .res
                .behaviours()
                .signals(self, self.ticks)
                .direct_signal(BlockPos::new(pos[0], pos[1], pos[2]), direction),
        )
    }
    fn try_direct_signal_to(&self, pos: [i32; 3]) -> Option<i32> {
        Some(
            self.game
                .res
                .behaviours()
                .signals(self, self.ticks)
                .direct_signal_to(BlockPos::new(pos[0], pos[1], pos[2])),
        )
    }
    fn try_best_neighbor_signal(&self, pos: [i32; 3]) -> Option<i32> {
        Some(
            self.game
                .res
                .behaviours()
                .signals(self, self.ticks)
                .best_neighbor_signal(BlockPos::new(pos[0], pos[1], pos[2])),
        )
    }
    fn try_has_neighbor_signal(&self, pos: [i32; 3]) -> Option<bool> {
        Some(
            self.game
                .res
                .behaviours()
                .signals(self, self.ticks)
                .has_neighbor_signal(BlockPos::new(pos[0], pos[1], pos[2])),
        )
    }
    fn collision_shape(&self, pos: [i32; 3]) -> Option<Vec<[f64; 6]>> {
        self.track(pos[0], pos[1], pos[2]);
        super::native_state_shapes::loaded_collision_boxes(self.world, self.game.collision, pos)
    }
}

impl Game<'_> {
    /// Read-only `BlockState.canSurvive(level, pos)` for `state` at `pos` in an active or
    /// parked server level, using both light layers and `BlockPart` callbacks.
    pub(super) fn level_can_survive_read(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Result<bool, LevelReadError> {
        if !self.is_logical_server() {
            return Err(LevelReadError::Unavailable);
        }
        if !self.level_handle_current(level) {
            return Err(LevelReadError::Stale);
        }
        let (world, ticks, dim) = if level.dimension() == self.dim.key() {
            (&self.world, &self.block_ticks, self.dim)
        } else {
            let parked = self
                .levels
                .parked_of(level.dimension_id())
                .ok_or(LevelReadError::Stale)?;
            (
                &parked.world,
                &parked.block_ticks,
                Dim::from_id(level.dimension_id()),
            )
        };
        if !world.is_loaded_at(pos[0], pos[1], pos[2])
            || self.pack.assets.registry.state(state).is_none()
        {
            return Err(LevelReadError::Unavailable);
        }
        let Some(_guard) = ReentryGuard::enter() else {
            return Err(LevelReadError::Unavailable);
        };
        let view = SurvivalView {
            game: self,
            level,
            world,
            ticks,
            dimension: dim.level(),
            darken: self.sky_darken_in(world, dim),
            missing: Cell::new(false),
            random: LegacyRandom::new(0),
        };
        let survives = self.res.behaviours().can_survive_read(
            &view,
            ticks,
            BlockPos::new(pos[0], pos[1], pos[2]),
            state,
        );
        if view.missing.get() {
            Err(LevelReadError::Unavailable)
        } else {
            Ok(survives)
        }
    }
    /// `BonemealableBlock.isValidBonemealTarget` for the block at `pos` of the level in place, the
    /// mods' hook included. None for a position that isn't loaded, a stale, parked or viewed
    /// level, and in a listener for a change that a later one has already replaced: the level no
    /// longer holds the block the listener sees.
    pub(super) fn level_is_valid_bonemeal_target(
        &self,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<bool> {
        let world = self.native_level_view_world(level)?;
        let seen = self.level_block_state(level, pos)?;
        if !std::ptr::eq(world, &self.world) || seen != world.block(pos[0], pos[1], pos[2]) {
            return None;
        }
        let mut view = SurvivalView {
            game: self,
            level,
            world,
            ticks: &self.block_ticks,
            dimension: self.dim.level(),
            darken: self.sky_darken_in(world, self.dim),
            missing: Cell::new(false),
            random: LegacyRandom::new(0),
        };
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        let client = !self.is_logical_server();
        let behaviours = self.res.behaviours();
        Some(
            behaviours
                .is_valid_bonemeal_target(&mut view, at, client)
                .is_valid(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::Dim;
    use super::super::api_values::TryIntoApi;
    use super::super::native_entity_refs::tests::with_game;
    use super::ReentryGuard;
    use crate::game::execution_role::ExecutionRole;
    use horizon_client::chunk::{Chunk, Light};
    use horizon_core::geometry::Direction;
    use mod_api::{
        BlockPart, CanSurviveEvent, FireOddsEvent, Hooks, LevelHost, LevelReadError, LevelRef,
        ModEntry, Registrar, WorldEpoch,
    };
    use std::sync::Arc;

    fn paint_light(world: &mut horizon_client::world::World, y: i32, sky: u8, block: u8) {
        let chunk = Arc::make_mut(world.chunks.get_mut(&(0, 0)).expect("loaded chunk"));
        let index = chunk.section_index(y).expect("section");
        Arc::make_mut(&mut chunk.sections[index]).light =
            Light::Uniform(((sky & 15) << 4) | (block & 15));
    }

    #[test]
    fn reentry_guard_rejects_nested_entry_and_restores_on_drop() {
        let outer = ReentryGuard::enter();
        assert!(outer.is_some());
        assert!(ReentryGuard::enter().is_none());
        drop(outer);
        assert!(ReentryGuard::enter().is_some());
    }

    #[test]
    #[ignore = "daily"]
    fn level_can_survive_checks_vanilla_support_both_light_layers_and_errors() {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let level = game.level(game.dim.id()).unwrap();
            let registry = &game.pack.assets.registry;
            let grass = registry.default_state("minecraft:grass_block").unwrap();
            let farmland = registry.default_state("minecraft:farmland").unwrap();
            let stone = registry.default_state("minecraft:stone").unwrap();
            let sapling = registry
                .default_state("minecraft:oak_sapling")
                .unwrap()
                .try_into_api()
                .unwrap();
            let wheat = registry
                .default_state("minecraft:wheat")
                .unwrap()
                .try_into_api()
                .unwrap();
            let air = registry.default_state("minecraft:air").unwrap();

            // Support rules and read-only guarantee.
            game.world.set(0, 64, 0, grass).unwrap();
            assert_eq!(level.can_survive(game, [0, 65, 0], sapling), Ok(true));
            assert_eq!(game.world.block(0, 65, 0), air);
            game.world.set(0, 64, 0, stone).unwrap();
            assert_eq!(level.can_survive(game, [0, 65, 0], sapling), Ok(false));

            // Both light layers: wheat requires raw_brightness >= 8 on farmland.
            game.world.set(0, 64, 0, farmland).unwrap();
            paint_light(&mut game.world, 65, 0, 0);
            assert_eq!(level.can_survive(game, [0, 65, 0], wheat), Ok(false));
            paint_light(&mut game.world, 65, 8, 0);
            assert_eq!(level.can_survive(game, [0, 65, 0], wheat), Ok(true));
            paint_light(&mut game.world, 65, 0, 8);
            assert_eq!(level.can_survive(game, [0, 65, 0], wheat), Ok(true));

            // Unavailable reads are distinct from Ok(false).
            assert_eq!(
                level.can_survive(game, [100, 65, 100], sapling),
                Err(LevelReadError::Unavailable)
            );
            assert!(!game.world.loaded(100, 100), "query must never load chunks");
            assert_eq!(
                level.can_survive(game, [0, 4000, 0], sapling),
                Err(LevelReadError::Unavailable)
            );
            assert_eq!(
                game.level_can_survive_read(
                    level,
                    [0, 65, 0],
                    horizon_world::registry::BlockStateId(u32::MAX)
                ),
                Err(LevelReadError::Unavailable)
            );

            // Stale handle returns Stale.
            let stale = LevelRef::new(WorldEpoch::new(9999), level.dimension());
            assert_eq!(
                stale.can_survive(game, [0, 65, 0], sapling),
                Err(LevelReadError::Stale)
            );

            // Client side returns Unavailable.
            let previous_role = game.options.execution_role;
            game.options.execution_role = ExecutionRole::Client;
            assert_eq!(
                level.can_survive(game, [0, 65, 0], sapling),
                Err(LevelReadError::Unavailable)
            );
            game.options.execution_role = previous_role;

            // Active re-entry guard returns Unavailable.
            let _active = ReentryGuard::enter().expect("guard");
            assert_eq!(
                level.can_survive(game, [0, 65, 0], sapling),
                Err(LevelReadError::Unavailable)
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn level_can_survive_runs_part_callbacks_and_reads_parked_levels() {
        struct DiamondSoilPart;
        #[mod_api::horizon_part]
        impl BlockPart for DiamondSoilPart {
            fn can_survive(
                &self,
                host: &dyn LevelHost,
                event: &mut CanSurviveEvent,
            ) -> Option<bool> {
                let below = host.block_state([event.pos.x, event.pos.y - 1, event.pos.z])?;
                let name = host.state_block(below)?;
                if name == "minecraft:diamond_block" {
                    Some(true)
                } else if name == "minecraft:obsidian" {
                    Some(false)
                } else if name == "minecraft:oak_stairs"
                    && host.state_property(below, "facing").is_some()
                {
                    // Exercises LevelHost::state_property on SurvivalView (the
                    // trait default panics); vanilla sapling-on-stairs is false.
                    Some(true)
                } else {
                    None
                }
            }
        }

        struct WestFlammableGlass;
        #[mod_api::horizon_part]
        impl BlockPart for WestFlammableGlass {
            fn fire_odds(
                &self,
                _: &dyn LevelHost,
                event: &mut FireOddsEvent,
            ) -> Option<(i32, i32)> {
                (event.face == Direction::West).then_some((5, 0))
            }
        }

        struct SurvivalPartsMod;
        #[mod_api::__subscriptions]
        impl Hooks for SurvivalPartsMod {
            fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                let sapling = r.block_key("minecraft:oak_sapling");
                r.block_part(sapling, DiamondSoilPart);
                let glass = r.block_key("minecraft:glass");
                r.block_part(glass, WestFlammableGlass);
            }
        }

        let mods: mod_api::Mods =
            vec![ModEntry::new("survival_parts", Box::new(SurvivalPartsMod))].into();
        crate::game::api_values::install_parts(&mods).unwrap();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let overworld = game.level(Dim::Overworld.id()).unwrap();
                let registry = &game.pack.assets.registry;
                let diamond = registry.default_state("minecraft:diamond_block").unwrap();
                let obsidian = registry.default_state("minecraft:obsidian").unwrap();
                let grass = registry.default_state("minecraft:grass_block").unwrap();
                let stone = registry.default_state("minecraft:stone").unwrap();
                let oak_stairs = registry.default_state("minecraft:oak_stairs").unwrap();
                let glass = registry.default_state("minecraft:glass").unwrap();
                let sapling = registry
                    .default_state("minecraft:oak_sapling")
                    .unwrap()
                    .try_into_api()
                    .unwrap();
                let fire = registry
                    .default_state("minecraft:fire")
                    .unwrap()
                    .try_into_api()
                    .unwrap();

                // Part explicit true overrides vanilla false (diamond_block).
                game.world.set(0, 64, 0, diamond).unwrap();
                assert_eq!(overworld.can_survive(game, [0, 65, 0], sapling), Ok(true));
                // Part explicit false overrides vanilla.
                game.world.set(0, 64, 0, obsidian).unwrap();
                assert_eq!(overworld.can_survive(game, [0, 65, 0], sapling), Ok(false));
                // Part None falls back to vanilla rule (grass true, stone false).
                game.world.set(0, 64, 0, grass).unwrap();
                assert_eq!(overworld.can_survive(game, [0, 65, 0], sapling), Ok(true));
                game.world.set(0, 64, 0, stone).unwrap();
                assert_eq!(overworld.can_survive(game, [0, 65, 0], sapling), Ok(false));
                // Part reads a state property through SurvivalView; vanilla
                // sapling-on-stairs is false, so only the Part can say true.
                game.world.set(0, 64, 0, oak_stairs).unwrap();
                assert_eq!(overworld.can_survive(game, [0, 65, 0], sapling), Ok(true));

                // Face-sensitive fire_odds Part callback works through can_survive.
                game.world
                    .set(0, 64, 0, registry.default_state("minecraft:air").unwrap())
                    .unwrap();
                assert_eq!(
                    overworld.can_survive(game, [0, 65, 0], fire),
                    Err(LevelReadError::Unavailable)
                );
                assert!(!game.world.loaded(-1, 0));
                game.world.set(2, 65, 1, glass).unwrap();
                assert_eq!(overworld.can_survive(game, [1, 65, 1], fire), Ok(true));
                assert_eq!(overworld.can_survive(game, [3, 65, 1], fire), Ok(false));

                // Parked server level reads its own blocks in both vanilla and Part callbacks.
                assert!(game.enter_command_level(Dim::Nether).is_some());
                assert_eq!(game.dim, Dim::Nether);
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                game.world.set(0, 64, 0, stone).unwrap();
                let nether = game.level(Dim::Nether.id()).unwrap();
                // Put diamond in parked Overworld while Nether has stone at (0, 64, 0).
                game.levels
                    .parked_world_mut_of(Dim::Overworld.id())
                    .unwrap()
                    .set(0, 64, 0, diamond)
                    .unwrap();
                assert_eq!(nether.can_survive(game, [0, 65, 0], sapling), Ok(false));
                assert_eq!(overworld.can_survive(game, [0, 65, 0], sapling), Ok(true));
            });
        });
    }
}
