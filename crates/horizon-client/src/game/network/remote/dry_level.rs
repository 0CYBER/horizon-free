use super::*;

/// A read-only scratch level over a live `LevelAccess`: reads and read-only
/// Part queries forward to the underlying level, while block writes, random
/// draws, and emitted sounds stay local and are dropped.
pub(in crate::game) struct DryLevel<'w> {
    base: &'w dyn horizon_world::level::LevelAccess,
    max_y: i32,
    pub(super) changed: HashMap<horizon_core::position::BlockPos, BlockStateId>,
    order: Vec<horizon_core::position::BlockPos>,
    random: horizon_core::random::LegacyRandom,
    /// The sounds the use plays (a door's creak).
    pub(super) sounds: Vec<DrySound>,
}

impl<'w> DryLevel<'w> {
    pub(in crate::game) fn new(base: &'w dyn horizon_world::level::LevelAccess) -> Self {
        Self {
            base,
            max_y: base.max_y(),
            changed: HashMap::new(),
            order: Vec::new(),
            random: horizon_core::random::LegacyRandom::new(0),
            sounds: Vec::new(),
        }
    }

    /// Override the upper build ceiling (for example, a dimension's logical
    /// build height) used by companion-cell placement checks.
    pub(in crate::game) fn with_max_y(mut self, max_y: i32) -> Self {
        self.max_y = max_y;
        self
    }

    pub(super) fn into_changes(self) -> DryChanges {
        self.order
            .into_iter()
            .filter_map(|pos| self.changed.get(&pos).map(|&state| (pos, state)))
            .collect()
    }
}

impl horizon_world::level::BlockEntityNeighbors for DryLevel<'_> {}

