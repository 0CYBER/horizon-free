//! A guest's flying kicks and the moves its actions hold, in their own module
//! so `hub.rs` keeps its size. The `handlePlayerPositionChange` collision
//! check is in `move_collision`.
use super::*;
impl Hub {
    /// Whether guest `g` hovering at `at` can't fall yet, for a while the server sets: on its
    /// loading screen after a join or a respawn, or in a chunk it wasn't sent after a respawn or a
    /// teleport far away (the deadlines `loading_exempt_until`, `unsent_exempt_until`).
    pub(super) fn hover_excused(&self, g: &Guest, at: [f64; 3]) -> bool {
        let chunk = ((at[0].floor() as i32) >> 4, (at[2].floor() as i32) >> 4);
        (g.loading && self.ticks < g.loading_exempt_until)
            || (!g.sent_chunks.contains(&chunk) && self.ticks < g.unsent_exempt_until)
    }

    /// `ServerGamePacketListenerImpl.tickPlayer`'s flying check: a player the
    /// last move left hovering for more than `getMaximumFlyingTicks` ticks is
    /// kicked.
    pub(super) fn tick_floating(&mut self, i: usize, events: &mut Vec<HostEvent>) {
        // A hover the loading screen or an unsent chunk excused floats once its deadline passes,
        // with no new move needed.
        let expired = {
            let g = &self.guests[i];
            g.hover_excused && !self.hover_excused(g, g.position)
        };
        let kick = self.guests.update(i, |g| {
            if expired {
                g.hover_excused = false;
                g.client_is_floating = true;
            }
            if g.client_is_floating && !g.sleeping && g.vehicle.is_none() && !g.dead {
                g.above_ground_ticks += 1;
                // `getMaximumFlyingTicks(this.player)`: `Entity.getGravity` is `isNoGravity`
                // first, then `LivingEntity.getDefaultGravity`, the live `minecraft:gravity`
                // attribute. A no-gravity body never falls, so it never kicks.
                let gravity = g.motion.as_mut().and_then(|m| {
                    if m.no_gravity {
                        Some(0.0)
                    } else {
                        m.attribute("minecraft:gravity").ok()
                    }
                });
                let gravity = gravity.unwrap_or(PLAYER_GRAVITY);
                if g.above_ground_ticks > maximum_flying_ticks(gravity) {
                    events.push(HostEvent::Warn(format!(
                        "{} was kicked for floating too long!",
                        g.name
                    )));
                    return Some(g.conn);
                }
            } else {
                g.client_is_floating = false;
                g.above_ground_ticks = 0;
            }
            None
        });
        if let Some(conn) = kick {
            self.kick(conn, translatable("multiplayer.disconnect.flying", &[]));
        }
        // The vehicle the player drives, by its own gravity: a boat may hover 160 ticks, a horse 80.
        let kick = self.guests.update(i, |g| {
            if g.vehicle_floating && g.vehicle.is_some() {
                g.above_ground_vehicle_ticks += 1;
                if g.above_ground_vehicle_ticks > maximum_flying_ticks(g.vehicle_gravity) {
                    events.push(HostEvent::Warn(format!(
                        "{} was kicked for floating a vehicle too long!",
                        g.name
                    )));
                    return Some(g.conn);
                }
            } else {
                g.vehicle_floating = false;
                g.above_ground_vehicle_ticks = 0;
            }
            None
        });
        if let Some(conn) = kick {
            self.kick(conn, translatable("multiplayer.disconnect.flying", &[]));
        }
    }

    /// A move still queued for guest `i`, which a packet the game handles
    /// after this pass must not overtake.
    pub(super) fn move_queued(&self, i: usize) -> bool {
        self.guests[i].inbox.iter().any(|entry| {
            let InboxItem::Packet(p, _) = entry else {
                return false;
            };
            matches!(
                p,
                S::MovePlayerPos(_)
                    | S::MovePlayerPosRot(_)
                    | S::MovePlayerRot(_)
                    | S::MovePlayerStatus(_)
            )
        })
    }
}
