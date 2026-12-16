use super::*;

impl GameLevel<'_> {
    /// On an authoritative server, the big dripleaf `state` at `pos` is about to take `tilt`
    /// because of `entity`: `unstable` under one standing on it
    /// (`BigDripleafBlock.entityInside`), `full` from a projectile (`onProjectileHit`). Set
    /// `cancel` to leave it as it is.
    #[inline(always)]
    pub(in crate::game) fn native_big_dripleaf_tilt(
        &self,
        dimension: LevelDimension,
        pos: BlockPos,
        state: BlockStateId,
        entity: EntityRef,
        tilt: &str,
        cancel: &mut bool,
    ) {
        self.fire_big_dripleaf_tilt(dimension, pos, state, entity, tilt, cancel);
    }
    /// `allow_big_dripleaf_tilt`: the `big_dripleaf_tilt` hook's cancel. A client's copy of the
    /// level asks no mod.
    pub(in crate::game) fn big_dripleaf_tilt_allowed(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        tilt: &str,
        entity: u32,
    ) -> bool {
        let mut cancel = false;
        if self.native_authoritative
            && mod_api::__private::listened(mod_api::HookId::BigDripleafTilt)
            && let Some(level) = self.api_level
        {
            let entity = EntityRef::new(level.epoch(), entity);
            self.native_big_dripleaf_tilt(self.dimension, pos, state, entity, tilt, &mut cancel);
        }
        !cancel
    }
}
