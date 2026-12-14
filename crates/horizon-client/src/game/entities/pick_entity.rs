//! Pick Block on an entity (`Minecraft.pickBlockOrEntity`'s entity case and
//! `ServerGamePacketListenerImpl.handlePickItemFromEntity`): the client aims,
//! the server answers with `Entity.getPickResult`.
use super::{Game, lan_actions::guest_within_entity_range};
use horizon_client::{items::ItemStack, save::uuid_text};
use mod_api::{BlockPos, CrosshairTarget, EntityRef};

#[derive(Clone, Copy, Debug, PartialEq)]
struct CrosshairEntityHit {
    id: i32,
    distance: f64,
    pickable: bool,
    suggest_uuid: bool,
}

fn nearest_entity(
    hits: [Option<CrosshairEntityHit>; 4],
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
        use crate::game::api_values::TryIntoApi;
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
        Some(CrosshairTarget::Block {
            pos: BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]),
            state: self
                .world
                .block(hit.pos[0], hit.pos[1], hit.pos[2])
                .try_into_api()
                .ok()?,
            hit: hit.native(),
        })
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
        } else if self.dragon.as_ref().is_some_and(|d| d.id == id)
            || self.level_dragon_part(id).is_some()
        {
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
        let d2: f64 = (0..3)
            .map(|a| (eye[a] - eye[a].clamp(b.0[a], b.1[a])).powi(2))
            .sum();
        let range = self.entity_reach + 3.0;
        d2 < range * range
    }
}

#[cfg(test)]
mod tests {
    use super::{CrosshairEntityHit, nearest_entity};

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
        assert_eq!(nearest_entity([None; 4], None), None);
        assert_eq!(
            nearest_entity([Some(object), None, None, None], None),
            Some(object)
        );
        for block_distance in [1.0, 2.0] {
            assert_eq!(
                nearest_entity([Some(object), None, None, None], Some(block_distance)),
                None
            );
        }
        assert_eq!(
            nearest_entity([Some(object), None, Some(projectile), None], Some(3.0)),
            Some(projectile)
        );
        assert_eq!(
            nearest_entity([Some(object), None, Some(projectile), Some(dragon)], None),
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
                    None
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
}
