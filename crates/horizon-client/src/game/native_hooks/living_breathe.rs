use super::*;
use horizon_client::breathing::{AirStep, Breath};

impl Game<'_> {
    /// An entity's breathing this tick (`LivingBreatheEvent`, posted from
    /// `LivingEntity.baseTick` every tick on a server).
    #[inline(never)]
    pub(in crate::game) fn native_living_breathe(
        &mut self,
        entity: LivingRef,
        can_breathe: &mut bool,
        consume: &mut i32,
        refill: &mut i32,
    ) {
        self.fire_living_breathe(entity, can_breathe, consume, refill);
    }

    /// The listener and the check that accepts its writes share a transaction.
    /// Closing it may dispatch deferred joins, so check the same actor again
    /// before returning an answer to the suspended tick.
    fn fire_breathing(
        &mut self,
        id: u32,
        mut breath: Breath,
        eligible: impl Fn(&Self) -> bool,
    ) -> Option<Breath> {
        if !self.is_logical_server() {
            return Some(breath);
        }
        let entity = self.living(EntityRef::new(self.native_lifecycle.epoch()?, id))?;
        let dim = self.dim;
        let valid = |game: &Self| {
            game.dim == dim
                && game.native_lifecycle.epoch() == Some(entity.entity().epoch())
                && eligible(game)
        };
        mod_api::run_transaction(self, |game, _| {
            game.native_living_breathe(
                entity,
                &mut breath.can_breathe,
                &mut breath.consume,
                &mut breath.refill,
            );
            valid(game).then_some(()).ok_or(())
        })
        .ok()?;
        valid(self).then_some(breath)
    }

    pub(in crate::game) fn fire_mob_breathing(
        &mut self,
        index: usize,
        id: u32,
        step: AirStep,
    ) -> Option<Breath> {
        // A callback can reorder the list. Only search when the old slot
        // no longer holds the paused mob, and never accept a replacement.
        let mob = self.mobs.get(index).filter(|m| m.id == id)?;
        if !mob.alive() || mob.removed || mob.air != step.air {
            return None;
        }
        let join = mob.join;
        self.fire_breathing(id, step.breath, |game| {
            game.mobs
                .get(index)
                .filter(|m| m.id == id)
                .or_else(|| game.mobs.iter().find(|m| m.id == id))
                .is_some_and(|m| m.join == join && m.alive() && !m.removed && m.air == step.air)
        })
    }

    pub(in crate::game) fn fire_player_breathing(&mut self, step: AirStep) -> Option<Breath> {
        let id = self.player.as_ref()?.entity_id as u32;
        self.fire_breathing(id, step.breath, |game| {
            game.player.as_ref().is_some_and(|p| {
                p.entity_id as u32 == id && !p.health.dead_or_dying() && p.air == step.air
            })
        })
    }
}
