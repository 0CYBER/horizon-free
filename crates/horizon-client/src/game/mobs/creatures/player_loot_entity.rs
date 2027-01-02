use super::{Game, to_loot};
use crate::game::commands::Target;

impl Game<'_> {
    /// The killing player as a loot entity: their worn and held items, read
    /// from the guest who struck the last blow when a server's player did
    /// (on the server thread that is every player, the window's too), so
    /// Looting on their weapon counts.
    pub(in crate::game) fn killer_loot_entity(
        &mut self,
        guest: Option<u32>,
    ) -> horizon_world::loot::LootEntity {
        let mut e = self.player_loot_entity(guest);
        self.put_loot_nbt(&mut e, guest.map_or(Target::Player, Target::Guest));
        e
    }
    /// [`LootEntity::nbt`] of `target` and of what it rides, while a loot
    /// predicate or function may read it.
    ///
    /// [`LootEntity::nbt`]: horizon_world::loot::LootEntity::nbt
    pub(in crate::game) fn put_loot_nbt(
        &mut self,
        e: &mut horizon_world::loot::LootEntity,
        target: Target,
    ) {
        if !self.loot_reads_nbt() {
            return;
        }
        e.nbt = self.entity_tag_to_compare(target);
        if let Some(vehicle) = &mut e.vehicle {
            let mount = match target {
                Target::Mob(id) => self
                    .mobs
                    .iter()
                    .find(|m| m.id == id)
                    .and_then(|m| m.extra.mount),
                _ => self.for_player(target, |g| g.riding).flatten(),
            };
            vehicle.nbt = mount
                .and_then(|id| self.level_entity(id as i32))
                .and_then(|vehicle| self.entity_tag_to_compare(vehicle));
        }
    }
    /// Whether the server's loot data may read an entity's saved data.
    pub(in crate::game) fn loot_reads_nbt(&self) -> bool {
        self.server_loot
            .get()
            .is_some_and(|loot| loot.reads_entity_nbt())
    }
    fn player_loot_entity(&mut self, guest: Option<u32>) -> horizon_world::loot::LootEntity {
        // `FillPlayerHeadFunction`'s source is the acting player's profile
        // in its saved form, with the skin the player list gives them. The
        // name and uuid are resolved from one player record and handed to
        // `own`, never assembled from the host's name and a guest's uuid.
        let own = |g: &Self, profile: Option<(String, Option<[i32; 4]>)>| {
            let mut e = horizon_world::loot::LootEntity::new("minecraft:player");
            if let Some((name, uuid)) = profile {
                // A guest may already be acting when the caller uses the in-place player.
                let holder = if guest.is_some() {
                    name.as_str()
                } else {
                    g.acting_player_name()
                };
                e.scores = g.holder_scores(holder);
                let properties = guest.or(g.lan_acting).and_then(|conn| {
                    let hub = &g.lan.as_ref()?.hub;
                    Some(hub.listed_profile_properties(hub.guests.connection_index(conn)?))
                });
                e.profile = Some(horizon_client::entity_nbt::profile_nbt(
                    &horizon_protocol::entity_data::Profile {
                        name: Some(name),
                        uuid: uuid.map(horizon_client::lan::playerdata::ints_uuid),
                        properties: properties.unwrap_or_default(),
                        ..Default::default()
                    },
                ));
            }
            e.on_fire = g.player.as_ref().is_some_and(|p| p.fire_ticks > 0);
            e.effects = (g.potions.effects.list.iter())
                .map(|effect| horizon_world::loot::LootEffect {
                    id: horizon_client::brewing::namespaced(effect.id).to_owned(),
                    amplifier: effect.amplifier,
                    duration: effect.duration,
                    ambient: effect.ambient,
                    visible: effect.visible,
                })
                .collect();
            e.position = g
                .player
                .as_ref()
                .map(|p| [p.position.x, p.position.y, p.position.z]);
            e.vehicle = g.vehicle_loot_entity(g.riding).map(Box::new);
            // `Entity.get(CUSTOM_DATA)` of the player, as `custom_data_of` answers it (empty without one).
            e.custom_data = g.custom_data_of(Target::Player);
            let slots = [
                ("mainhand", g.stack_in(g.selected)),
                ("offhand", g.stack_in(crate::game::shield::OFFHAND_SLOT)),
                ("head", g.armor[0].as_ref()),
                ("chest", g.armor[1].as_ref()),
                ("legs", g.armor[2].as_ref()),
                ("feet", g.armor[3].as_ref()),
            ];
            for (slot, stack) in slots {
                if let Some(stack) = stack {
                    e.equipment.push((slot.into(), to_loot(stack)));
                }
            }
            e
        };
        if let Some(conn) = guest {
            // `as_guest_here` runs in place when this guest is already acting,
            // and swaps them in otherwise; either way the turn's recorded
            // name and uuid are theirs together.
            if let Some(entity) = self.as_guest_here(conn, |g| {
                own(
                    g,
                    g.lan_acting_name.clone().map(|name| {
                        (
                            name,
                            g.lan_acting_uuid
                                .map(horizon_client::lan::playerdata::uuid_ints),
                        )
                    }),
                )
            }) {
                return entity;
            }
            // The guest's game is unavailable: the profile, if any, comes
            // from that guest's hub record alone (equipment still falls
            // back to this game, as before).
            let profile = self
                .lan
                .as_ref()
                .and_then(|lan| lan.hub.guest(conn))
                .map(|guest| {
                    (
                        guest.name.clone(),
                        Some(horizon_client::lan::playerdata::uuid_ints(guest.uuid)),
                    )
                });
            return own(self, profile);
        }
        own(
            self,
            Some((self.options.player_name(), self.player_uuid_of(None))),
        )
    }

    /// The loot facts of a rider's vehicle (`Entity.getVehicle`): a mob, boat,
    /// or minecart, or `None` when unmounted.
    pub(in crate::game) fn vehicle_loot_entity(
        &self,
        mount: Option<u32>,
    ) -> Option<horizon_world::loot::LootEntity> {
        let mut e = resolve_vehicle_loot_entity(
            mount,
            &self.mobs,
            &self.boats,
            &self.carts,
            |id| self.cart_loaded_on_fire(id),
            |m| self.raid_at_mob(m),
        )?;
        // Any vehicle carries its saved `data` compound (`Entity.get(
        // CUSTOM_DATA)`): a mob as `mob_loot_entity` fills it, a boat or
        // cart as `custom_data_of` answers for those targets — empty when
        // it has none, so an empty-data predicate still matches.
        if let Some(id) = mount {
            e.custom_data = Some(horizon_core::nbt::Tag::Compound(
                self.persist
                    .raw
                    .get(&id)
                    .and_then(|raw| match raw.get("data") {
                        Some(horizon_core::nbt::Tag::Compound(data)) => Some(data.clone()),
                        _ => None,
                    })
                    .unwrap_or_default(),
            ));
        }
        Some(e)
    }
}

