//! Entity sprinting reads and writes (`Entity.isSprinting` / `Entity.setSprinting`)
//! for native and wasm mods through `EntityRef`.
use super::{Game, commands::Target};
use mod_api::EntityRef;

impl Game<'_> {
    /// Whether the entity sprints (`Entity.isSprinting`): a player, or a
    /// cat or ocelot dashing after its target (their shared sprinting flag);
    /// false for the other kinds. On a client, reads the local player's own
    /// sprinting flag and `None` for any other entity.
    pub(super) fn entity_is_sprinting(&self, entity: EntityRef) -> Option<bool> {
        if !self.is_logical_server() {
            return match self.native_client_entity_target(entity)? {
                Target::Player => Some(self.player.as_ref()?.sprinting),
                _ => None,
            };
        }
        Some(match self.native_entity_target(entity)? {
            Target::Player => self.player.as_ref()?.sprinting,
            Target::Guest(conn) => {
                let guest = self.command_guest(conn)?;
                guest.motion.as_ref()?;
                guest.sprinting
            }
            Target::Mob(id) => self.mobs.iter().find(|m| m.id == id)?.extra.sprinting,
            _ => false,
        })
    }

    /// Sets whether the entity sprints (`Entity.setSprinting`), server only.
    /// Players get the flag and the `minecraft:sprinting` movement speed
    /// modifier (with `Guest::sprinting` updated too so it survives turn
    /// boundaries); mobs get the shared sprinting flag and sync mark.
    pub(super) fn entity_set_sprinting(&mut self, entity: EntityRef, sprinting: bool) -> bool {
        if !self.is_logical_server() {
            return false;
        }
        match self.native_entity_target(entity) {
            Some(Target::Player) => {
                let Some(player) = self.player.as_mut() else {
                    return false;
                };
                if player.set_sprinting(sprinting).is_err() {
                    return false;
                }
                if let Some(conn) = self.lan_acting
                    && let Some(lan) = self.lan.as_mut()
                    && let Some(index) = lan.hub.guests.connection_index(conn)
                {
                    lan.hub.guests.update_nameless(index, |g| {
                        g.sprinting = sprinting;
                    });
                }
                true
            }
            Some(Target::Guest(conn)) => {
                let Some(lan) = self.lan.as_mut() else {
                    return false;
                };
                let Some(index) = lan.hub.guests.connection_index(conn) else {
                    return false;
                };
                lan.hub.guests.update_nameless(index, |g| {
                    let Some(motion) = g.motion.as_deref_mut() else {
                        return false;
                    };
                    if motion.set_sprinting(sprinting).is_err() {
                        return false;
                    }
                    g.sprinting = sprinting;
                    true
                })
            }
            Some(Target::Mob(id)) => self
                .mobs
                .iter_mut()
                .find(|m| m.id == id && !m.removed)
                .is_some_and(|m| {
                    m.extra.sprinting = sprinting;
                    m.needs_sync = true;
                    true
                }),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        native_client_session::tests::logged_client,
        native_entity_refs::tests::{bind_local_player, with_client_game},
        native_guest_turn_tests::with_guests,
    };
    use horizon_client::entities::ArmorStand;
    use horizon_client::mobs::Mob;
    use horizon_client::motion::PlayerMotion;
    use horizon_core::geometry::Vec3;
    use mod_api::{EntityRef, WorldEpoch};

    #[test]
    #[ignore = "daily"]
    fn entity_set_sprinting_updates_players_guests_and_mobs() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        with_guests(|game| {
            // Integrated server owner: flag + `minecraft:sprinting` speed modifier.
            // The fixture opens no body for the host: place one and bind it as
            // entity 1, as the other owner-entity tests do.
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.0, 64.0, 0.0)).unwrap());
            bind_local_player(game, 1, 99);
            let owner = game.entity(1).unwrap();
            let walking = game
                .player
                .as_ref()
                .unwrap()
                .attribute("minecraft:movement_speed")
                .unwrap();
            assert_eq!(owner.is_sprinting(game), Some(false));
            assert!(!game.player.as_ref().unwrap().has_sprint_modifier());
            assert!(owner.set_sprinting(game, true));
            assert_eq!(owner.is_sprinting(game), Some(true));
            assert!(game.player.as_ref().unwrap().has_sprint_modifier());
            let sprinting = game
                .player
                .as_ref()
                .unwrap()
                .attribute("minecraft:movement_speed")
                .unwrap();
            assert!((sprinting - walking * 1.3).abs() < 1e-6);
            assert!(owner.set_sprinting(game, false));
            assert_eq!(owner.is_sprinting(game), Some(false));
            assert!(!game.player.as_ref().unwrap().has_sprint_modifier());

            // Parked guest: give it a body first (the fixture opens none),
            // then taking the body away is refused.
            let mut guest_motion =
                PlayerMotion::new(game.motion, Vec3::new(3.0, 64.0, 5.0)).unwrap();
            guest_motion.entity_id = 12;
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |guest| {
                    guest.motion = Some(Box::new(guest_motion));
                })
                .unwrap();
            let guest_ref = game.entity(12).unwrap();
            let guest_idx = game.guest_index(12).unwrap();
            let saved_motion = game
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update_nameless(guest_idx, |g| g.motion.take());
            assert!(!guest_ref.set_sprinting(game, true));
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update_nameless(guest_idx, |g| {
                    g.motion = saved_motion;
                });

            // Parked guest write survives entering and leaving `as_guest`.
            assert!(guest_ref.set_sprinting(game, true));
            assert_eq!(guest_ref.is_sprinting(game), Some(true));
            assert!(game.command_guest(12).unwrap().sprinting);
            assert!(
                game.command_guest(12)
                    .unwrap()
                    .motion
                    .as_ref()
                    .unwrap()
                    .has_sprint_modifier()
            );
            game.as_guest(12, |game| {
                assert_eq!(guest_ref.is_sprinting(game), Some(true));
                assert!(game.player.as_ref().unwrap().has_sprint_modifier());
                assert!(guest_ref.set_sprinting(game, false));
                assert_eq!(guest_ref.is_sprinting(game), Some(false));
                assert!(!game.player.as_ref().unwrap().has_sprint_modifier());
            })
            .unwrap();
            assert!(!game.command_guest(12).unwrap().sprinting);
            assert!(
                !game
                    .command_guest(12)
                    .unwrap()
                    .motion
                    .as_ref()
                    .unwrap()
                    .has_sprint_modifier()
            );
            assert_eq!(guest_ref.is_sprinting(game), Some(false));

            // Acting guest setting sprinting to true survives leaving `as_guest`.
            game.as_guest(12, |game| {
                assert!(guest_ref.set_sprinting(game, true));
                assert_eq!(guest_ref.is_sprinting(game), Some(true));
                assert!(game.player.as_ref().unwrap().has_sprint_modifier());
            })
            .unwrap();
            assert!(game.command_guest(12).unwrap().sprinting);
            assert!(
                game.command_guest(12)
                    .unwrap()
                    .motion
                    .as_ref()
                    .unwrap()
                    .has_sprint_modifier()
            );
            assert_eq!(guest_ref.is_sprinting(game), Some(true));

            // Mob: flag, sync mark, and 1.3x movement speed modifier.
            let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            game.mobs.push(Mob::new(40, kind, Vec3::ZERO, 0.0));
            game.mobs.last_mut().unwrap().needs_sync = false;
            let mob = game.entity(40).unwrap();
            let mob_walk = game.mobs.last().unwrap().movement_speed();
            assert!(mob.set_sprinting(game, true));
            assert_eq!(mob.is_sprinting(game), Some(true));
            assert!(game.mobs.last().unwrap().needs_sync);
            let mob_sprint = game.mobs.last().unwrap().movement_speed();
            assert!((mob_sprint - mob_walk * 1.3).abs() < 1e-6);
            assert!(mob.set_sprinting(game, false));
            assert_eq!(mob.is_sprinting(game), Some(false));

            // Non-sprinting kind and stale handle are refused.
            game.armor_stands.push(ArmorStand::new(46, Vec3::ZERO, 0.0));
            let stand = game.entity(46).unwrap();
            assert!(!stand.set_sprinting(game, true));
            let stale = EntityRef::new(WorldEpoch::new(mob.epoch().get() + 1), mob.id());
            assert!(!stale.set_sprinting(game, true));
        });

        // Client side refuses `entity_set_sprinting`.
        with_client_game(|game| {
            let _server = logged_client(game);
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            let local = game.entity(7).unwrap();
            assert!(!game.entity_set_sprinting(local, true));
            assert_eq!(
                local.is_sprinting(&*game as &dyn mod_api::ClientHost),
                Some(false)
            );
        });
    }
}
