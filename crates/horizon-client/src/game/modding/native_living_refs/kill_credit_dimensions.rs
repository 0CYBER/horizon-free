impl Game<'_> {
    pub(super) fn mob_last_attacker_entity(&self, id: u32) -> Option<EntityRef> {
        let m = self.mobs.iter().find(|m| m.id == id && !m.removed)?;
        if (m.age as i32).wrapping_sub(m.ai.last_hurt_by_time) > 100 {
            return None;
        }
        if let Some(who) = m.ai.last_hurt_by {
            return match who {
                Who::Mob(attacker) => self.living_entity_in_any_dimension(attacker),
                // A player's hurt carries no id in `Who`: the hit's
                // record names the player (`last_hurt_by_player`), the
                // hub the guest's entity. The acting guest is resolved
                // without the hub, which their turn takes out; the
                // host's own record is displaced for that turn — the
                // guest's body stands in as `player`, so the host's id
                // is out of reach (the same None the other players'
                // handles read while the hub is out).
                Who::Player => {
                    let conn = self.resolve_player_credit(*self.last_hurt_by_player.get(&id)?)?;
                    let attacker = match conn {
                        None if self.lan_acting.is_some() => None,
                        None => Some(self.player.as_ref()?.entity_id as u32),
                        Some(conn) if self.lan_acting == Some(conn) => {
                            Some(self.lan_acting_entity?)
                        }
                        Some(conn) => Some(
                            self.lan
                                .iter()
                                .flat_map(|h| h.hub.guests.iter())
                                .find(|g| g.conn == conn)?
                                .entity_id as u32,
                        ),
                    }?;
                    self.entity(attacker)
                }
            };
        }
        let uuid = m.ai.last_hurt_by_ref?;
        self.living_entity_by_uuid_in_any_dimension(uuid)
    }

    pub(super) fn living_attacker_entity(
        &self,
        id: u32,
        uuid: Option<[i32; 4]>,
    ) -> Option<EntityRef> {
        self.living_entity_in_any_dimension(id)
            .or_else(|| self.living_entity_by_uuid_in_any_dimension(uuid?))
    }

    /// Resolve a living entity by id in the current level or any parked server
    /// level (`Level.getEntityInAnyDimension` for a living entity that kept its
    /// id across a level transfer).
    pub(in crate::game) fn living_entity_in_any_dimension(&self, id: u32) -> Option<EntityRef> {
        if let Some(entity) = self.entity(id) {
            return Some(entity);
        }
        if !self.is_logical_server() || self.held_out.contains(&id) {
            return None;
        }
        let epoch = self.native_lifecycle.epoch()?;
        let horizon_client::join_seq::residency::table::EntityLookup::Found { location, value } =
            self.server_resident_entity(id)
        else {
            return None;
        };
        if !matches!(
            value,
            Target::Player
                | Target::Guest(_)
                | Target::Mob(_)
                | Target::Stand(_)
                | Target::Dragon(_)
        ) || !self.resident_source_target_visible(location.owner.dimension, value)
        {
            return None;
        }
        Some(EntityRef::new(epoch, id))
    }

    /// Resolve a living entity by UUID in the current level or any parked
    /// server level (`EntityReference.getEntity(level, LivingEntity.class)`).
    pub(in crate::game) fn living_entity_by_uuid_in_any_dimension(
        &self,
        uuid: [i32; 4],
    ) -> Option<EntityRef> {
        if !self.is_logical_server() {
            return None;
        }
        let epoch = self.native_lifecycle.epoch()?;
        let dimensions = std::iter::once(self.dim.key())
            .chain(self.levels.parked_dims().into_iter().map(super::Dim::key));
        for dimension in dimensions {
            let mut after = None;
            loop {
                let Some(id) = self
                    .resident_entities
                    .table
                    .borrow_mut()
                    .level_uuid_candidate(dimension, uuid, after)
                else {
                    break;
                };
                if !self.held_out.contains(&id.get())
                    && let horizon_client::join_seq::residency::table::EntityLookup::Found {
                        location,
                        value,
                    } = self.server_resident_entity(id.get())
                    && location.owner.dimension == dimension
                    && matches!(
                        value,
                        Target::Player
                            | Target::Guest(_)
                            | Target::Mob(_)
                            | Target::Stand(_)
                            | Target::Dragon(_)
                    )
                    && self.resident_source_target_visible(dimension, value)
                {
                    return Some(EntityRef::new(epoch, id.get()));
                }
                // A queued departure can overlap a replacement with the same UUID.
                after = Some(id);
            }
        }
        None
    }
}