fn resolve_vehicle_loot_entity(
    mount: Option<u32>,
    mobs: &[horizon_client::mobs::Mob],
    boats: &[crate::game::boats::Boat],
    carts: &[crate::game::minecarts::Minecart],
    cart_on_fire: impl Fn(u32) -> bool,
    raid_at_mob: impl Fn(&horizon_client::mobs::Mob) -> bool,
) -> Option<horizon_world::loot::LootEntity> {
    let id = mount?;
    if let Some(o) = mobs.iter().find(|o| o.id == id) {
        let mut e = horizon_client::mobs::drops::loot_entity(o, None);
        if e.captain.is_some() && !e.has_raid {
            e.has_raid = raid_at_mob(o);
        }
        return Some(e);
    }
    if let Some(b) = boats.iter().find(|b| b.id == id) {
        return Some(horizon_world::loot::LootEntity {
            kind: b.entity_type(),
            living: false,
            on_fire: b.fire_ticks > 0,
            position: Some([b.position.x, b.position.y, b.position.z]),
            ..Default::default()
        });
    }
    if let Some(c) = carts.iter().find(|c| c.id == id) {
        return Some(horizon_world::loot::LootEntity {
            kind: c.kind.id().to_owned(),
            living: false,
            on_fire: cart_on_fire(c.id),
            position: Some([c.position.x, c.position.y, c.position.z]),
            ..Default::default()
        });
    }
    None
}

