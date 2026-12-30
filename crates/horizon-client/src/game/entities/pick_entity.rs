//! Pick Block on an entity (`Minecraft.pickBlockOrEntity`'s entity case and
//! `ServerGamePacketListenerImpl.handlePickItemFromEntity`): the client aims,
//! the server answers with `Entity.getPickResult`.
use super::{Game, interact_location, lan_actions::guest_within_entity_range, ray_box};
use horizon_client::{
    fast_hash::FxHashMap,
    items::ItemStack,
    mobs::{Mob, Species, sulfur_cube},
    save::uuid_text,
};
use horizon_core::geometry::Vec3;
use mod_api::{CrosshairTarget, EntityRef};
use std::cell::OnceCell;

/// `Entity.canBePickedFromInside`, with `SulfurCube`'s override: a sulfur
/// cube carrying a block cannot be picked when the view ray starts inside
/// its bounding box (`!this.hasBodyItem()`).
pub(super) fn mob_can_be_picked_from_inside(m: &Mob) -> bool {
    m.species() != Species::SulfurCube || !sulfur_cube::has_body(m)
}

/// The root vehicle of `id` under `parent_of` (`Entity.getRootVehicle()`):
/// follow the vehicle chain to its end, however long it is. A cycle (which
/// vanilla recursion would not survive) resolves to the smallest id in the
/// cycle, so every chain entering it shares one representative.
pub(super) fn root_with_parents(id: u32, parent_of: &dyn Fn(u32) -> Option<u32>) -> u32 {
    // Most entities ride nothing: their own root, without the cycle path's allocation.
    let mut current = match parent_of(id) {
        Some(parent) if parent != id => parent,
        _ => return id,
    };
    let mut path: Vec<u32> = vec![id];
    loop {
        if let Some(at) = path.iter().position(|&seen| seen == current) {
            return *path[at..].iter().min().unwrap();
        }
        path.push(current);
        match parent_of(current) {
            Some(parent) if parent != current => current = parent,
            _ => return current,
        }
    }
}

