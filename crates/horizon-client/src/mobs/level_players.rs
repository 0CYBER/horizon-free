//! `Level.players()` in a mob's tick.
//!
//! The mob code names one player, the tick's (`Who::Player`,
//! `MobWorld::selected_player`). Vanilla's goals and sensors scan every player
//! of the level instead: `EntityGetter.getNearestPlayer(TargetingConditions,
//! ...)`, `getNearbyPlayers`, `level.players()`. These helpers do the same over
//! the tick's [`PlayerSelection`](super::player_selection::PlayerSelection),
//! which the mob ticks build whenever two players or more share the level.
//!
//! A goal that only reads a player (it looks at them, follows them, gives them
//! an effect) keeps a [`PlayerKey`] and reads that player's view. A choice that
//! becomes the mob's `Who::Player` (a target, a brain memory) switches the
//! tick's player ([`MobWorld::see_player`]), and the mob ticks keep the mob on
//! that player for the next ticks.
use super::{Mob, MobEvent, MobWorld, PlayerView, Who};
use horizon_core::geometry::Vec3;

/// A player of the mob tick's level, by entity id; no id is the only player
/// of a view that keeps no identity (as most unit tests build one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerKey(pub Option<u32>);

/// How long a brain sensor's choice of player holds (`player_hold`): its
/// 20-tick scan, and one more so the next scan finds it in place.
pub const SENSOR_HOLD: i32 = 21;

/// What a `PlayerSensor` scan found ([`MobWorld::sense_players`]): whether
/// `Who::Player` goes in its memories.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SensedPlayers {
    /// `NEAREST_PLAYERS`.
    pub near: bool,
    /// `NEAREST_VISIBLE_PLAYER`.
    pub visible: bool,
    /// `NEAREST_VISIBLE_ATTACKABLE_PLAYER(S)`.
    pub attackable: bool,
}