impl horizon_world::level::LevelAccess for DryLevel<'_> {
    fn infiniburn(&self) -> Option<&horizon_world::level::data::BlockSet> {
        self.base.infiniburn()
    }
    fn block_tag_contains(&self, tag: &str, block: &str) -> Option<bool> {
        self.base.block_tag_contains(tag, block)
    }
    fn fluid_tag_contains(&self, tag: &str, fluid: &str) -> Option<bool> {
        self.base.fluid_tag_contains(tag, fluid)
    }
    fn cake_can_eat(&self, vanilla: bool) -> bool {
        self.base.cake_can_eat(vanilla)
    }
    fn within_world_border(&self, pos: horizon_core::position::BlockPos) -> bool {
        self.base.within_world_border(pos)
    }
    fn redstone_experiments(&self) -> bool {
        self.base.redstone_experiments()
    }
    fn mod_fluid_rules(
        &self,
        pos: horizon_core::position::BlockPos,
        fluid: horizon_world::fluid::ModFluid,
        registered: horizon_world::fluid::ModFluidRules,
    ) -> horizon_world::fluid::ModFluidRules {
        self.base.mod_fluid_rules(pos, fluid, registered)
    }
    fn has_water_ticket(&self, pos: horizon_core::position::BlockPos) -> bool {
        self.base.has_water_ticket(pos)
    }
    fn has_signal_source_hook(&self) -> bool {
        self.base.has_signal_source_hook()
    }
    fn adjust_signal_source(&self, state: BlockStateId, vanilla: bool) -> bool {
        self.base.adjust_signal_source(state, vanilla)
    }
    fn has_weak_power_hook(&self) -> bool {
        self.base.has_weak_power_hook()
    }
    fn adjust_should_check_weak_power(
        &self,
        pos: horizon_core::position::BlockPos,
        state: BlockStateId,
        direction: horizon_core::geometry::Direction,
        vanilla: bool,
    ) -> bool {
        self.base
            .adjust_should_check_weak_power(pos, state, direction, vanilla)
    }
    fn has_rail_hook(&self) -> bool {
        self.base.has_rail_hook()
    }
    fn adjust_rail_direction(
        &self,
        pos: horizon_core::position::BlockPos,
        state: BlockStateId,
        vanilla: horizon_world::level::RailShape,
    ) -> horizon_world::level::RailShape {
        self.base.adjust_rail_direction(pos, state, vanilla)
    }
    fn adjust_rail_can_make_slopes(
        &self,
        pos: horizon_core::position::BlockPos,
        state: BlockStateId,
        vanilla: bool,
    ) -> bool {
        self.base.adjust_rail_can_make_slopes(pos, state, vanilla)
    }
    fn adjust_rail_flexible(
        &self,
        pos: horizon_core::position::BlockPos,
        state: BlockStateId,
        vanilla: bool,
    ) -> bool {
        self.base.adjust_rail_flexible(pos, state, vanilla)
    }
    fn adjust_rail_valid_shape(
        &self,
        state: BlockStateId,
        shape: horizon_world::level::RailShape,
        vanilla: bool,
    ) -> bool {
        self.base.adjust_rail_valid_shape(state, shape, vanilla)
    }
    fn has_redstone_wire_connection_hook(&self) -> bool {
        self.base.has_redstone_wire_connection_hook()
    }
    fn adjust_should_redstone_wire_connect_to(
        &self,
        pos: horizon_core::position::BlockPos,
        state: BlockStateId,
        direction: Option<horizon_core::geometry::Direction>,
        vanilla: bool,
    ) -> bool {
        self.base
            .adjust_should_redstone_wire_connect_to(pos, state, direction, vanilla)
    }
    fn has_connection_hook(&self) -> bool {
        self.base.has_connection_hook()
    }
    fn adjust_can_be_connected_to(
        &self,
        kind: horizon_core::connection_kind::ConnectionKind,
        pos: horizon_core::position::BlockPos,
        state: BlockStateId,
        connector: BlockStateId,
        direction: horizon_core::geometry::Direction,
        face_solid: bool,
        vanilla: bool,
    ) -> bool {
        self.base
            .adjust_can_be_connected_to(kind, pos, state, connector, direction, face_solid, vanilla)
    }
    fn adjust_connects_to(
        &self,
        kind: horizon_core::connection_kind::ConnectionKind,
        pos: horizon_core::position::BlockPos,
        state: BlockStateId,
        neighbour: BlockStateId,
        direction: horizon_core::geometry::Direction,
        face_solid: bool,
        vanilla: bool,
    ) -> bool {
        self.base
            .adjust_connects_to(kind, pos, state, neighbour, direction, face_solid, vanilla)
    }
    fn adjust_signal(
        &self,
        pos: horizon_core::position::BlockPos,
        state: BlockStateId,
        direction: horizon_core::geometry::Direction,
        direct: bool,
        vanilla: i32,
    ) -> i32 {
        self.base
            .adjust_signal(pos, state, direction, direct, vanilla)
    }
    fn adjust_has_analog_output(&self, state: BlockStateId, vanilla: bool) -> bool {
        self.base.adjust_has_analog_output(state, vanilla)
    }
    fn adjust_analog_output(
        &self,
        pos: horizon_core::position::BlockPos,
        state: BlockStateId,
        direction: horizon_core::geometry::Direction,
        vanilla: i32,
    ) -> i32 {
        self.base
            .adjust_analog_output(pos, state, direction, vanilla)
    }
    /// The guess runs as its live level would, whose side knows the mods' switches.
    fn template_suppressed(&self, state: BlockStateId) -> bool {
        self.base.template_suppressed(state)
    }
    fn before_can_sustain_plant(
        &self,
        state: BlockStateId,
        ground: BlockStateId,
        ground_pos: horizon_core::position::BlockPos,
        sustains: &mut Option<bool>,
    ) {
        self.base
            .before_can_sustain_plant(state, ground, ground_pos, sustains);
    }
    fn before_may_place_on(
        &self,
        state: BlockStateId,
        ground: BlockStateId,
        ground_pos: horizon_core::position::BlockPos,
        may: &mut Option<bool>,
    ) {
        self.base
            .before_may_place_on(state, ground, ground_pos, may);
    }
    fn before_fire_odds(
        &self,
        state: BlockStateId,
        pos: horizon_core::position::BlockPos,
        face: horizon_core::geometry::Direction,
        odds: &mut Option<(i32, i32)>,
    ) {
        self.base.before_fire_odds(state, pos, face, odds);
    }
    fn before_is_fire_source(
        &self,
        state: BlockStateId,
        pos: horizon_core::position::BlockPos,
        source: &mut Option<bool>,
    ) {
        self.base.before_is_fire_source(state, pos, source);
    }
    fn before_smoke_source(&self, state: BlockStateId, smoke: &mut Option<bool>) {
        self.base.before_smoke_source(state, smoke);
    }
    fn item_frame_analog_output(
        &self,
        pos: horizon_core::position::BlockPos,
        facing: horizon_core::geometry::Direction,
    ) -> Option<i32> {
        self.base.item_frame_analog_output(pos, facing)
    }
    fn block_entity_signal(
        &self,
        pos: horizon_core::position::BlockPos,
        state: BlockStateId,
        direction: horizon_core::geometry::Direction,
    ) -> i32 {
        if self.changed.contains_key(&pos) {
            return 0;
        }
        self.base.block_entity_signal(pos, state, direction)
    }
    fn emit(&mut self, event: horizon_world::level::LevelEvent) {
        if let horizon_world::level::LevelEvent::Sound {
            pos,
            sound,
            volume,
            pitch,
        } = event
        {
            self.sounds.push((pos, sound, volume, pitch));
        }
    }
    fn block_state(&self, pos: horizon_core::position::BlockPos) -> BlockStateId {
        self.changed
            .get(&pos)
            .copied()
            .unwrap_or_else(|| self.base.block_state(pos))
    }
    fn set_raw(
        &mut self,
        pos: horizon_core::position::BlockPos,
        state: BlockStateId,
    ) -> Option<BlockStateId> {
        let previous = self.block_state(pos);
        if !self.changed.contains_key(&pos) {
            self.order.push(pos);
        }
        self.changed.insert(pos, state);
        Some(previous)
    }
    fn is_loaded(&self, pos: horizon_core::position::BlockPos) -> bool {
        self.base.is_loaded(pos)
    }
    /// `Level.isClientSide`: the preview keeps its live level's side.
    fn is_client_side(&self) -> bool {
        self.base.is_client_side()
    }
    /// A block this guess changed has no block entity left, so it reads as a
    /// missing one; every other position asks the level it stands in for.
    fn shulker_is_closed(&self, pos: horizon_core::position::BlockPos) -> Option<bool> {
        if self.changed.contains_key(&pos) {
            return None;
        }
        self.base.shulker_is_closed(pos)
    }
    fn shulker_lid_progress(&self, pos: horizon_core::position::BlockPos) -> Option<f32> {
        if self.changed.contains_key(&pos) {
            return None;
        }
        self.base.shulker_lid_progress(pos)
    }
    fn min_y(&self) -> i32 {
        self.base.min_y()
    }
    fn max_y(&self) -> i32 {
        self.max_y
    }
    fn world_surface(&self, x: i32, z: i32) -> i32 {
        self.base.world_surface(x, z)
    }
    fn precipitation(
        &self,
        pos: horizon_core::position::BlockPos,
    ) -> Option<horizon_world::level::Precipitation> {
        self.base.precipitation(pos)
    }
    fn is_raining_at(&self, pos: horizon_core::position::BlockPos) -> bool {
        self.base.is_raining_at(pos)
    }
    fn biome_name(&self, pos: horizon_core::position::BlockPos) -> Option<&str> {
        self.base.biome_name(pos)
    }
    fn biome_temperature(
        &self,
        pos: horizon_core::position::BlockPos,
    ) -> Option<horizon_world::worldgen::biome_temperature::BiomeTemperatureSettings> {
        self.base.biome_temperature(pos)
    }
    fn world_seed(&self) -> i64 {
        self.base.world_seed()
    }
    fn day_time(&self) -> i64 {
        self.base.day_time()
    }
    fn game_rules(&self) -> horizon_world::level::GameRules {
        self.base.game_rules()
    }
    fn difficulty(&self) -> i32 {
        self.base.difficulty()
    }
    fn block_light(&self, pos: horizon_core::position::BlockPos) -> i32 {
        self.base.block_light(pos)
    }
    fn sky_light(&self, pos: horizon_core::position::BlockPos) -> i32 {
        self.base.sky_light(pos)
    }
    fn sky_darken(&self) -> i32 {
        self.base.sky_darken()
    }
    fn sun_angle(&self, pos: horizon_core::position::BlockPos) -> f32 {
        self.base.sun_angle(pos)
    }
    fn is_raining(&self) -> bool {
        self.base.is_raining()
    }
    fn is_thundering(&self) -> bool {
        self.base.is_thundering()
    }
    fn dimension(&self) -> crate::game::LevelDimension {
        self.base.dimension()
    }
    fn is_unobstructed(&self, pos: horizon_core::position::BlockPos, state: BlockStateId) -> bool {
        self.base.is_unobstructed(pos, state)
    }
    fn creaking_active(&self, pos: horizon_core::position::BlockPos) -> Option<bool> {
        self.base.creaking_active(pos)
    }
    fn random(&mut self) -> &mut horizon_core::random::LegacyRandom {
        &mut self.random
    }
    /// A mod block's answer whether it may be replaced is read-only: the preview
    /// asks the live level, so the block goes where the server puts it.
    fn before_can_be_replaced(
        &self,
        ticks: &horizon_world::level::Ticks,
        pos: horizon_core::position::BlockPos,
        state: BlockStateId,
        context: &horizon_world::level::PlacementContext,
        replaceable: &mut Option<bool>,
    ) {
        self.base
            .before_can_be_replaced(ticks, pos, state, context, replaceable);
    }
    /// A mod's placement-state answer is read-only: the preview asks the live
    /// level it stands in for so dry `BlockItem` placement matches the server.
    #[allow(clippy::option_option)]
    fn before_state_for_placement(
        &self,
        ticks: &horizon_world::level::Ticks,
        state: BlockStateId,
        context: &horizon_world::level::PlacementContext,
        fluid: horizon_world::fluid::FluidState,
        answer: &mut Option<Option<BlockStateId>>,
    ) {
        self.base
            .before_state_for_placement(ticks, state, context, fluid, answer);
    }
    /// A mod's survival rule is read-only: the preview asks the live level it
    /// stands in for so dry `BlockItem` placement respects survival refusals.
    fn before_can_survive(
        &self,
        ticks: &horizon_world::level::Ticks,
        pos: horizon_core::position::BlockPos,
        state: BlockStateId,
        survives: &mut Option<bool>,
    ) {
        self.base.before_can_survive(ticks, pos, state, survives);
    }
    /// A mod's bone meal answer is read, never grown here: the preview asks
    /// the level it stands in for, as `isValidBonemealTarget` is read on both
    /// sides.
    fn is_valid_bonemeal_target(
        &self,
        pos: horizon_core::position::BlockPos,
        state: BlockStateId,
    ) -> Option<bool> {
        self.base.is_valid_bonemeal_target(pos, state)
    }
    fn game_time(&self) -> i64 {
        self.base.game_time()
    }
}