/// `ProjectileUtil.getEntityHitResult`: `LocalPlayer.pick` interpolates the
/// camera ray, not the candidates. Use the same current feet for rejection,
/// clipping and the hit location sent back to the server.
pub(super) fn pick_mob_within(
    mobs: &[Mob],
    eye: [f64; 3],
    dir: [f64; 3],
    reach: f64,
    skipped: [Option<u32>; 2],
    camera_root: Option<u32>,
    parent_of: &dyn Fn(u32) -> Option<u32>,
) -> Option<(usize, f64, [f64; 3])> {
    let mut best: Option<(usize, f64, [f64; 3])> = None;
    // Conservative rejection before computing pose/dims/bounds and ray-AABB intersection:
    // every vanilla unscaled mob fits well within 16 blocks of `m.position`.
    let cheap_limit = reach + 16.0;
    for (i, m) in mobs.iter().enumerate() {
        // ProjectileUtil.getEntityHitResult skips the mob the player rides (it shares
        // the root vehicle) and the camera entity the pick starts from. CAN_BE_PICKED
        // is isPickable, `!isRemoved` rather than alive (a health-0 fake player still
        // answers a click), and NO_SPECTATORS skips a player in spectator mode.
        if m.removed || m.extra.spectator || skipped.contains(&Some(m.id)) {
            continue;
        }
        let feet = m.presentation_pose().current();
        if m.extra.model_scale <= 1.0
            && m.extra.size == 0
            && m.size_answer.is_none()
            && ((feet.x - eye[0]).abs() > cheap_limit
                || (feet.z - eye[2]).abs() > cheap_limit
                || (feet.y - eye[1]).abs() > cheap_limit)
        {
            continue;
        }
        // After the distance test: a skipped mob is skipped whichever test drops it.
        if camera_root.is_some_and(|root| root_with_parents(m.id, parent_of) == root) {
            continue;
        }
        if let Some(t) = ray_box(eye, dir, reach, m.bounds_at(feet))
            && (t > 0.0 || mob_can_be_picked_from_inside(m))
            && best.is_none_or(|b| t < b.1)
        {
            let point = Vec3::new(
                eye[0] + dir[0] * t,
                eye[1] + dir[1] * t,
                eye[2] + dir[2] * t,
            );
            best = Some((i, t, interact_location(point, feet)));
        }
    }
    best
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct CrosshairEntityHit {
    id: i32,
    distance: f64,
    pickable: bool,
    suggest_uuid: bool,
}

fn nearest_entity(
    hits: [Option<CrosshairEntityHit>; 5],
    block_distance: Option<f64>,
) -> Option<CrosshairEntityHit> {
    hits.into_iter().flatten().fold(None, |best, hit| {
        if block_distance.is_none_or(|distance| hit.distance < distance)
            && best.is_none_or(|best| hit.distance < best.distance)
        {
            Some(hit)
        } else {
            best
        }
    })
}

impl Game<'_> {
    fn pick_vehicle_parent(&self, id: u32) -> Option<u32> {
        if let Some(r) = self.remote.as_ref() {
            if r.entity_id > 0 && r.entity_id as u32 == id {
                return self
                    .riding
                    .or_else(|| r.passenger_vehicles.get(&id).map(|seat| seat.vehicle));
            }
            if let Some(seat) = r.passenger_vehicles.get(&id) {
                return Some(seat.vehicle);
            }
        }
        if let Some(m) = self.mobs.iter().find(|m| m.id == id) {
            return m.extra.mount;
        }
        if let Some(a) = self.armor_stands.iter().find(|a| a.id == id) {
            return a.vehicle;
        }
        if let Some(i) = self.interactions.get(&(id as i32)) {
            return i.vehicle;
        }
        if let Some(d) = self.text_displays.get(&(id as i32)) {
            return d.vehicle;
        }
        if let Some(row) = self.general_row(id)
            && !self.target_removed(&crate::game::commands::Target::General(id))
        {
            return row.mount;
        }
        None
    }

    pub(super) fn pick_root_vehicle(&self, id: u32) -> u32 {
        root_with_parents(id, &|id| self.pick_vehicle_parent(id))
    }

    /// The root vehicle of the entity the camera starts from (the spectated
    /// entity, else the remote player, else the vehicle being ridden), when
    /// the pick starts from one. Resolved once per pick by callers that test
    /// many candidates against it.
    pub(super) fn camera_root_vehicle(&self) -> Option<u32> {
        if let Some(camera) = self.remote_camera_id() {
            Some(self.pick_root_vehicle(camera))
        } else if let Some(r) = self.remote.as_ref().filter(|r| r.entity_id > 0) {
            Some(self.pick_root_vehicle(r.entity_id as u32))
        } else {
            self.riding.map(|v| self.pick_root_vehicle(v))
        }
    }

    /// Every known passenger→vehicle link, in the priority `pick_vehicle_parent` scans them.
    fn vehicle_links(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        let remote = self.remote.as_ref();
        let own = remote
            .filter(|r| r.entity_id > 0)
            .and_then(|r| Some((r.entity_id as u32, self.riding?)));
        let seats = remote.into_iter().flat_map(|r| {
            r.passenger_vehicles
                .iter()
                .map(|(&child, seat)| (child, seat.vehicle))
        });
        let mobs = self
            .mobs
            .iter()
            .filter_map(|m| Some((m.id, m.extra.mount?)));
        let stands = self
            .armor_stands
            .iter()
            .filter_map(|a| Some((a.id, a.vehicle?)));
        let interactions = self
            .interactions
            .iter()
            .filter_map(|(&id, i)| Some((u32::try_from(id).ok()?, i.vehicle?)));
        let displays = self
            .text_displays
            .iter()
            .filter_map(|(&id, d)| Some((u32::try_from(id).ok()?, d.vehicle?)));
        let rows = self
            .resident_entities
            .general
            .rows
            .iter()
            .filter_map(|row| {
                let vehicle = row.mount?;
                let removed = self.target_removed(&crate::game::commands::Target::General(row.id));
                (!removed).then_some((row.id, vehicle))
            });
        own.into_iter()
            .chain(seats)
            .chain(mobs)
            .chain(stands)
            .chain(interactions)
            .chain(displays)
            .chain(rows)
            .filter(|&(child, parent)| child != 0 && parent != 0 && child != parent)
    }

    /// The links as one map, so a pick over many candidates pays one build instead of a list
    /// scan per chain step, for asking which entities have `root` as their root vehicle. With
    /// nothing riding `root` that is `root` alone, which an empty map answers: most frames, and
    /// several picks a frame ask.
    pub(super) fn vehicle_parents(&self, root: Option<u32>) -> FxHashMap<u32, u32> {
        let mut parents = FxHashMap::default();
        if root.is_some_and(|root| self.vehicle_links().any(|(_, parent)| parent == root)) {
            for (child, parent) in self.vehicle_links() {
                parents.entry(child).or_insert(parent);
            }
        }
        parents
    }

    /// Whether `id` is the camera entity or shares its root vehicle chain
    /// (`Entity.isPassengerOfSameVehicle(cameraEntity)` in `GameRenderer.pick` /
    /// `ProjectileUtil.getEntityHitResult`).
    pub(super) fn same_camera_vehicle_chain(&self, id: u32) -> bool {
        if id == 0 {
            return false;
        }
        // The camera entity itself shares its own root, so the root
        // comparison covers it.
        self.camera_root_vehicle()
            .is_some_and(|root| self.pick_root_vehicle(id) == root)
    }

    /// [`Self::same_camera_vehicle_chain`] for a pick over many candidates: the camera's root and
    /// the parent links are read once, at the first candidate, not searched for again for each.
    /// Also true for what a mod aimed the crosshair past ([`Self::crosshair_skips`]).
    pub(super) fn camera_chain(&self) -> impl Fn(u32) -> bool + '_ {
        let chain = OnceCell::new();
        move |id| {
            if self.crosshair_skips(id) {
                return true;
            }
            let (root, parents) = chain.get_or_init(|| {
                let root = self.camera_root_vehicle();
                let parents = self.vehicle_parents(root);
                (root, parents)
            });
            id != 0
                && root.is_some_and(|root| {
                    root_with_parents(id, &|id| parents.get(&id).copied()) == root
                })
        }
    }

    /// `LocalPlayer.pick`: a live, tracked falling block is pickable using its 0.98 cube.
    pub(super) fn falling_block_hit(&self, reach: f64) -> Option<(&super::FallingBlock, f64)> {
        let (eye, direction) = self.aim()?;
        let in_chain = self.camera_chain();
        // Only `entity_size` resizes the client's copy. Without a listener, don't
        // look each of them up: several picks a frame visit every falling block.
        let resized = mod_api::__private::listened(mod_api::HookId::EntitySize);
        // Every pick visits every falling block, several times a frame: one whose position is
        // out of the ray's reach is passed over before its box is made, and the camera's
        // vehicle chain is walked only for a block the ray meets. A mod's size listener is
        // asked about each block, as it was, and a block it resized can reach further.
        let far = |at: Vec3| {
            (at.x - eye[0]).abs() > reach + 2.0
                || (at.y - eye[1]).abs() > reach + 2.0
                || (at.z - eye[2]).abs() > reach + 2.0
        };
        self.falling
            .iter()
            .filter(|f| f.id != 0 && (resized || f.size_answer.is_some() || !far(f.position)))
            .filter_map(|f| {
                let bounds = if resized {
                    if in_chain(f.id) {
                        return None;
                    }
                    self.client_falling_block_bounds(f)
                } else {
                    f.bounds()
                };
                let distance = ray_box(eye, direction, reach, bounds)?;
                (distance < reach && (resized || !in_chain(f.id))).then_some((&**f, distance))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// Nearest opt-in pickable declared general entity along the crosshair ray
    /// within `reach` (`Entity.isPickable`), skipping entities sharing the
    /// camera's root vehicle chain.
    pub(super) fn general_entity_hit(&self, reach: f64) -> Option<(i32, f64, [f64; 3])> {
        let (eye, direction) = self.aim()?;
        let in_chain = self.camera_chain();
        if let Some(remote) = self.remote.as_ref() {
            let catalog = super::general::general_type_catalog();
            return remote
                .general_entities
                .shown_iter()
                .filter(|row| {
                    row.id > 0
                        && row
                            .pickable
                            .unwrap_or_else(|| catalog.pickable(row.type_slot))
                        && !in_chain(row.id as u32)
                })
                .filter_map(|row| {
                    let (width, height) = catalog.dimensions(row.type_slot);
                    let half = width / 2.0;
                    let p = row.position;
                    let bounds = horizon_core::geometry::Aabb::new(
                        Vec3::new(p[0] - half, p[1], p[2] - half),
                        Vec3::new(p[0] + half, p[1] + height, p[2] + half),
                    );
                    let distance = ray_box(eye, direction, reach, bounds)?;
                    (distance < reach).then_some((row.id, distance, p))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1));
        }
        use super::entity::Entity as _;
        self.resident_entities
            .general
            .rows
            .iter()
            .filter(|row| {
                row.id != 0
                    && row.is_pickable()
                    && !self.target_removed(&crate::game::commands::Target::General(row.id))
                    && !in_chain(row.id)
            })
            .filter_map(|row| {
                let distance = ray_box(eye, direction, reach, row.bounds())?;
                (distance < reach).then_some((
                    row.id as i32,
                    distance,
                    [row.position.x, row.position.y, row.position.z],
                ))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    fn crosshair_entity_hit(&self) -> Option<CrosshairEntityHit> {
        if let Some(entity) = self.targeting().entity {
            let (_, distance) = self.targeting_entity_hit(entity)?;
            return Some(CrosshairEntityHit {
                id: entity.id() as i32,
                distance,
                pickable: !matches!(
                    self.native_client_entity_target(entity)?,
                    crate::game::commands::Target::Projectile(_)
                        | crate::game::commands::Target::DragonPart(_)
                        | crate::game::commands::Target::Other(_)
                ),
                suggest_uuid: self.level_dragon_part(entity.id()).is_none(),
            });
        }
        let hit = |id: u32, distance, pickable| CrosshairEntityHit {
            id: id as i32,
            distance,
            pickable,
            suggest_uuid: true,
        };
        let hits = [
            self.remote_object_hit(true).map(|object| {
                hit(
                    object.id as u32,
                    object.distance,
                    !self.interactions.contains_key(&object.id),
                )
            }),
            self.mob_hit()
                .map(|(index, distance, _)| hit(self.mobs[index].id, distance, true)),
            self.redirectable_hit().map(|(index, distance)| {
                hit(self.creatures.projectiles[index].id, distance, false)
            }),
            self.dragon_hit().map(|(id, distance)| CrosshairEntityHit {
                id: id as i32,
                distance,
                pickable: false,
                suggest_uuid: false,
            }),
            self.remote_knot_hit()
                .map(|(id, distance, _)| hit(id as u32, distance, true)),
        ];
        if hits.iter().all(Option::is_none) {
            return None;
        }
        nearest_entity(hits, self.block_distance())
    }

    /// The ordinary block-or-entity pick (Minecraft.hitResult), using the
    /// game's targeting ray, reach and occlusion. None without a client world
    /// or on a miss. Entity hits carry this client level's epoch. Unlike
    /// view_hit, this never traces distant terrain.
    pub(super) fn crosshair_target(&self) -> Option<CrosshairTarget> {
        if !self.native_window() || self.title.is_some() {
            return None;
        }
        self.player.as_ref()?;
        if let Some(entity) = self.targeting().entity {
            let (point, _) = self.targeting_entity_hit(entity)?;
            return Some(CrosshairTarget::Entity { entity, point });
        }
        if let Some(hit) = self.crosshair_entity_hit() {
            let (eye, direction) = self.aim()?;
            let point = std::array::from_fn(|axis| eye[axis] + direction[axis] * hit.distance);
            return Some(CrosshairTarget::Entity {
                entity: EntityRef::new(self.native_lifecycle.epoch()?, hit.id as u32),
                point,
            });
        }
        let hit = self.pick()?;
        self.crosshair_block(&hit)
    }

    /// The entity the crosshair hits before any block, as `Entity.getId`; an
    /// entity with nothing to pick (a projectile, a player, the dragon) is
    /// `Some(None)`. `None` when the view hits a block or nothing.
    pub(super) fn pick_entity_hit_at(&self) -> Option<(f64, Option<i32>)> {
        self.crosshair_entity_hit()
            .map(|hit| (hit.distance, hit.pickable.then_some(hit.id)))
    }
    pub(super) fn pick_entity_hit(&self) -> Option<Option<i32>> {
        self.pick_entity_hit_at().map(|hit| hit.1)
    }

    /// `ClientSuggestionProvider.getSelectedEntities`: the UUID
    /// (`Entity.getStringUUID`) of the entity the crosshair hits before any
    /// block (`Minecraft.hitResult` an `EntityHitResult`).
    pub(super) fn crosshair_entity_uuid(&self) -> Option<String> {
        self.crosshair_entity_hit()
            .filter(|hit| hit.suggest_uuid)
            .and_then(|hit| self.persist.uuids.get(&(hit.id as u32)).copied())
            .map(uuid_text)
    }

    /// `Entity.getPickResult` of the entity `id`: a mob's spawn egg, the item
    /// of a boat, minecart, armor stand, cushion, painting, item frame (the
    /// framed item when it holds one), end crystal, leash knot, or ender dragon
    /// (and its parts).
    pub(super) fn pick_result_of(&self, id: i32) -> Option<ItemStack> {
        let id = u32::try_from(id).ok()?;
        let item = if let Some(m) = self.mobs.iter().find(|m| m.id == id) {
            // Mob.getPickResult: SpawnEggItem.byId.
            let egg = format!("{}_spawn_egg", m.kind.id);
            return self.items().get(&egg).map(|_| ItemStack::new(&egg, 1));
        } else if let Some(b) = self.boats.iter().find(|b| b.id == id) {
            b.entity_type()
        } else if let Some(c) = self.carts.iter().find(|c| c.id == id) {
            c.kind.item().to_owned()
        } else if self.armor_stands.iter().any(|a| a.id == id) {
            "minecraft:armor_stand".to_owned()
        } else if let Some(c) = self.cushions.iter().find(|c| c.id == id) {
            c.item()
        } else if let Some(f) = self.item_frames.iter().find(|f| f.id == id) {
            // ItemFrame.getPickResult: what it frames, else the frame with
            // its data (getFrameItemStackWithData copies CUSTOM_NAME).
            return Some(f.item.clone().unwrap_or_else(|| f.item_stack_with_data()));
        } else if self.paintings.iter().any(|p| p.id == id) {
            "minecraft:painting".to_owned()
        } else if self.crystals.iter().any(|c| c.id == id) {
            "minecraft:end_crystal".to_owned()
        } else if self.natural_knot(id).is_some()
            || self
                .others
                .iter()
                .any(|o| o.id == id && o.kind == "minecraft:leash_knot")
        {
            // LeashFenceKnotEntity.getPickResult: Items.LEAD.
            "minecraft:lead".to_owned()
        } else if self.dragon.get(id).is_some() || self.level_dragon_part(id).is_some() {
            // EnderDragon extends Mob; EnderDragonPart.getPickResult delegates to parentMob.
            return self
                .items()
                .get("minecraft:ender_dragon_spawn_egg")
                .map(|_| ItemStack::new("minecraft:ender_dragon_spawn_egg", 1));
        } else {
            return None;
        };
        Some(ItemStack::new(&item, 1))
    }

    /// `handlePickItemFromEntity`'s `include_data`: a game master who picks
    /// an avatar prints its profile (`FetchProfileCommand.printForAvatar`).
    pub(super) fn guest_pick_avatar_profile(&mut self, conn: u32, id: i32, include_data: bool) {
        if !include_data {
            return;
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let Some(gi) = host.hub.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        let Some((picked, bounds)) = host
            .hub
            .guests
            .iter()
            .find(|g| g.entity_id == id && host.hub.here(g))
            .map(|g| (g.conn, g.bounds()))
        else {
            return;
        };
        // `Player.isWithinEntityInteractionRange(entity, 3.0)`, from the acting guest.
        if !guest_within_entity_range(&host.hub.guests[gi], &bounds, 3.0) {
            return;
        }
        self.as_guest_messaged(conn, |g| {
            if g.can_use_game_master_blocks() {
                g.report_guest_avatar_profile(picked);
            }
        });
    }

    /// `Player.isWithinEntityInteractionRange(entity, 3.0)`: the entity's box
    /// within the interaction range plus 3 of the eyes.
    pub(super) fn within_entity_range(&self, id: i32) -> bool {
        let Some(eye) = self.eye_position() else {
            return false;
        };
        let mob = u32::try_from(id)
            .ok()
            .and_then(|id| self.mobs.iter().find(|m| m.id == id))
            .map(|m| m.bounds());
        let Some(b) = self
            .object_target(id)
            .map(|(lo, hi, _)| (lo, hi))
            .or_else(|| {
                mob.or_else(|| self.tracked_special_box(id)).map(|b| {
                    let (lo, hi) = (b.min_position(), b.max_position());
                    ([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z])
                })
            })
        else {
            return false;
        };
        let d2 = horizon_client::lan::guest::eye_to_box_distance_squared(eye, b.0, b.1);
        let range = self.entity_interaction_range() + 3.0;
        d2 < range * range
    }
}

#[cfg(test)]
mod tests {
    use super::{CrosshairEntityHit, nearest_entity, root_with_parents};
    use std::collections::HashMap;

    #[test]
    fn root_vehicle_follows_chains_past_any_depth_and_survives_cycles() {
        // 1 <- 2 <- ... <- 66: each id rides the preceding one.
        let parents: HashMap<u32, u32> = (2..=66).map(|id| (id, id - 1)).collect();
        let parent_of = |id: u32| parents.get(&id).copied();
        assert_eq!(root_with_parents(66, &parent_of), 1);
        assert_eq!(root_with_parents(65, &parent_of), 1);
        assert_eq!(root_with_parents(1, &parent_of), 1);

        // A cycle resolves to one representative for every member.
        let cyclic: HashMap<u32, u32> = HashMap::from([(3, 5), (5, 4), (4, 3), (9, 4)]);
        let parent_of = |id: u32| cyclic.get(&id).copied();
        assert_eq!(root_with_parents(3, &parent_of), 3);
        assert_eq!(root_with_parents(5, &parent_of), 3);
        assert_eq!(root_with_parents(9, &parent_of), 3);
    }

    #[test]
    fn nearest_crosshair_entity_preserves_occlusion_ties_and_pick_metadata() {
        let object = CrosshairEntityHit {
            id: 17,
            distance: 2.0,
            pickable: true,
            suggest_uuid: true,
        };
        let projectile = CrosshairEntityHit {
            id: 23,
            distance: 1.0,
            pickable: false,
            suggest_uuid: true,
        };
        let dragon = CrosshairEntityHit {
            id: 29,
            distance: 0.5,
            pickable: false,
            suggest_uuid: false,
        };
        assert_eq!(nearest_entity([None; 5], None), None);
        assert_eq!(
            nearest_entity([Some(object), None, None, None, None], None),
            Some(object)
        );
        for block_distance in [1.0, 2.0] {
            assert_eq!(
                nearest_entity([Some(object), None, None, None, None], Some(block_distance)),
                None
            );
        }
        assert_eq!(
            nearest_entity(
                [Some(object), None, Some(projectile), None, None],
                Some(3.0)
            ),
            Some(projectile)
        );
        assert_eq!(
            nearest_entity(
                [Some(object), None, Some(projectile), Some(dragon), None],
                None
            ),
            Some(dragon)
        );
        assert_eq!(
            nearest_entity(
                [
                    Some(object),
                    Some(CrosshairEntityHit {
                        distance: 2.0,
                        ..projectile
                    }),
                    None,
                    None,
                    None,
                ],
                None
            ),
            Some(object)
        );
    }

    #[test]
    #[ignore = "daily"]
    fn an_entitys_pick_result_reads_through_its_handle() {
        use crate::game::native_entity_refs::tests::{bind_local_player, with_game};
        use horizon_client::items::ItemStack;
        use mod_api::{EntityRef, WorldEpoch};

        with_game(|game| {
            // The bare game has not opened a world with commands enabled.
            game.build_registries();
            game.set_allow_commands(true);
            game.set_difficulty_forced(2); // Normal permits the zombie summon.
            let pick_id = |game: &super::Game<'_>, entity: EntityRef| -> Option<String> {
                entity.pick_result(game).map(|stack| stack.item().id(game))
            };

            assert!(game.run_command("summon minecraft:zombie 2 64 2"));
            let zombie = game.entity(game.mobs.last().unwrap().id).unwrap();
            assert_eq!(
                pick_id(game, zombie).as_deref(),
                Some("minecraft:zombie_spawn_egg")
            );

            assert!(game.run_command("summon minecraft:armor_stand 4 64 2"));
            let stand = game.entity(game.armor_stands.last().unwrap().id).unwrap();
            assert_eq!(
                pick_id(game, stand).as_deref(),
                Some("minecraft:armor_stand")
            );

            assert!(game.run_command("summon minecraft:oak_boat 6 64 2"));
            let boat = game.entity(game.boats.last().unwrap().id).unwrap();
            assert_eq!(pick_id(game, boat).as_deref(), Some("minecraft:oak_boat"));

            assert!(game.run_command("summon minecraft:chest_minecart 8 64 2"));
            let cart = game.entity(game.carts.last().unwrap().id).unwrap();
            assert_eq!(
                pick_id(game, cart).as_deref(),
                Some("minecraft:chest_minecart")
            );

            assert!(game.run_command("summon minecraft:item_frame 10 64 2"));
            let frame_id = game.item_frames.last().unwrap().id;
            let frame = game.entity(frame_id).unwrap();
            assert_eq!(
                pick_id(game, frame).as_deref(),
                Some("minecraft:item_frame")
            );
            game.item_frames.last_mut().unwrap().item =
                Some(ItemStack::new("minecraft:diamond", 1));
            assert_eq!(pick_id(game, frame).as_deref(), Some("minecraft:diamond"));

            assert!(game.run_command("summon minecraft:end_crystal 12 64 2"));
            let crystal = game.entity(game.crystals.last().unwrap().id).unwrap();
            assert_eq!(
                pick_id(game, crystal).as_deref(),
                Some("minecraft:end_crystal")
            );

            assert!(game.run_command("summon minecraft:leash_knot 14 64 2"));
            let knot_id = game
                .others
                .iter()
                .rev()
                .find(|o| o.kind == "minecraft:leash_knot")
                .unwrap()
                .id;
            let knot = game.entity(knot_id).unwrap();
            assert_eq!(pick_id(game, knot).as_deref(), Some("minecraft:lead"));

            assert!(game.run_command("summon minecraft:arrow 16 64 2"));
            let arrow = game
                .entity(game.creatures.projectiles.last().unwrap().id)
                .unwrap();
            assert_eq!(arrow.pick_result(game), None);

            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::ZERO,
                )
                .unwrap(),
            );
            bind_local_player(game, 9900, 1);
            let player = game.entity(9900).unwrap();
            assert_eq!(player.pick_result(game), None);

            let stale = EntityRef::new(WorldEpoch::new(zombie.epoch().get() + 1), zombie.id());
            assert_eq!(stale.pick_result(game), None);
        });
    }
}

#[cfg(test)]
mod frame_pick_tests {
    use horizon_client::entities::ItemFrame;
    use horizon_client::items::ItemStack;
    use horizon_core::nbt::Tag;

    /// `ItemFrame.getPickResult` on an empty frame uses
    /// `getFrameItemStackWithData`, which copies `DataComponents.CUSTOM_NAME`.
    #[test]
    fn picking_a_named_empty_frame_keeps_its_name() {
        let mut f = ItemFrame {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 1,
            pos: [0, 64, 0],
            facing: 3,
            glow: false,
            item: None,
            rotation: 0,
            drop_chance: 1.0,
            fixed: false,
            invisible: false,
            check_interval: 0,
            custom_name: Some(Tag::String("Gallery".into())),
            random: horizon_core::random::EntityRandom::own(
                horizon_core::random::LegacyRandom::new(0),
            ),
            size_answer: None,
        };
        let picked = f.item.clone().unwrap_or_else(|| f.item_stack_with_data());
        assert_eq!(&*picked.item, "minecraft:item_frame");
        assert_eq!(picked.custom_name().as_deref(), Some("Gallery"));
        // The framed item still wins over the frame itself.
        f.item = Some(ItemStack::new("minecraft:diamond", 1));
        assert_eq!(
            &*f.item
                .clone()
                .unwrap_or_else(|| f.item_stack_with_data())
                .item,
            "minecraft:diamond"
        );
    }

    /// `ProjectileUtil.getEntityHitResult` checks `Entity.canBePickedFromInside`
    /// when the ray starts inside an entity's box, and `SulfurCube` returns
    /// `!hasBodyItem()`: a block-holding sulfur cube is skipped from inside its
    /// box so it neither intercepts the crosshair nor blocks mobs behind it,
    /// while an empty sulfur cube and outside rays still pick normally.
    #[test]
    fn a_block_holding_sulfur_cube_is_not_picked_from_inside_its_box() {
        use super::pick_mob_within;
        use horizon_client::mobs::{Anim, Brain, Flags, Mob, MobType, Part, Species};
        use horizon_core::geometry::Vec3;
        use std::sync::Arc;

        let make_type = |id: &str, species: Species, width: f64, height: f64| {
            Arc::new(MobType {
                shadow: None,
                id: id.into(),
                species,
                width,
                height,
                eye_height: height * 0.8,
                category: "monster".into(),
                max_health: 10.0,
                speed: 0.2,
                flying_speed: 0.4,
                attack_damage: 0.0,
                attack_knockback: 0.0,
                follow_range: 16.0,
                step_height: 0.6,
                armor: 0.0,
                armor_toughness: 0.0,
                knockback_resistance: 0.0,
                jump_strength: 0.42,
                spawn_reinforcements: 0.0,
                attributes: Arc::default(),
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
                ambient_interval: 120,
                flags: Flags::default(),
                model: Arc::new(Part {
                    name: "root".into(),
                    pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                    polygons: Vec::new(),
                    children: Vec::new(),
                }),
                layers: Default::default(),
                texture: String::new(),
                brain: Brain::Passive,
                anim: Anim::Rabbit,
                sounds: [""; 3],
                sound_overrides: Default::default(),
                food: Arc::default(),
                tempt: Arc::default(),
                passenger_attachments: Vec::new(),
            })
        };

        let sulfur_type = make_type("minecraft:sulfur_cube", Species::SulfurCube, 1.0, 1.0);
        let cow_type = make_type("minecraft:cow", Species::Cow, 0.9, 1.4);

        let mut cube = Mob::new(1, sulfur_type, Vec3::new(0.0, 0.0, 0.0), 0.0);
        cube.extra.size = 2;
        cube.extra.set_body(Some("minecraft:stone".into()));
        let inside_eye = [0.0, 0.5, 0.0];
        let dir = [0.0, 0.0, 1.0];

        // Inside a block-holding sulfur cube: not picked.
        assert_eq!(
            pick_mob_within(
                std::slice::from_ref(&cube),
                inside_eye,
                dir,
                4.5,
                [None, None],
                None,
                &|_| None
            ),
            None
        );

        // A mob behind the block-holding sulfur cube is still picked through it.
        let behind = Mob::new(2, cow_type, Vec3::new(0.0, 0.0, 2.5), 0.0);
        let hit = pick_mob_within(
            &[cube.clone(), behind],
            inside_eye,
            dir,
            4.5,
            [None, None],
            None,
            &|_| None,
        )
        .expect("mob behind block-holding sulfur cube should be picked");
        assert_eq!(hit.0, 1);
        assert!(hit.1 > 0.0);

        // From outside its box, the block-holding sulfur cube IS picked.
        let outside_eye = [0.0, 0.5, -2.0];
        let outside_hit = pick_mob_within(
            std::slice::from_ref(&cube),
            outside_eye,
            dir,
            4.5,
            [None, None],
            None,
            &|_| None,
        )
        .expect("block-holding sulfur cube should be picked from outside");
        assert_eq!(outside_hit.0, 0);
        assert!(outside_hit.1 > 0.0);

        // An empty sulfur cube (no body block) IS picked from inside its box at distance 0.
        cube.extra.set_body(None);
        let empty_hit = pick_mob_within(
            std::slice::from_ref(&cube),
            inside_eye,
            dir,
            4.5,
            [None, None],
            None,
            &|_| None,
        )
        .expect("empty sulfur cube should be picked from inside");
        assert_eq!(empty_hit.0, 0);
        assert_eq!(empty_hit.1, 0.0);
    }

    #[test]
    #[ignore = "daily"]
    fn pickable_general_entities_join_crosshair_pick_use_and_attack() {
        use crate::game::general::{GeneralRow, general_type_catalog, with_test_general_catalog};
        use crate::game::native_entity_refs::tests::with_game;
        use horizon_core::geometry::Vec3;
        use mod_api::{EntityInteractEvent, Flow, Hooks, InteractionResult, ServerHost};
        use std::sync::{Arc, Mutex};

        let mut opt_in = mod_api::__private::GeneralEntityTypeDeclaration {
            mod_id: "pickmod".into(),
            id: "pickmod:clickable".into(),
            width: 1.0,
            height: 2.0,
            pickable: true,
            ..Default::default()
        };
        opt_in.pickable = true;
        let non_pickable = mod_api::__private::GeneralEntityTypeDeclaration {
            mod_id: "pickmod".into(),
            id: "pickmod:ghost".into(),
            width: 1.0,
            height: 2.0,
            pickable: false,
            ..Default::default()
        };

        struct Recorder {
            interacted: Arc<Mutex<Vec<String>>>,
            attacked: Arc<Mutex<Vec<String>>>,
        }

        #[mod_api::__subscriptions]
        impl Hooks for Recorder {
            fn entity_interact(
                &self,
                _: mod_api::HostSide<'_>,
                event: &mut EntityInteractEvent<'_>,
            ) -> Option<InteractionResult> {
                self.interacted.lock().unwrap().push(event.kind.to_owned());
                Some(InteractionResult::Success)
            }

            fn attack_entity(
                &self,
                _: &mut dyn ServerHost,
                event: &mut mod_api::AttackEntityEvent<'_>,
            ) -> Flow {
                self.attacked.lock().unwrap().push(event.kind.to_owned());
                Flow::Continue
            }
        }

        let interacted = Arc::new(Mutex::new(Vec::new()));
        let attacked = Arc::new(Mutex::new(Vec::new()));
        mod_platform::__private::initialize().expect("mod API runtime");
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "pickmod",
            Box::new(Recorder {
                interacted: interacted.clone(),
                attacked: attacked.clone(),
            }),
        )]
        .into();

        with_test_general_catalog(&[opt_in, non_pickable], || {
            mod_platform::testing::with_mods(mods, || {
                let catalog = general_type_catalog();
                let clickable_slot = catalog.slot("pickmod:clickable").unwrap();
                let ghost_slot = catalog.slot("pickmod:ghost").unwrap();

                with_game(|game| {
                    // Place player at (0.5, 64.0, 0.5) looking along +Z (yaw = 0, pitch = 0).
                    game.player = Some(
                        horizon_client::motion::PlayerMotion::new(
                            game.motion,
                            Vec3::new(0.5, 64.0, 0.5),
                        )
                        .unwrap(),
                    );
                    game.yaw = 0.0;
                    game.pitch = 0.0;
                    let make_row = |id: u32, slot: usize, z: f64| GeneralRow {
                        id,
                        uuid: [id as i32, 0, 0, 1],
                        join: horizon_client::join_seq::JoinSeq::UNJOINED,
                        type_slot: slot,
                        position: Vec3::new(0.5, 64.0, z),
                        previous: Vec3::new(0.5, 64.0, z),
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

                    // Non-pickable row closer than pickable row: crosshair skips the ghost
                    // and picks the opt-in clickable row behind it.
                    game.resident_entities
                        .general
                        .rows
                        .push(make_row(9101, ghost_slot, 2.0));
                    game.resident_entities
                        .general
                        .rows
                        .push(make_row(9102, clickable_slot, 3.0));

                    assert_eq!(game.pick_entity_hit(), Some(Some(9102)));

                    // Singleplayer crosshair use and attack reach the mod with the declared kind.
                    assert!(game.interact_entity(None).unwrap());
                    assert_eq!(
                        interacted.lock().unwrap().as_slice(),
                        &["pickmod:clickable"]
                    );

                    assert!(game.attack());
                    assert_eq!(attacked.lock().unwrap().as_slice(), &["pickmod:clickable"]);

                    // Per-instance pickable override flips the nearer ghost on, so it now wins.
                    let ghost_ref = game.entity(9101).unwrap();
                    assert!(game.entity_set_pickable(ghost_ref, true));
                    assert_eq!(game.pick_entity_hit(), Some(Some(9101)));

                    // Riding the ghost puts it in the camera's vehicle chain, so it is skipped.
                    game.riding = Some(9101);
                    assert_eq!(game.pick_entity_hit(), Some(Some(9102)));
                    game.riding = None;

                    // A killed target stops intercepting use/attack before its slot is swept.
                    game.kill_target(crate::game::commands::Target::General(9101));
                    assert_eq!(game.pick_entity_hit(), Some(Some(9102)));
                    game.kill_target(crate::game::commands::Target::General(9102));
                    assert!(game.general_entity_hit(5.0).is_none());
                });
            });
        });
    }
}
