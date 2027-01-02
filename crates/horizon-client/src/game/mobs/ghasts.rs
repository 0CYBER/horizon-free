//! Happy ghasts on the game side: putting a harness on (and shearing it
//! off), riding, getting off on top, and the ghastling a dried ghast block
//! hatches.
use super::Game;
use super::level_sounds::LevelSound;
use horizon_client::actions::Action;
use horizon_client::mobs::{Mob, Species, happy_ghast};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_core::random::RandomSource;
use horizon_world::registry::BlockStateId;
use mod_api::SoundSource;

/// `canBeCollidedWith` toward a mover that is neither a player nor a happy ghast:
/// a living shulker, or an adult happy ghast held still.
pub(super) fn stops_movers(m: &Mob) -> bool {
    match m.species() {
        Species::HappyGhast => m.alive() && !m.is_baby() && happy_ghast::on_still_timeout(m),
        Species::Shulker => m.alive(),
        _ => false,
    }
}

impl Game<'_> {
    /// Whether any live collidable mod-declared general entity exists.
    fn has_collidable_general_entities(&self) -> bool {
        if let Some(remote) = self.remote.as_ref() {
            let catalog = super::general::general_type_catalog();
            return remote
                .general_entities
                .shown_iter()
                .any(|row| row.id > 0 && catalog.collidable(row.type_slot));
        }
        self.resident_entities.general.rows.iter().any(|row| {
            row.id != 0
                && row.is_collidable()
                && !self
                    .persist
                    .removals
                    .contains(&super::commands::Target::General(row.id))
        })
    }
    /// Live collidable mod-declared general entities (`Entity.canBeCollidedWith`),
    /// yielding `(id, root_vehicle, bounds)` from shown remote rows on a remote
    /// client or resident rows locally/on the server. `root_vehicle` is
    /// `Some(getRootVehicle)` when the entity rides something.
    fn visit_mod_boxes(&self, mut add: impl FnMut(u32, Option<u32>, Aabb)) {
        let mut visit = |id, riding: bool, at: Vec3, (width, height): (f64, f64)| {
            // Build from the declared size on both sides. A zero or negative extent
            // supplies no volume, even when the plane cuts a body or an exit column.
            if width <= 0.0 || height <= 0.0 {
                return;
            }
            let half = width / 2.0;
            let bounds = Aabb::new_ordered(
                Vec3::new(at.x - half, at.y, at.z - half),
                Vec3::new(at.x + half, at.y + height, at.z + half),
            );
            if bounds
                .size()
                .components()
                .iter()
                .all(|v| v.is_finite() && *v > 0.0)
            {
                add(id, riding.then(|| self.pick_root_vehicle(id)), bounds);
            }
        };
        if let Some(remote) = self.remote.as_ref() {
            let catalog = super::general::general_type_catalog();
            for row in remote.general_entities.shown_iter() {
                if row.id <= 0 || !catalog.collidable(row.type_slot) {
                    continue;
                }
                let id = row.id as u32;
                let [x, y, z] = row.position;
                visit(
                    id,
                    remote.passenger_vehicles.contains_key(&id),
                    Vec3::new(x, y, z),
                    catalog.dimensions(row.type_slot),
                );
            }
            return;
        }
        for row in self.resident_entities.general.rows.iter() {
            if row.id != 0
                && row.is_collidable()
                && !self
                    .persist
                    .removals
                    .contains(&super::commands::Target::General(row.id))
            {
                visit(
                    row.id,
                    row.mount.is_some(),
                    row.position,
                    row.effective_dimensions(),
                );
            }
        }
    }

    pub(super) fn collidable_general_entities(&self) -> Vec<(u32, Option<u32>, Aabb)> {
        let mut boxes = Vec::new();
        self.visit_mod_boxes(|id, root, bounds| boxes.push((id, root, bounds)));
        boxes
    }

    /// The boxes opted into `set_general_entity_collidable` for this body, not the camera.
    /// A player can itself carry a passenger, and an unrelated vehicle's riders still collide.
    pub(super) fn add_player_mod_boxes(
        &self,
        boxes: &mut Vec<Aabb>,
        player: u32,
        vehicle: Option<u32>,
    ) {
        let root = vehicle.map_or(player, |v| self.pick_root_vehicle(v));
        self.visit_mod_boxes(|id, mounted_on, bounds| {
            // The resident parent lookup can stop at the player: its own
            // vehicle is stored on the player/guest, not on a general row.
            if id != player && mounted_on != Some(player) && mounted_on.unwrap_or(id) != root {
                boxes.push(bounds);
            }
        });
    }
    /// Whether any entity stops movers at all (`stand_entity_collisions` would not be empty): a
    /// boat, a living shulker, a held-still happy ghast, or a collidable mod general entity.
    pub(in crate::game) fn stand_obstacles_exist(&self) -> bool {
        !self.boats.is_empty()
            || self.mobs.iter().any(stops_movers)
            || self.has_collidable_general_entities()
    }
    /// Client `EntityGetter.getEntityCollisions` for the player: the
    /// entities that `canBeCollidedWith` it, solid happy ghasts, living
    /// shulkers (`Shulker.canBeCollidedWith`), boats
    /// (`AbstractBoat.canBeCollidedWith`), and collidable mod general entities,
    /// except the player's own vehicle chain.
    pub(super) fn player_entity_collisions(&self) -> Vec<Aabb> {
        let mut boxes = self.player_vanilla_collisions();
        if self.player.is_some() {
            self.add_player_mod_boxes(&mut boxes, self.own_entity_id() as u32, self.riding);
        }
        boxes
    }

    pub(super) fn player_vanilla_collisions(&self) -> Vec<Aabb> {
        let Some(p) = &self.player else {
            return Vec::new();
        };
        self.mobs
            .iter()
            .filter(|m| {
                (m.species() == horizon_client::mobs::Species::HappyGhast
                    && Some(m.id) != self.riding
                    && happy_ghast::collides_with_player(m, p.position.y))
                    || (m.species() == horizon_client::mobs::Species::Shulker && m.alive())
            })
            .map(|m| m.bounds())
            .chain(
                self.boats
                    .iter()
                    .filter(|b| Some(b.id) != self.riding)
                    .map(|b| self.client_boat_bounds(b)),
            )
            .collect()
    }
    /// `EntityGetter.getEntityCollisions` for a mover that is neither a player nor a
    /// happy ghast (a dropped item, an armor stand, primed TNT, a falling block): the
    /// entities whose `canBeCollidedWith(mover)` is true, the same for all of them. A
    /// boat always, a living shulker, a collidable mod general entity, and a happy ghast
    /// only while it is held still (`isOnStillTimeout`): a player on its back keeps it
    /// still, so an item dropped there stays on top. A minecart keeps `Entity`'s false
    /// (`AbstractMinecart` overrides only `canCollideWith`), so an item falls through it.
    pub(super) fn item_entity_collisions(&self) -> Vec<Aabb> {
        self.mobs
            .iter()
            .filter(|m| stops_movers(m))
            .map(|m| m.bounds())
            .chain(self.boats.iter().map(|b| self.client_boat_bounds(b)))
            .chain(
                self.collidable_general_entities()
                    .into_iter()
                    .map(|(_, _, bounds)| bounds),
            )
            .collect()
    }
    pub(super) fn guest_vanilla_colliders(&self) -> impl Iterator<Item = (u32, Aabb)> + '_ {
        self.mobs
            .iter()
            .filter(|m| stops_movers(m))
            .map(|m| (m.id, m.bounds()))
            .chain(self.boats.iter().map(|b| (b.id, b.bounds())))
    }

    /// Server `EntityGetter.getEntityCollisions` for a guest's move
    /// (`ServerGamePacketListenerImpl.handlePlayerPositionChange`), written into the hub
    /// before it drains the guests' packets. On the server `HappyGhast.canBeCollidedWith`
    /// is the still timeout for a player too, so a guest collides with what an item does
    /// ([`Self::item_entity_collisions`]). A passenger's move replays no collision, so no
    /// vehicle is left out (`isPassengerOfSameVehicle`).
    /// `ids`: whose each box is. The mod boxes come last, with their roots so each
    /// walking guest can leave out its own passengers without dropping anyone else's.
    pub(in crate::game) fn guest_entity_collisions(
        &self,
        into: &mut Vec<Aabb>,
        ids: &mut Vec<u32>,
        mod_roots: &mut Vec<u32>,
    ) {
        ids.clear();
        into.clear();
        mod_roots.clear();
        for (id, bounds) in self.guest_vanilla_colliders() {
            ids.push(id);
            into.push(bounds);
        }
        self.visit_mod_boxes(|id, root, bounds| {
            ids.push(id);
            into.push(bounds);
            mod_roots.push(root.unwrap_or(id));
        });
    }
    /// [`Self::item_entity_collisions`] for an armor stand, which mobs can ride
    /// (`/ride`): each mob's box comes with the vehicle at the bottom of what it rides,
    /// so the stand leaves its own riders out (`isPassengerOfSameVehicle`, through the
    /// grid's `near_except`).
    pub(super) fn stand_entity_collisions(&self) -> horizon_client::entities::ObstacleGrid {
        let mut boxes = Vec::new();
        let mut roots = Vec::new();
        for (j, m) in self.mobs.iter().enumerate() {
            if stops_movers(m) {
                boxes.push(m.bounds());
                roots.push(m.extra.mount.and_then(|_| self.mob_root_vehicle(j)));
            }
        }
        for b in &self.boats {
            boxes.push(self.client_boat_bounds(b));
            roots.push(None);
        }
        for (_, root, bounds) in self.collidable_general_entities() {
            boxes.push(bounds);
            roots.push(root);
        }
        horizon_client::entities::ObstacleGrid::with_roots(boxes, roots)
    }
    /// `HappyGhast.mobInteract`. Returns whether the click was used.
    pub(super) fn interact_happy_ghast(&mut self, index: usize, item: &str) -> bool {
        let m = &self.mobs[index];
        if !m.alive() || Some(m.id) == self.riding {
            return false;
        }
        if m.is_baby() {
            // Animal.mobInteract: food grows it up.
            return false;
        }
        let sneaking = self.keys.held(Action::Sneak);
        let harnessed = m.extra.body_id().is_some();
        // Equippable.equipOnInteract: a harness goes on a bare adult.
        if item.ends_with("_harness") && item.starts_with("minecraft:") && !harnessed {
            let held = self.held().cloned().map(|mut stack| {
                stack.count = 1;
                stack
            });
            self.mobs[index].extra.set_body_stack(held);
            horizon_client::mobs::finalize::guarantee_equipped_drop(
                &mut self.mobs[index],
                horizon_items::equipment::BODY,
            );
            let m = &mut self.mobs[index];
            let (id, feet) = (m.id, [m.position.x, m.position.y, m.position.z]);
            // LivingEntity.onEquipItem: a silent mob draws no seed.
            if !m.silent {
                let (seed, source) = (m.random.next_long(), m.sound_source().index());
                self.audio.play_seeded(
                    "minecraft:entity.happy_ghast.equip",
                    Some(feet),
                    1.0,
                    1.0,
                    seed,
                    Some(source),
                );
            }
            self.consume_held_for_transfer();
            self.mob_equip_event(id, feet, true);
            return true;
        }
        // Entity.interact: shears take the harness off again
        // (`Equippable.canBeSheared`), not from a ridden ghast
        // (`canShearEquipment`) nor by a sneaking player.
        if self.held_shears(super::item_abilities::ability::SHEARS_REMOVE_ARMOR)
            && !sneaking
            && self.mount_passenger_count(m.id) == 0
            && let Some(harness) = m.extra.body_stack()
            && let Some(sound) = horizon_client::item_sync::sheared_from(harness, "body")
            && !self.kept_on(harness)
        {
            self.shear_equipment(index, horizon_items::equipment::BODY, sound.as_deref());
            return true;
        }
        if harnessed && !sneaking {
            // doPlayerRide: `player.startRiding(this)`, which keeps the
            // rider's view (`ServerPlayer.startRiding`'s `Relative.ROTATION`).
            let id = self.mobs[index].id;
            let species = self.mobs[index].species();
            if self.mount_passenger_count(id) >= Self::mount_capacity(species) {
                // `SUCCESS` even when `startRiding` finds no seat.
                return true;
            }
            if !self.native_may_board(id) {
                return true;
            }
            self.break_leash(id, true, false);
            // `addPassenger`: the goggles sound is for the first rider aboard
            // (`!isVehicle` before it joins), whoever rides already.
            let was_empty = self.mount_passenger_count(id) == 0;
            // addPassenger: the rider is not standing on top, so no still
            // timeout.
            self.mobs[index].extra.counter = 0;
            self.mount.reset_jump();
            if was_empty {
                let down = happy_ghast::goggles(true, &self.mobs[index]);
                let _ = self.handle_mob_events(down.into_iter().collect());
            }
            self.start_riding(id);
            return true;
        }
        false
    }
    /// Getting off lands on top of it.
    pub(super) fn dismount_happy_ghast(&mut self, id: u32) {
        // `HappyGhast.removePassenger`: held still for half a second either
        // way, and with no one aboard (`!isVehicle` after the removal) the
        // ghast forgets its home and the goggles go up.
        let empty = self.mount_passenger_count(id) == 0;
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
            m.extra.counter = 10;
            if empty {
                m.ai.clear_home();
            }
        }
        let Some(m) = self.mobs.iter().find(|m| m.id == id) else {
            return;
        };
        let top = super::mounts::on_top(m);
        let up = empty.then(|| happy_ghast::goggles(false, m)).flatten();
        if let Some(p) = self.player.as_mut() {
            p.position = top;
            p.velocity = Vec3::ZERO;
        }
        let _ = self.handle_mob_events(up.into_iter().collect());
    }
    /// Every passenger aboard `vehicle`, whoever it is: mob riders, general
    /// rows, armor stands, the riders only the saved-tree slots carry
    /// (boats, carts, displays), every guest (the acting one included) and
    /// the host. This is `Entity.isVehicle` for the goggles gates — unlike
    /// `mount_passenger_count`, a boarding-capacity count that leaves the
    /// acting player (and the host in its own turn) out and never sees a
    /// general row, nobody aboard is left out here.
    pub(in crate::game) fn aboard_passenger_count(&self, vehicle: u32) -> usize {
        let mut aboard: std::collections::HashSet<u32> = std::collections::HashSet::new();
        // The stores that carry their riders' vehicle link directly. Their
        // ids are kept whole so a live slot naming one of them is judged by
        // the link, never by a slot a stopped ride left behind.
        let mut direct: std::collections::HashSet<u32> = std::collections::HashSet::new();
        for m in self.mob_objects() {
            direct.insert(m.id);
            if m.extra.mount == Some(vehicle) && !m.removed {
                aboard.insert(m.id);
            }
        }
        for row in &self.resident_entities.general.rows {
            direct.insert(row.id);
            if row.mount == Some(vehicle) {
                aboard.insert(row.id);
            }
        }
        for stand in &self.armor_stands {
            direct.insert(stand.id);
            if stand.vehicle == Some(vehicle) {
                aboard.insert(stand.id);
            }
        }
        // Riders only the slots carry (boats, carts, displays and the like).
        if let Some(slots) = self.persist.passenger_slots.get(&vehicle) {
            for slot in slots {
                if let crate::game::persist::PassengerSlot::Live(id) = slot
                    && !direct.contains(id)
                    && self.passenger_present(*id)
                {
                    aboard.insert(*id);
                }
            }
        }
        // Every guest, the acting one included.
        if let Some(host) = &self.lan {
            for g in &host.hub.guests {
                if self.guest_current_vehicle(g.conn) == Some(vehicle) {
                    aboard.insert(g.entity_id as u32);
                }
            }
        }
        aboard.len() + usize::from(self.host_current_vehicle() == Some(vehicle))
    }
    /// `HappyGhast.addPassenger`: the goggles go down for the first passenger
    /// aboard (`!isVehicle` before it joins), whoever rides — a player or a
    /// mob, by click, `/ride` or a mod's `startRiding`. Call before the rider
    /// is linked to `vehicle`; a click's own emission is in
    /// [`Self::interact_happy_ghast`].
    pub(in crate::game) fn happy_ghast_goggles_down(&mut self, vehicle: u32) {
        let Some(m) = self.mobs.iter().find(|m| m.id == vehicle) else {
            return;
        };
        if m.species() != Species::HappyGhast || self.aboard_passenger_count(vehicle) > 0 {
            return;
        }
        let down = happy_ghast::goggles(true, m);
        let _ = self.handle_mob_events(down.into_iter().collect());
    }
    /// `HappyGhast.removePassenger` for a mob (or general-row) rider getting
    /// off: held still for half a second either way, and with no one aboard
    /// (`!isVehicle` after the removal) the ghast forgets its home and the
    /// goggles go up. Call after the rider is unlinked from `vehicle`; a
    /// player's own getting-off is [`Self::dismount_happy_ghast`].
    pub(in crate::game) fn happy_ghast_passenger_left(&mut self, vehicle: u32) {
        let empty = self.aboard_passenger_count(vehicle) == 0;
        let up = {
            let Some(m) = self.mobs.iter_mut().find(|m| m.id == vehicle) else {
                return;
            };
            if m.species() != Species::HappyGhast {
                return;
            }
            m.extra.counter = 10;
            if empty {
                m.ai.clear_home();
                happy_ghast::goggles(false, m)
            } else {
                None
            }
        };
        let _ = self.handle_mob_events(up.into_iter().collect());
    }
    /// `DriedGhastBlock.spawnGhastling`: a ghastling facing the way the block did.
    pub(super) fn spawn_ghastling(&mut self, pos: [i32; 3], state: BlockStateId) {
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]),
            f64::from(pos[2]) + 0.5,
        ];
        let facing = self
            .pack
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get("facing").cloned());
        let yaw = match facing.as_deref() {
            Some("north") => 180.0,
            Some("east") => 270.0,
            Some("west") => 90.0,
            _ => 0.0,
        };
        if let Some(id) = self.spawn_mob_raw("minecraft:happy_ghast", at, false)
            && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
        {
            // DriedGhastBlock.spawnGhastling sets the baby age before
            // addFreshEntity, so ageBoundaryReached runs the ghastling setup
            // (`babyGhastSetup`) while the mob is still being hatched: its
            // goals, navigation and brain are a ghastling's before its first
            // tick, not an adult's until the next aiStep.
            horizon_client::mobs::finalize::set_age(m, -24000, None);
            m.yaw = yaw;
            m.body_yaw = yaw;
            m.head_yaw = yaw;
            // DriedGhastBlock.spawnGhastling: level.playSound(null, ghastling,
            // GHASTLING_SPAWN, BLOCKS, 1, 1).
            let (id, at) = (m.id, [m.position.x, m.position.y, m.position.z]);
            let sound = LevelSound::new("minecraft:entity.ghastling.spawn", at, 1.0, 1.0)
                .in_source(SoundSource::Blocks);
            self.play_bound_sound(sound, id, None);
        }
    }
}

