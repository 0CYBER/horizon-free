//! Pufferfish.playerTouch in the real player's tick, independent of fish AI.
use super::super::{
    Game,
    entity::{Entity, with_entity},
};
use horizon_client::{mobs::Species, scoreboard::teams_allow_damage};
use horizon_core::geometry::Vec3;
use horizon_protocol::packets::play::{Clientbound, GameEvent};

/// `ClientboundGameEventPacket.PUFFER_FISH_STING`.
const PUFFER_FISH_STING: u8 = 9;

thread_local! {
    /// Whether the mob list at its stamp holds a pufferfish (a superset of the ones that can
    /// sting: the scan below still asks alive and inflated). One entry: the level in place
    /// changes with the tick's passes, and a miss only costs the scan.
    static PUFFERFISH_PRESENT: std::cell::RefCell<
        Option<(horizon_client::join_seq::ListStamp, bool)>,
    > =
        const { std::cell::RefCell::new(None) };
}

impl Game<'_> {
    /// `Pufferfish.playerTouch`: accepted player damage, the sting game event, then poison with
    /// this fish as source.
    pub(in crate::game) fn touch_pufferfish(&mut self) {
        if self.remote.is_some() || self.spectator() {
            return;
        }
        let Some(player) = self.player.as_ref().filter(|p| !p.health.dead_or_dying()) else {
            return;
        };
        // One scan for the whole guest loop: whether any pufferfish is in the level at all,
        // kept for the mob list as it stands (its stamp changes on any write to the list, as
        // the cramming grid's does). Absent, this guest's scan would only re-walk every mob.
        let present = PUFFERFISH_PRESENT.with(|cache| {
            let stamp = self.mobs.stamp();
            let mut cache = cache.borrow_mut();
            match cache.as_ref().filter(|(s, _)| *s == stamp) {
                Some((_, present)) => *present,
                None => {
                    let present = self
                        .mobs
                        .iter()
                        .any(|m| m.species() == Species::Pufferfish);
                    *cache = Some((stamp, present));
                    present
                }
            }
        });
        if !present {
            return;
        }
        let mut fish = self
            .mobs
            .iter()
            .filter(|m| m.species() == Species::Pufferfish && m.alive() && m.extra.size > 0)
            .peekable();
        if fish.peek().is_none() {
            return;
        }
        let own = player.bounds();
        // Player.aiStep's contact query; the existing vehicle bounds are read,
        // without moving or simulating that vehicle.
        let vehicle = self.riding.and_then(|id| {
            self.entity_handles().find_map(
                |h| with_entity!(self,h,e => (e.id()==id && !e.is_removed()).then(||e.bounds())),
            )
        });
        let query = vehicle.map_or_else(
            || own.inflate(Vec3::new(1.0, 0.5, 1.0)),
            |b| own.union_bounds(b).inflate(Vec3::new(1.0, 0.0, 1.0)),
        );
        let touching: Vec<_> = fish
            .filter(|m| {
                query.intersects(m.bounds())
                    && teams_allow_damage(self.mob_team_of(m), self.player_team())
            })
            .map(|m| {
                (
                    m.id,
                    m.extra.size,
                    [m.position.x, m.position.y, m.position.z],
                    self.mob_entity(m),
                    m.silent,
                )
            })
            .collect();
        for (id, puff, at, source, silent) in touching {
            if !self.hurt_player_from(
                (1 + puff) as f32,
                Some(at),
                "minecraft:mob_attack",
                Some(Some(id)),
                false,
            ) {
                continue;
            }
            // `if (!this.isSilent())` inside the `hurtServer` branch: before the poison.
            if !silent {
                self.puffer_fish_sting();
            }
            let changes = self.potions.effects.changes;
            self.give_player_effect("minecraft:poison", 60 * puff, 0);
            if self.potions.effects.changes != changes {
                self.trigger_effects_changed_by(Some(source));
            }
        }
    }
    /// `ServerPlayer.connection.send(ClientboundGameEventPacket(PUFFER_FISH_STING, 0.0F))`: the
    /// stung player's own client plays it (`ClientPacketListener.handleGameEvent`). A server has
    /// no player of its own, so the packet is the only way to reach it.
    fn puffer_fish_sting(&mut self) {
        self.guest_packets.push(Clientbound::GameEvent(GameEvent {
            event: PUFFER_FISH_STING,
            param: 0.0,
        }));
    }
}

#[cfg(test)]
#[path = "pufferfish_sting_tests.rs"]
mod pufferfish_sting_tests;
