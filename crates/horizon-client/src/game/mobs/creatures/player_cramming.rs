//! `LivingEntity.pushEntities`'s cramming damage for a server player (#20869).
use super::super::Game;
use horizon_client::{gamerules::vanilla::MAX_ENTITY_CRAMMING, scoreboard::pushable_by};
use horizon_core::random::RandomSource;

impl Game<'_> {
    /// `ServerPlayer.pushEntities` -> `LivingEntity.pushEntities`, its cramming check, for the
    /// player the server acts for: with `maxEntityCramming` or more pushable entities in its box
    /// (`Level.getPushableEntities`: mobs, other players, boats and minecarts the teams'
    /// collision rules let it push), a quarter of the ticks (`random.nextInt(4)`) hurt it by 6
    /// (`minecraft:cramming`) when as many of them ride nothing. `ServerPlayer` runs it only while
    /// the tick rate runs normally. The pushes themselves move only the server's copy, which the
    /// player's own moves overwrite, so they are left out.
    pub(in crate::game) fn player_cramming(&mut self) {
        if self.remote.is_some() || !self.clock.runs_normally() {
            return;
        }
        let limit = self.ui.rules.int_at(MAX_ENTITY_CRAMMING);
        if limit <= 0 {
            return;
        }
        let Some(own) = self.player.as_ref().map(|p| p.bounds()) else {
            return;
        };
        let own_team = self.player_team();
        // Each pushable entity in the box: whether it rides something (`isPassenger`).
        let mut riding = Vec::new();
        for m in self.mobs.iter() {
            if !m.removed
                && m.bounds().intersects(own)
                && m.pushable()
                && pushable_by(own_team, self.mob_team_of(m), true)
            {
                riding.push(m.extra.mount.is_some());
            }
        }
        if let Some(host) = self.lan.as_ref() {
            for g in host.hub.guests.iter() {
                // Player.isPushable: alive, not a spectator, and not on a ladder or vine
                // (`Player.onClimbable` is false while flying).
                let climbing =
                    !g.abilities.flying && g.motion.as_ref().is_some_and(|m| m.on_climbable);
                if Some(g.conn) != self.lan_acting
                    && host.hub.here(g)
                    && g.loaded
                    && !g.dead
                    && !g.spectator()
                    && !climbing
                    && g.bounds().intersects(own)
                    && pushable_by(own_team, self.score.board.players_team(&g.name), true)
                {
                    riding.push(g.vehicle.is_some());
                }
            }
        }
        let vehicle_team = |id: u32| {
            if self.score.board.teams.is_empty() {
                None
            } else {
                self.team_with_owner(id, || None)
            }
        };
        for b in self.boats.iter() {
            if b.bounds().intersects(own) && pushable_by(own_team, vehicle_team(b.id), true) {
                riding.push(false);
            }
        }
        for c in self.carts.iter() {
            if c.bounds().intersects(own) && pushable_by(own_team, vehicle_team(c.id), true) {
                riding.push(false);
            }
        }
        // `size > maxCramming - 1`, with `maxCramming` above 0.
        if (riding.len() as i64) < i64::from(limit) {
            return;
        }
        let Some(p) = self.player.as_mut() else {
            return;
        };
        if p.random.next_int_bound(4).unwrap_or(1) != 0 {
            return;
        }
        let counted = riding.iter().filter(|&&r| !r).count();
        if counted as i64 >= i64::from(limit) {
            self.hurt_player_by("minecraft:cramming", 6.0);
        }
    }
}