impl MobWorld<'_> {
    /// Every player of the level (`Level.players()`), in its order.
    pub fn level_players(&self) -> impl Iterator<Item = (PlayerKey, &PlayerView)> + '_ {
        let (many, one) = match self.player_selection {
            Some(selection) => (Some(selection.players().iter()), None),
            None => (
                None,
                self.player
                    .as_ref()
                    .map(|view| (PlayerKey(self.player_identity.map(|(_, id)| id)), view)),
            ),
        };
        many.into_iter()
            .flatten()
            .map(|p| (PlayerKey(Some(p.entity_id)), &p.view))
            .chain(one)
    }

    /// The tick's player, as a key.
    pub fn selected_key(&self) -> Option<PlayerKey> {
        match self.player_selection {
            Some(selection) => selection.selected().map(|p| PlayerKey(Some(p.entity_id))),
            None => self
                .player
                .as_ref()
                .map(|_| PlayerKey(self.player_identity.map(|(_, id)| id))),
        }
    }

    /// The view of `key`'s player, while they are in the level.
    pub fn player_view(&self, key: PlayerKey) -> Option<&PlayerView> {
        match (self.player_selection, key.0) {
            (Some(selection), Some(id)) => selection.get(id).map(|p| &p.view),
            (Some(_), None) => self.selected_player(),
            (None, id) => self.player.as_ref().filter(|_| {
                id.is_none() || self.player_identity.is_some_and(|(_, own)| Some(own) == id)
            }),
        }
    }

    /// Run `test` with `key`'s player as the tick's player, so the code that
    /// reads `Who::Player` reads them; the tick's player is back afterwards.
    /// The line-of-sight cache keeps its entry for the tick's own player.
    pub fn as_player<R>(
        &self,
        m: &mut Mob,
        key: PlayerKey,
        test: impl FnOnce(&mut Mob, &Self) -> R,
    ) -> R {
        let trial = match (self.player_selection, key.0) {
            (Some(selection), Some(id)) if self.selected_key() != Some(key) => {
                selection.trial(id).map(|previous| (selection, previous))
            }
            _ => None,
        };
        let Some((selection, previous)) = trial else {
            return test(m, self);
        };
        let own = take_player_sight(m);
        let r = test(m, self);
        take_player_sight(m);
        m.ai.seen_cache.extend(own);
        selection.end_trial(previous);
        r
    }

    /// Whether a goal may make another player the tick's player: the level
    /// holds several, and the mob isn't bound to its own (an owner, a lead's
    /// holder, an attacker: `lan_mobs::player_for`), targeting or angry at them.
    pub fn player_free(&self, m: &Mob) -> bool {
        self.player_selection.is_some_and(|s| !s.pinned())
            && m.ai.target != Some(Who::Player)
            && m.extra.angry_at != Some(Who::Player)
    }

    /// `EntityGetter.getNearestPlayer(conditions, x, y, z)`: of every player
    /// of the level, the nearest to `from` that passes `test` (run as that
    /// player, [`Self::as_player`]); the first in the level's order on a tie.
    pub fn nearest_player(
        &self,
        m: &mut Mob,
        from: Vec3,
        mut test: impl FnMut(&mut Mob, &Self) -> bool,
    ) -> Option<PlayerKey> {
        let mut candidates: Vec<(PlayerKey, f64)> = self
            .level_players()
            .map(|(key, p)| (key, p.position.distance_squared(from)))
            .collect();
        // A stable sort: equal distances keep the level's order.
        candidates.sort_by(|a, b| a.1.total_cmp(&b.1));
        candidates
            .into_iter()
            .map(|(key, _)| key)
            .find(|&key| self.as_player(m, key, &mut test))
    }

    /// [`Self::nearest_player`] for a choice that becomes the tick's player:
    /// only the tick's own player while the mob is bound to them.
    pub fn nearest_player_to_select(
        &self,
        m: &mut Mob,
        from: Vec3,
        mut test: impl FnMut(&mut Mob, &Self) -> bool,
    ) -> Option<PlayerKey> {
        if self.player_free(m) {
            return self.nearest_player(m, from, test);
        }
        let key = self.selected_key()?;
        test(m, self).then_some(key)
    }

    /// Whether any player of the level passes `test` (run as that player).
    pub fn any_player(&self, m: &mut Mob, mut test: impl FnMut(&mut Mob, &Self) -> bool) -> bool {
        let keys: Vec<PlayerKey> = self.level_players().map(|(key, _)| key).collect();
        keys.into_iter()
            .any(|key| self.as_player(m, key, &mut test))
    }

    /// Make `key`'s player the tick's player, when the mob is free
    /// ([`Self::player_free`]): the player events from here on act on them,
    /// and the mob ticks keep the mob on them for `hold` more ticks.
    pub fn see_player(&self, m: &mut Mob, key: PlayerKey, hold: i32, events: &mut Vec<MobEvent>) {
        let (Some(selection), Some(id)) = (self.player_selection, key.0) else {
            return;
        };
        if self.selected_key() != Some(key) {
            if !self.player_free(m) || !selection.select(id) {
                return;
            }
            take_player_sight(m);
            events.push(MobEvent::SeePlayer {
                conn: selection.selected().and_then(|p| p.connection),
            });
        }
        m.ai.player_hold = m.ai.player_hold.max(m.age as i32 + hold);
    }

    /// The player a `lastHurtByMob` of `Who::Player` is: who last hit the mob,
    /// not the one it targets or is angry at. None once they left the level
    /// (`EntityReference.getEntity`).
    pub fn attacking_player(&self, m: &Mob) -> Option<PlayerKey> {
        let Some(uuid) = m.ai.last_hurt_by_uuid else {
            return self.selected_key();
        };
        self.level_players()
            .find(|(_, view)| view.uuid == uuid)
            .map(|(key, _)| key)
    }

    /// `Entity.getTeam`: `Who::Player`'s is the team of the player selected now,
    /// not of the one the tick began with.
    pub fn team_of(&self, who: Who) -> Option<&crate::scoreboard::Team> {
        match (who, self.player_selection.and_then(|s| s.selected())) {
            (Who::Player, Some(p)) if p.connection.is_some() => {
                self.teams.of(Who::Mob(p.entity_id))
            }
            _ => self.teams.of(who),
        }
    }

    /// `HurtByTargetGoal.start` on a player: the mob turns to who hit it,
    /// whoever it was bound to ([`Self::see_player`] keeps a bound mob on its
    /// own).
    pub fn turn_on_player(&self, m: &mut Mob, key: PlayerKey, events: &mut Vec<MobEvent>) {
        if self.selected_key() != Some(key)
            && let (Some(selection), Some(id)) = (self.player_selection, key.0)
            && selection.select(id)
        {
            take_player_sight(m);
            super::bee::forget_anger_target(m);
            events.push(MobEvent::SeePlayer {
                conn: selection.selected().and_then(|p| p.connection),
            });
        }
    }

    /// `event`, for `key`'s player rather than the tick's.
    pub fn route_to_player(&self, key: PlayerKey, event: MobEvent) -> MobEvent {
        if event.targets_player()
            && self.selected_key() != Some(key)
            && let (Some(selection), Some(id)) = (self.player_selection, key.0)
            && let Some(player) = selection.get(id)
        {
            return MobEvent::ForPlayer {
                conn: player.connection,
                event: Box::new(event),
            };
        }
        self.route_player_event(event)
    }

    /// `PlayerSensor.doTick` over every player of the level: the ones not
    /// spectating within `range`, nearest first (`NEAREST_PLAYERS`), the
    /// first `visible` one (`NEAREST_VISIBLE_PLAYER`) and the first of those
    /// that is `attackable` too (`NEAREST_VISIBLE_ATTACKABLE_PLAYER`). The
    /// memories hold one player, `Who::Player`: the tick's player becomes the
    /// attackable one (when `fights`, a brain whose behaviours attack), else
    /// the visible one, else the nearest, and stays for the next scan.
    pub fn sense_players(
        &self,
        m: &mut Mob,
        range: f64,
        fights: bool,
        events: &mut Vec<MobEvent>,
        mut visible: impl FnMut(&mut Mob, &Self) -> bool,
        mut attackable: impl FnMut(&mut Mob, &Self) -> bool,
    ) -> SensedPlayers {
        let free = self.player_free(m);
        let mut near: Vec<(PlayerKey, f64)> = self
            .level_players()
            .filter(|&(key, _)| free || self.selected_key() == Some(key))
            .filter(|(_, p)| !p.spectator && !p.hidden)
            .map(|(key, p)| (key, m.distance_sqr(p.position)))
            .filter(|&(_, d)| d < range * range)
            .collect();
        near.sort_by(|a, b| a.1.total_cmp(&b.1));
        let (mut first_visible, mut first_attackable) = (None, None);
        for &(key, _) in &near {
            let (seen, attack) = self.as_player(m, key, |m, w| {
                let seen = visible(m, w);
                (seen, seen && attackable(m, w))
            });
            if seen && first_visible.is_none() {
                first_visible = Some(key);
            }
            if attack {
                first_attackable = Some(key);
                break;
            }
        }
        let seen = if fights {
            first_attackable.or(first_visible)
        } else {
            first_visible
        };
        let chosen = seen.or(near.first().map(|&(key, _)| key));
        if let Some(key) = chosen {
            self.see_player(m, key, SENSOR_HOLD, events);
        }
        SensedPlayers {
            near: chosen.is_some(),
            visible: first_visible.is_some(),
            attackable: first_attackable.is_some_and(|key| Some(key) == chosen),
        }
    }

    /// The player who last hurt mob `victim` (`LivingEntity.lastHurtByPlayer`),
    /// when they are in the level; with one player, that player.
    pub fn hurt_by_player(&self, victim: u32) -> Option<PlayerKey> {
        match self.player_selection {
            Some(selection) => selection.credit(victim).map(|id| PlayerKey(Some(id))),
            None => self.selected_key(),
        }
    }
}

/// Take the line-of-sight cache's entry for `Who::Player`.
fn take_player_sight(m: &mut Mob) -> Option<(Who, bool)> {
    let at =
        m.ai.seen_cache
            .iter()
            .position(|(who, _)| *who == Who::Player)?;
    Some(m.ai.seen_cache.swap_remove(at))
}

#[cfg(test)]
#[path = "level_players_tests.rs"]
mod tests;
