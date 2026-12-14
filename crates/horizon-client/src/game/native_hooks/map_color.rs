use super::*;

impl Game<'_> {
    /// `IBlockExtension.getMapColor`: the map colour (`MapColor.id`, `0..=61`) `state` shows at
    /// `pos` in `dimension`. `color` starts at the state's own `MapColor` id, which its parts may
    /// change.
    #[inline(always)]
    pub(in crate::game) fn native_map_color(
        &self,
        dimension: LevelDimension,
        pos: BlockPos,
        state: BlockStateId,
        color: &mut u8,
    ) {
        self.fire_map_color(dimension, pos, state, color);
    }
}