#[cfg(test)]
mod ghastling_hatch_tests {
    #[test]
    #[ignore = "daily"]
    fn hatched_ghastling_spawns_non_persistent() {
        super::super::native_entity_refs::tests::with_game(|game| {
            let dried = game
                .pack
                .assets
                .registry
                .default_state("minecraft:dried_ghast")
                .expect("minecraft:dried_ghast state");
            game.spawn_ghastling([4, 64, 4], dried);
            let hatched = game
                .mobs
                .iter()
                .find(|m| m.kind.id == "minecraft:happy_ghast")
                .expect("hatched ghastling should spawn");
            assert!(
                !hatched.persistent,
                "DriedGhastBlock.spawnGhastling must not mark hatched ghastlings persistent"
            );
            assert!(
                hatched.is_baby(),
                "hatched ghastling should start as a baby"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn collidable_general_entities_join_entity_collision_queries() {
        use crate::game::general::{GeneralRow, general_type_catalog, with_test_general_catalog};
        use horizon_core::geometry::{Aabb, Vec3};

        let solid_decl = mod_api::__private::GeneralEntityTypeDeclaration {
            mod_id: "mymod".to_owned(),
            id: "mymod:chain_collision".to_owned(),
            width: 0.25,
            height: 0.375,
            collidable: true,
            ..Default::default()
        };
        let ghost_decl = mod_api::__private::GeneralEntityTypeDeclaration {
            mod_id: "mymod".to_owned(),
            id: "mymod:ghost".to_owned(),
            width: 0.5,
            height: 0.5,
            collidable: false,
            ..Default::default()
        };

        with_test_general_catalog(&[solid_decl, ghost_decl], || {
            let catalog = general_type_catalog();
            let solid_slot = catalog.slot("mymod:chain_collision").unwrap();
            let ghost_slot = catalog.slot("mymod:ghost").unwrap();
            assert!(catalog.collidable(solid_slot));
            assert!(!catalog.collidable(ghost_slot));

            super::super::native_entity_refs::tests::with_game(|game| {
                game.player = Some(
                    horizon_client::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::new(0.5, 65.0, 0.5),
                    )
                    .unwrap(),
                );
                let make_row = |id: u32, type_slot: usize, position: Vec3| GeneralRow {
                    id,
                    uuid: [id as i32, 0, 0, 1],
                    join: horizon_client::join_seq::JoinSeq::UNJOINED,
                    type_slot,
                    position,
                    previous: position,
                    velocity: Vec3::ZERO,
                    rotation: [0.0, 0.0],
                    previous_rotation: [0.0, 0.0],
                    on_ground: false,
                    age: 0,
                    dimensions_override: None,
                    render_bounds_override: None,
                    pickable_override: None,
                    fall_distance: 0.0,
                    payload_version: 1,
                    payload_bytes: Vec::new(),
                    custom_name: None,
                    custom_name_visible: false,
                    mount: None,
                    vehicle_order: 0,
                    boarding_cooldown: 0,
                    attachment_lifetime: Default::default(),
                    base: Default::default(),
                };

                assert!(!game.stand_obstacles_exist());

                let solid_pos = Vec3::new(3.0, 65.0, 3.0);
                let ghost_pos = Vec3::new(5.0, 65.0, 5.0);
                game.resident_entities
                    .general
                    .rows
                    .push(make_row(501, solid_slot, solid_pos));
                game.resident_entities
                    .general
                    .rows
                    .push(make_row(502, ghost_slot, ghost_pos));

                let expected = Aabb::new(
                    Vec3::new(2.875, 65.0, 2.875),
                    Vec3::new(3.125, 65.375, 3.125),
                );

                assert!(game.stand_obstacles_exist());
                assert_eq!(game.player_entity_collisions(), vec![expected]);
                assert_eq!(game.item_entity_collisions(), vec![expected]);

                let mut guest_boxes = Vec::new();
                let mut guest_ids = Vec::new();
                game.guest_entity_collisions(&mut guest_boxes, &mut guest_ids, &mut Vec::new());
                assert_eq!(guest_boxes, vec![expected]);
                assert_eq!(guest_ids, vec![501]);

                let mut near = Vec::new();
                game.stand_entity_collisions()
                    .near(expected.inflate(Vec3::new(0.5, 0.5, 0.5)), &mut near);
                assert_eq!(near, vec![expected]);

                // Riding the collidable entity excludes it from the player's own collisions.
                game.riding = Some(501);
                assert!(game.player_entity_collisions().is_empty());
                game.riding = None;

                // Clients build the box from the declared size, so the server may not override it.
                let solid = game.entity(501).expect("the solid row resolves");
                assert!(!game.entity_set_dimensions(solid, 2.0, 2.0));
                assert_eq!(game.item_entity_collisions(), vec![expected]);
                let ghost = game.entity(502).expect("the ghost row resolves");
                assert!(game.entity_set_dimensions(ghost, 2.0, 2.0));

                // Nested vehicle chain: cart (600) -> intermediate general (502) ->
                // collidable general (501) must not block the cart's own movement.
                let cart = super::super::minecarts::Minecart::new(
                    600,
                    super::super::minecarts::CartKind::Rideable,
                    solid_pos,
                );
                game.carts.push(cart);
                let cart_ref = game.carts[0].clone();
                assert!(
                    game.cart_entity_collisions(&cart_ref).contains(&expected),
                    "unmounted collidable general entity should block a nearby cart"
                );
                game.resident_entities.general.rows[1].mount = Some(600);
                game.resident_entities.general.rows[0].mount = Some(502);
                assert!(
                    !game.cart_entity_collisions(&cart_ref).contains(&expected),
                    "nested collidable passenger must not block its root cart"
                );
            });
        });
    }
}

#[cfg(test)]
mod item_collision_tests {
    use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
    use horizon_client::chunk::Chunk;
    use horizon_core::position::ChunkPos;
    use std::sync::Arc;

    /// An item dropped onto a minecart falls through it to the floor, and one
    /// dropped onto a boat rests on the boat (`canBeCollidedWith`).
    #[test]
    #[ignore = "daily"]
    fn a_dropped_item_rests_on_a_boat_but_falls_through_a_minecart() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.game_dir = Some(
            std::env::temp_dir().join(format!("horizon-item-cart-unit-{}", std::process::id())),
        );
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        game.build_registries();
        game.set_allow_commands(true);
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap()
            .0;
        let mut chunk = Chunk::empty(0, 0);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set(x, 199, z, stone);
            }
        }
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        game.load_ticking_neighbourhood(0, 0);
        assert!(game.run_command("forceload add 0 0"));
        assert!(game.run_command("summon minecart 4.5 200 4.5"));
        assert!(game.run_command("summon oak_boat 10.5 200 10.5"));
        for (x, z) in [(4.5, 4.5), (10.5, 10.5)] {
            assert!(game.run_command(&format!(
                "summon item {x} 201.5 {z} {{Item:{{id:\"minecraft:stick\",count:1}},Motion:[0.0d,0.0d,0.0d]}}"
            )));
        }
        for _ in 0..60 {
            game.tick_world(true).unwrap();
        }
        let rest = |x: f64| {
            game.dropped
                .iter()
                .find(|d| (d.position.x - x).abs() < 0.5)
                .map(|d| d.position.y)
                .unwrap()
        };
        assert_eq!(rest(4.5), 200.0, "through the minecart to the stone");
        let boat_top = game.boats[0].bounds().max_position().y;
        assert_eq!(rest(10.5), boat_top, "on the boat");
    }
}
