//! A ridden mob's effects for its player passengers: the rider's client moves the
//! vehicle it controls, and that movement reads the vehicle's own Levitation, Slow
//! Falling and Jump Boost (`LivingEntity.travelInAir`, `getEffectiveGravity`,
//! `getJumpBoostPower`).
use super::*;

/// One of a living vehicle's effects this tick, as [`Hub::sync_vehicle_effects`]
/// compares it with what the rider's client was told.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VehicleEffect {
    /// The effect's id, with or without its namespace.
    pub id: &'static str,
    pub amplifier: i32,
    pub duration: i32,
    /// `ClientboundUpdateMobEffectPacket`'s flags: ambient 1, visible 2, show icon 4.
    pub flags: i8,
}

impl Hub {
    /// What player `i`'s client is told of its living vehicle's effects. `vehicle` is the mob
    /// it rides and that mob's effects now (None: it rides nothing living).
    ///
    /// - `ServerPlayer.startRiding`: `PlayerList.sendActiveEffects` sends every effect of a
    ///   living vehicle, unblended, as the player gets on.
    /// - `ServerPlayer.removeVehicle`: one `ClientboundRemoveMobEffectPacket` for each of the old
    ///   vehicle's effects as it gets off.
    /// - While it rides, `LivingEntity.onEffectAdded`, `onEffectUpdated` and `onEffectsRemoved`
    ///   (`sendEffectToPassengers`, never blended): from what changed since the last tick. An
    ///   effect that only counted down is not sent again, except at every 600 ticks left
    ///   (`LivingEntity.tickEffects`).
    pub fn sync_vehicle_effects(&mut self, i: usize, vehicle: Option<(u32, &[VehicleEffect])>) {
        let g = &self.guests[i];
        let before = g.vehicle_effects.as_ref();
        if before.is_none() && vehicle.is_none() {
            return;
        }
        let ridden = vehicle.map(|(id, _)| id);
        let mut told: &[SentEffect] = &[];
        if let Some((old, sent)) = before {
            if Some(*old) == ridden {
                told = sent;
            } else {
                for s in sent {
                    self.send_vehicle_effect_removed(g, *old, s.id);
                }
            }
        }
        let mut now = Vec::new();
        if let Some((id, effects)) = vehicle {
            for s in told {
                if !effects.iter().any(|e| e.id == s.id) {
                    self.send_vehicle_effect_removed(g, id, s.id);
                }
            }
            for e in effects {
                let changed = told.iter().find(|s| s.id == e.id).is_none_or(|s| {
                    // A finite effect counts down by one each tick; one that stayed the same
                    // was given again (`MobEffectInstance.update` → `onEffectUpdated`). An
                    // infinite one (-1) stays the same.
                    let counted_down = if s.duration > 0 {
                        e.duration == s.duration - 1
                    } else {
                        e.duration == s.duration
                    };
                    let refresh =
                        e.duration != s.duration && e.duration > 0 && e.duration % 600 == 0;
                    s.amplifier != e.amplifier || s.flags != e.flags || !counted_down || refresh
                });
                if changed {
                    self.send_vehicle_effect(g, id, e);
                }
                now.push(SentEffect {
                    id: e.id,
                    amplifier: e.amplifier,
                    flags: e.flags,
                    duration: e.duration,
                    tick_count: 0,
                });
            }
        }
        let value = ridden.map(|id| (id, now));
        self.guests.update(i, |g| g.vehicle_effects = value);
    }

    /// `new ClientboundUpdateMobEffectPacket(vehicle.getId(), effect, false)`.
    fn send_vehicle_effect(&self, g: &Guest, vehicle: u32, e: &VehicleEffect) {
        let Some(effect) = self
            .sync
            .id("minecraft:mob_effect", crate::brewing::namespaced(e.id))
        else {
            return;
        };
        g.send(&C::UpdateMobEffect(play::UpdateMobEffect {
            id: vehicle as i32,
            effect,
            amplifier: e.amplifier,
            duration: e.duration,
            flags: e.flags,
        }));
    }

    /// `new ClientboundRemoveMobEffectPacket(vehicle.getId(), effect)`.
    fn send_vehicle_effect_removed(&self, g: &Guest, vehicle: u32, id: &'static str) {
        if let Some(effect) = self
            .sync
            .id("minecraft:mob_effect", crate::brewing::namespaced(id))
        {
            g.send(&C::RemoveMobEffect(play::RemoveMobEffect {
                id: vehicle as i32,
                effect,
            }));
        }
    }
}