#[cfg(test)]
fn assert_kill_credit_and_last_attacker_follow_mob_attacker_across_dimensions() {
    use horizon_client::mobs::Mob;
    use horizon_client::motion::PlayerMotion;
    use horizon_client::text::Text;
    use horizon_core::geometry::Vec3;

    super::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.build_registries();
        let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        let zombie = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        game.mobs.push(Mob::new(100, pig, Vec3::ZERO, 0.0));
        game.mobs.push(Mob::new(101, zombie, Vec3::ZERO, 0.0));
        let attacker_uuid = [11, 22, 33, 44];
        game.persist.uuids.insert(101, attacker_uuid);

        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.player.as_mut().unwrap().entity_id = 20;
        crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);

        // Mob victim and player victim both remember zombie 101 as last attacker.
        game.mobs[0].ai.last_hurt_by = Some(Who::Mob(101));
        game.mobs[0].ai.last_hurt_by_time = game.mobs[0].age as i32;
        let hurt_tick = game.world.game_time;
        game.combat
            .set_last_hurt_by_for_test(101, Text::literal("zombie"), hurt_tick);

        let pig_living = game.living(game.entity(100).unwrap()).unwrap();
        let player_living = game.living(game.entity(20).unwrap()).unwrap();
        assert_eq!(pig_living.last_attacker(game).map(|e| e.id()), Some(101));
        assert_eq!(pig_living.kill_credit(game).map(|e| e.id()), Some(101));
        assert_eq!(player_living.last_attacker(game).map(|e| e.id()), Some(101));
        assert_eq!(player_living.kill_credit(game).map(|e| e.id()), Some(101));

        // Move the attacking zombie to the Nether: its old id is detached and
        // it receives a new entity id in the parked Nether level.
        let moved = game
            .teleport_across(
                Target::Mob(101),
                super::Dim::Nether,
                [4.5, 64.0, 4.5],
                None,
                true,
                crate::game::vehicle_teleport::TeleportMotion::Stop,
            )
            .unwrap();
        assert!(moved);
        let nether_id = game
            .levels
            .parked_mobs(super::Dim::Nether)
            .unwrap()
            .iter()
            .find(|m| !m.removed)
            .unwrap()
            .id;
        assert_ne!(nether_id, 101);

        // Within the 100-tick window, kill credit and last attacker follow
        // the zombie to its new id in the Nether.
        assert_eq!(
            pig_living.last_attacker(game).map(|e| e.id()),
            Some(nether_id)
        );
        assert_eq!(
            pig_living.kill_credit(game).map(|e| e.id()),
            Some(nether_id)
        );
        assert_eq!(
            player_living.last_attacker(game).map(|e| e.id()),
            Some(nether_id)
        );
        assert_eq!(
            player_living.kill_credit(game).map(|e| e.id()),
            Some(nether_id)
        );

        // Removing the attacker in the Nether drops resolution.
        game.levels
            .parked_mut(super::Dim::Nether)
            .unwrap()
            .mobs
            .iter_mut()
            .find(|m| m.id == nether_id)
            .unwrap()
            .removed = true;
        assert_eq!(pig_living.last_attacker(game), None);
        assert_eq!(pig_living.kill_credit(game), None);
        assert_eq!(player_living.last_attacker(game), None);
        assert_eq!(player_living.kill_credit(game), None);

        // Restoring the attacker and expiring the 100-tick window drops resolution.
        game.levels
            .parked_mut(super::Dim::Nether)
            .unwrap()
            .mobs
            .iter_mut()
            .find(|m| m.id == nether_id)
            .unwrap()
            .removed = false;
        game.mobs[0].age += 101;
        game.world.game_time += 101;
        assert_eq!(pig_living.last_attacker(game), None);
        assert_eq!(pig_living.kill_credit(game), None);
        assert_eq!(player_living.last_attacker(game), None);
        assert_eq!(player_living.kill_credit(game), None);
    });
}
