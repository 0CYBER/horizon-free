//! Apply a hoglin broadcast after its vanilla target selection and mod approval.
use super::{Game, Vec3, Who};

impl Game<'_> {
    pub(super) fn hoglin_attack_target(&mut self, mob: u32, target: Who, player: Option<u32>) {
        let places: Vec<(u32, Vec3)> = self
            .mobs
            .iter()
            .filter(|m| m.alive())
            .map(|m| (m.id, m.position))
            .collect();
        let current_player = self
            .lan
            .as_ref()
            .and_then(|host| host.mob_players.get(&mob).copied());
        let position = |who: Who, current: bool| match who {
            Who::Mob(id) => places.iter().find(|(i, _)| *i == id).map(|(_, p)| *p),
            Who::Player => {
                let connection = if current { current_player } else { player };
                let id = u32::try_from(self.player_entity_id_by_connection(connection)?).ok()?;
                let epoch = self.native_lifecycle.epoch()?;
                let p = self.entity_position(mod_api::EntityRef::new(epoch, id))?;
                Some(Vec3::new(p[0], p[1], p[2]))
            }
        };
        let Some(receiver) = self.mobs.iter().find(|m| m.id == mob) else {
            return;
        };
        let current = receiver.ai.target;
        // `receive_attack_target` returns the tag `Who::Player` for either
        // side, so the tag alone does not say which player won: it kept
        // the current target only when that target is strictly nearer
        // (`getTargetNearestMe` keeps the current one only then).
        let current_nearer = match current {
            Some(current) => match (position(current, true), position(target, false)) {
                (Some(now), Some(new)) => {
                    receiver.distance_sqr(now) < receiver.distance_sqr(new)
                }
                _ => false,
            },
            None => false,
        };
        let Some(target) =
            horizon_client::mobs::piglin::receive_attack_target(receiver, target, position)
        else {
            return;
        };
        // `HoglinAi.setAttackTarget` erases `BREED_TARGET` (the love timer
        // itself keeps running) on every non-pacified broadcast, even when
        // the nearest target is the current one and the target itself does
        // not change. A changed target erases it only once the target
        // change itself is accepted, as a cancelled proposal leaves the
        // walk alone. `Who::Player` is a tag, not an identity: an incoming
        // player bound to a different connection is a changed target only
        // when it won the comparison; a losing one (like a losing mob
        // against a current player) leaves the current binding alone.
        let unchanged = Some(target) == current
            && (current_nearer || !matches!(target, Who::Player) || player == current_player);
        if unchanged {
            if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                horizon_client::mobs::piglin::forget_breed_target(m);
            }
        } else if self.set_event_ai_target(mob, Some(target), player)
            && let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob)
        {
            horizon_client::mobs::piglin::forget_breed_target(m);
        }
    }
}