#[cfg(test)]
mod vehicle_loot_tests {
    use super::{resolve_vehicle_loot_entity, to_loot};
    use crate::game::{
        boats::Boat,
        minecarts::{CartKind, Minecart},
    };
    use horizon_client::mobs::{Anim, Brain, Mob, MobType, Part, Species, drops};
    use horizon_core::geometry::Vec3;
    use horizon_items::items::ItemStack;
    use horizon_world::loot::LootData;
    use std::sync::Arc;

    fn empty_loot_data() -> LootData {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("data/minecraft/loot_table")).unwrap();
        std::fs::write(dir.path().join("items.json"), "{}").unwrap();
        let defaults = horizon_world::item_defaults::read(dir.path()).unwrap();
        LootData::load(
            dir.path(),
            &horizon_world::loot::PackOverlay::NONE,
            &defaults,
        )
        .unwrap()
    }

    fn test_mob_type(id: &str, species: Species, fire_immune: bool) -> Arc<MobType> {
        let mut mob_type = MobType {
            shadow: None,
            id: id.into(),
            species,
            width: 0.6,
            height: 1.95,
            eye_height: 1.74,
            category: "monster".into(),
            max_health: 20.0,
            speed: 0.23,
            flying_speed: 0.02,
            attack_damage: 3.0,
            attack_knockback: 0.0,
            follow_range: 35.0,
            step_height: 0.6,
            armor: 2.0,
            armor_toughness: 0.0,
            knockback_resistance: 0.0,
            jump_strength: 0.42,
            spawn_reinforcements: 0.0,
            attributes: Default::default(),
            item_stack_limits: Default::default(),
            attribute_bounds: Default::default(),
            gravity: 0.08,
            safe_fall_distance: 3.0,
            fall_damage_multiplier: 1.0,
            water_efficiency: 0.0,
            water_slowdown: 0.8,
            air_speed: 0.02,
            baby_scale: 0.5,
            always_baby: false,
            experience_multiplier: 1.0,
            head_rot_speed: 10.0,
            max_head_x_rot: 40.0,
            max_head_y_rot: 75.0,
            ambient_interval: 80,
            flags: Default::default(),
            model: Arc::new(Part {
                name: "root".into(),
                pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                polygons: Vec::new(),
                children: Vec::new(),
            }),
            layers: Default::default(),
            texture: String::new(),
            brain: Brain::Passive,
            anim: Anim::Humanoid { zombie_arms: false },
            sounds: [""; 3],
            sound_overrides: Default::default(),
            food: Default::default(),
            tempt: Default::default(),
            passenger_attachments: Vec::new(),
        };
        mob_type.flags.fire_immune = fire_immune;
        Arc::new(mob_type)
    }

    #[test]
    fn boat_and_chest_raft_vehicles_match_loot_predicates() {
        let mut rider = Mob::new(
            1,
            test_mob_type("minecraft:zombie", Species::Zombie, false),
            Vec3::new(1.0, 64.0, 2.0),
            0.0,
        );
        rider.extra.mount = Some(10);

        let mut boat = Boat::new(10, "oak".into(), Vec3::new(1.0, 64.0, 2.0), 0.0);
        boat.fire_ticks = 40;
        let raft = Boat::new(11, "bamboo".into(), Vec3::new(3.0, 64.0, 4.0), 0.0).with_chest();
        let boats = [boat, raft];

        let vehicle =
            resolve_vehicle_loot_entity(rider.extra.mount, &[], &boats, &[], |_| false, |_| false)
                .expect("boat vehicle should resolve");
        assert_eq!(vehicle.kind, "minecraft:oak_boat");
        assert!(!vehicle.living);
        assert!(vehicle.on_fire);

        let entity = drops::loot_entity(&rider, Some(vehicle));
        let data = empty_loot_data();
        assert!(data.entity_matches(
            &serde_json::json!({
                "minecraft:vehicle": {
                    "minecraft:entity_type": "minecraft:oak_boat",
                    "minecraft:flags": { "is_on_fire": true }
                }
            }),
            Some(&entity),
        ));
        assert!(!data.entity_matches(
            &serde_json::json!({
                "minecraft:vehicle": {
                    "minecraft:entity_type": "minecraft:minecart"
                }
            }),
            Some(&entity),
        ));

        let raft_vehicle =
            resolve_vehicle_loot_entity(Some(11), &[], &boats, &[], |_| false, |_| false)
                .expect("chest raft vehicle should resolve");
        assert_eq!(raft_vehicle.kind, "minecraft:bamboo_chest_raft");
        assert!(!raft_vehicle.living);
        assert!(!raft_vehicle.on_fire);
    }

    #[test]
    fn minecart_vehicle_matches_loot_predicates() {
        let mut rider = Mob::new(
            1,
            test_mob_type("minecraft:zombie", Species::Zombie, false),
            Vec3::new(5.0, 64.0, -3.0),
            0.0,
        );
        rider.extra.mount = Some(20);

        let carts = [
            Minecart::new(20, CartKind::Rideable, Vec3::new(5.0, 64.0, -3.0)),
            Minecart::new(21, CartKind::Chest, Vec3::new(6.0, 64.0, -3.0)),
        ];

        let vehicle = resolve_vehicle_loot_entity(
            rider.extra.mount,
            &[],
            &[],
            &carts,
            |id| id == 20,
            |_| false,
        )
        .expect("minecart vehicle should resolve");
        assert_eq!(vehicle.kind, "minecraft:minecart");
        assert!(!vehicle.living);
        assert!(vehicle.on_fire);

        let entity = drops::loot_entity(&rider, Some(vehicle));
        let data = empty_loot_data();
        assert!(data.entity_matches(
            &serde_json::json!({
                "minecraft:vehicle": {
                    "minecraft:entity_type": "minecraft:minecart",
                    "minecraft:flags": { "is_on_fire": true }
                }
            }),
            Some(&entity),
        ));

        let chest_cart =
            resolve_vehicle_loot_entity(Some(21), &[], &[], &carts, |id| id == 20, |_| false)
                .expect("chest minecart should resolve");
        assert_eq!(chest_cart.kind, "minecraft:chest_minecart");
        assert!(!chest_cart.living);
        assert!(!chest_cart.on_fire);
    }

    /// `EntityEquipmentPredicate` runs `ItemPredicate.test` on the whole held stack, a
    /// player's and a mob's.
    #[test]
    fn equipment_predicates_read_the_held_stacks_components() {
        let potion = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:swiftness");
        let mut zombie = Mob::new(
            1,
            test_mob_type("minecraft:zombie", Species::Zombie, false),
            Vec3::new(1.0, 64.0, 2.0),
            0.0,
        );
        let mut player = drops::loot_entity(&zombie, None);
        player.equipment = vec![("mainhand".into(), to_loot(&potion))];
        zombie
            .extra
            .set_slot_stack(horizon_items::equipment::MAINHAND, Some(potion));
        let mob = drops::loot_entity(&zombie, None);
        let data = empty_loot_data();
        for (potion, holds) in [("minecraft:swiftness", true), ("minecraft:healing", false)] {
            let predicate = serde_json::json!({"minecraft:equipment": {"mainhand": {
                "predicates": {"minecraft:potion_contents": {"potions": potion}}}}});
            assert_eq!(
                data.entity_matches(&predicate, Some(&player)),
                holds,
                "player {potion}"
            );
            assert_eq!(
                data.entity_matches(&predicate, Some(&mob)),
                holds,
                "mob {potion}"
            );
        }
    }

    #[test]
    fn mob_mount_and_unmounted_cases_resolve_consistently() {
        let mut mount = Mob::new(
            30,
            test_mob_type("minecraft:chicken", Species::Chicken, false),
            Vec3::new(0.0, 64.0, 0.0),
            0.0,
        );
        mount.fire_ticks = 20;
        let mobs = [mount];

        let vehicle = resolve_vehicle_loot_entity(Some(30), &mobs, &[], &[], |_| false, |_| false)
            .expect("mob mount should resolve");
        assert_eq!(vehicle.kind, "minecraft:chicken");
        assert!(vehicle.living);
        assert!(vehicle.on_fire);

        assert!(resolve_vehicle_loot_entity(None, &mobs, &[], &[], |_| false, |_| false).is_none());
    }
}
