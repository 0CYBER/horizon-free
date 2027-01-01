//! Sulfur cubes on the game side (`SulfurCube.mobInteract`, `pickUpItem`,
//! `remove`): feeding babies, swallowing a held block, shearing it back
//! out, lighting an explosive one, swallowing blocks from the ground and
//! splitting into two babies.
use super::Game;
use horizon_client::{
    entities::ItemEntity,
    items::ItemStack,
    join_seq::JoinList,
    mesher::Vertex,
    mobs::{Mob, Species, Who, sulfur_cube},
    sound_engine::{BLOCKS, PLAYERS},
    text::Text,
};
use horizon_core::position::BlockPos;
use horizon_world::registry::BlockStateId;

fn block_transform(base: glam::Mat4, baby: bool) -> glam::Mat4 {
    base * glam::Mat4::from_scale(glam::Vec3::new(1.0, -1.0, -1.0))
        * glam::Mat4::from_scale(glam::Vec3::splat(if baby { 0.5 } else { 1.0 }))
        * glam::Mat4::from_translation(glam::Vec3::new(-0.5, -0.518, -0.5))
}

fn block_overlay(fuse_ticks: i32, alpha: f32, hurt: bool) -> u32 {
    let fuse = if fuse_ticks >= 0 {
        fuse_ticks as f32 - alpha + 1.0
    } else {
        0.0
    };
    if fuse > 0.0 && (fuse / 5.0) as i32 % 2 == 0 {
        horizon_client::overlay::living(1.0, false)
    } else {
        horizon_client::overlay::living(0.0, hurt)
    }
}

fn block_light(light: u32, emission: u8) -> u32 {
    let block = (light >> 8 & 0xFF).max(u32::from(emission) * 16);
    (light & 0xFF) | block << 8
}

/// `itemStack.split(1)` in `SulfurCube.pickUpItem`: one fewer in the stack of
/// the item entity `id`, found by id, because a reward function run by
/// `onItemPickup` may have removed or moved items. Its index and whether that
/// emptied it; none once it is gone.
fn split_one(dropped: &mut JoinList<ItemEntity>, id: u32) -> Option<(usize, bool)> {
    let j = dropped.iter().position(|e| e.id == id)?;
    let e = &mut dropped[j];
    e.stack.count -= 1;
    Some((j, e.stack.count == 0))
}

impl Game<'_> {
    /// `SulfurCubeInnerLayer.submit`: the renderable block state inside a sulfur cube, if any.
    pub(super) fn sulfur_cube_contained_block(&self, mob: &Mob) -> Option<BlockStateId> {
        let item = mob.extra.body_id()?;
        if super::armor_stands::skull_kind(item).is_some() {
            return None;
        }
        // shortcut: the body slot retains only an item id; preserve the stack
        // before supporting its block-state components here.
        self.items().get(item).and_then(|item| item.block)
    }

    /// `SulfurCubeInnerLayer.submit`: the swallowed block replaces the opaque core and precedes the shell.
    pub(super) fn sulfur_cube_body_geometry(
        &self,
        mob: &Mob,
        alpha: f32,
        base: glam::Mat4,
        light: u32,
        out: &mut Vec<Vertex>,
    ) -> bool {
        let Some(state) = self.sulfur_cube_contained_block(mob) else {
            return false;
        };
        let start = out.len();
        self.block_model_vertices(
            state,
            42,
            block_transform(base, mob.is_baby()),
            block_light(light, self.res.facts().get(state).emission),
            true,
            out,
        );
        let overlay = block_overlay(
            sulfur_cube::fuse(mob),
            alpha,
            mob.hurt_time > 0 || mob.death_time > 0,
        );
        if overlay != 0 {
            for vertex in &mut out[start..] {
                vertex.layer = overlay;
            }
        }
        out.len() > start
    }

    /// `Entity.playSound(sound)`: volume and pitch 1 at the cube's feet,
    /// nothing from a silent one.
    fn sulfur_sound(&mut self, index: usize, sound: &str) {
        let m = &self.mobs[index];
        if !m.silent {
            let feet = [m.position.x, m.position.y, m.position.z];
            self.audio.play_on(
                m.sound_source().index(),
                &format!("minecraft:{sound}"),
                Some(feet),
                1.0,
                1.0,
            );
        }
    }
    /// Spit the swallowed block out on top (`EntityAttachment.PASSENGER`).
    fn eject_sulfur_block(&mut self, index: usize) {
        let m = &mut self.mobs[index];
        let Some(item) = m.take_body_equipment() else {
            return;
        };
        let at = [
            m.position.x,
            m.position.y + f64::from(m.height()),
            m.position.z,
        ];
        self.spawn_item(item, at, [0.0, 0.2, 0.0], 10);
    }
    /// `SulfurCube.mobInteract`. Returns whether the click was used.
    pub(super) fn interact_sulfur_cube(
        &mut self,
        index: usize,
        item: &str,
    ) -> horizon_client::Result<bool> {
        let m = &self.mobs[index];
        if m.species() != Species::SulfurCube || !m.alive() {
            return Ok(false);
        }
        if m.is_baby() {
            // Slime balls grow a baby up by a tenth (`canAgeUp`: not while an
            // age lock holds it).
            if !m.kind.food.iter().any(|f| f == item) || !horizon_client::mobs::ai::can_age_up(m) {
                return Ok(false);
            }
            let m = &mut self.mobs[index];
            let secs = (-m.extra.age / 20) as f32 * 0.1;
            // AgeableMob.ageUp: a grown cube is size 2 (SulfurCube.ageBoundaryReached).
            horizon_client::mobs::ai::age_up(m, secs as i32, false);
            self.use_player_item();
            // SulfurCube.playEatingSound: makeSound.
            let mut events = Vec::new();
            self.mobs[index].voice("entity.small_sulfur_cube.eat", &mut events);
            self.handle_mob_events(events)?;
            return Ok(true);
        }
        if sulfur_cube::primed(m) {
            return Ok(false);
        }
        let explosive = sulfur_cube::archetype(m).is_some_and(|a| a.explosion.is_some());
        if explosive && matches!(item, "minecraft:flint_and_steel" | "minecraft:fire_charge") {
            if !self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::TNT_EXPLODES)
            {
                let message = Text::translate("block.minecraft.tnt.disabled", &[]);
                self.send_overlay_message(message);
                return Ok(false);
            }
            let block = BlockPos::containing(self.mobs[index].position);
            let block_center = [block.x, block.y, block.z].map(|v| f64::from(v) + 0.5);
            if sulfur_cube::prime(&mut self.mobs[index], false) {
                // `primeTime` queued its primed sound and `PRIME_FUSE` in
                // the cube's outbox; run them now, as the click lights the
                // fuse, not at the next mob tick's outbox drain.
                let events = std::mem::take(&mut self.mobs[index].outbox);
                self.handle_mob_events(events)?;
            }
            // `FlintAndSteelItem.playSound` on the player's source, or
            // `FireChargeItem.playSound` on BLOCKS, silent cube or not.
            let fire_charge = item == "minecraft:fire_charge";
            let pitch =
                horizon_client::items::fire_starter_pitch(fire_charge, &mut self.world.random);
            self.audio.play_on(
                if fire_charge { BLOCKS } else { PLAYERS },
                horizon_client::items::fire_starter_sound(fire_charge),
                Some(block_center),
                1.0,
                pitch,
            );
            if fire_charge {
                self.consume_held();
            } else {
                self.damage_held_tool();
            }
            self.award_stat("used", item, 1);
            return Ok(true);
        }
        if self.held_shears(super::item_abilities::ability::SHEARS_REMOVE_ARMOR)
            && sulfur_cube::has_body(m)
        {
            // shear: out comes the block, and nothing is swallowed for 5 s.
            let sheared = self.mobs[index].extra.body_stack().map(|s| s.item.clone());
            self.eject_sulfur_block(index);
            self.mobs[index].extra.ints[3] = sulfur_cube::PICKUP_TIMER;
            self.sulfur_sound(index, "entity.sulfur_cube.eject");
            // gameEvent(SHEAR, player).
            let (id, at) = (self.mobs[index].id, self.mobs[index].position);
            let ctx = self.who_context(Some(Who::Player), None);
            self.post_game_event("minecraft:shear", [at.x, at.y, at.z], ctx);
            // Its reward function may take the cube to another level.
            self.damage_held_tool();
            // CriteriaTriggers.PLAYER_SHEARED_EQUIPMENT with the body block.
            if let Some(body) = sheared
                && let Some(target) = self.clicked_mob_entity(id)
            {
                self.trigger_item_entity(
                    "minecraft:player_sheared_equipment",
                    &ItemStack::new(&body, 1),
                    &target,
                );
            }
            return Ok(true);
        }
        if sulfur_cube::swallowable(m, item) {
            // equipItem: not the same block again; the old one comes out.
            if m.extra.body_id() == Some(item) {
                return Ok(false);
            }
            self.eject_sulfur_block(index);
            let held = self.held().cloned().map(|s| ItemStack { count: 1, ..s });
            self.mobs[index].extra.set_body_stack(held);
            // SulfurCube.equipItem: setItemSlotAndDropWhenKilled.
            horizon_client::mobs::finalize::guarantee_equipped_drop(
                &mut self.mobs[index],
                horizon_items::equipment::BODY,
            );
            self.consume_held_for_transfer();
            self.sulfur_sound(index, "entity.sulfur_cube.absorb");
            // Entity.gameEvent(ENTITY_INTERACT): the cube is the source.
            let (id, at) = (self.mobs[index].id, self.mobs[index].position);
            let ctx = self.who_context(Some(Who::Mob(id)), None);
            self.post_game_event("minecraft:entity_interact", [at.x, at.y, at.z], ctx);
            return Ok(true);
        }
        if item == "minecraft:bucket" {
            self.bucket_sulfur_cube(index);
            return Ok(true);
        }
        Ok(false)
    }
    /// `Bucketable.bucketMobPickup` for a sulfur cube
    /// (`SulfurCube.canBePickedUpWithBucket`: an empty bucket), as the water
    /// bucket's mobs are picked up in `interact_mob`.
    fn bucket_sulfur_cube(&mut self, index: usize) {
        self.sulfur_sound(index, "item.bucket.fill_sulfur_cube");
        self.bucket_mob(index, "minecraft:sulfur_cube_bucket");
    }
    /// The resident sulfur cubes whose adopted body (`adopted_body`, the
    /// body `collectEquipmentChanges` last took) explodes, with its fuse:
    /// their cached `explosionData`, which `primeWhenOnPoweredPosition` may
    /// use this tick although the body has changed since.
    pub(super) fn sulfur_cubes_adopted_explosive(&self) -> Vec<(u32, i32)> {
        self.mobs
            .iter()
            .filter(|m| m.species() == Species::SulfurCube)
            .filter_map(|m| Some((m.id, sulfur_cube::adopted_explosion(m)?.0)))
            .collect()
    }
    /// `SulfurCube.primeWhenOnPoweredPosition`: an explosive cube standing in
    /// or next to redstone power lights its fuse
    /// (`getBestOwnOrNeighbourSignal`, so the block at its feet counts too).
    /// Only the cubes `primable` names (an adopted explosive body when the
    /// tick started) can: `canExplode` and `primeTime` both read the cached
    /// `explosionData`, so the fuse is that body's, not the live one's.
    pub(super) fn sulfur_cube_power_priming(&mut self, primable: &[(u32, i32)]) {
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::TNT_EXPLODES)
        {
            return;
        }
        // Vanilla calls primeWhenOnPoweredPosition from SulfurCube.tick,
        // not from a block-change callback. Frozen descendants never poll power.
        let blocked = self.mobs_below_off_level();
        for i in 0..self.mobs.len() {
            let m = &self.mobs[i];
            if blocked.contains(&m.id)
                || m.species() != Species::SulfurCube
                || !m.alive()
                || sulfur_cube::primed(m)
            {
                continue;
            }
            let Some(&(_, fuse)) = primable.iter().find(|(id, _)| *id == m.id) else {
                continue;
            };
            let at = BlockPos::new(
                m.position.x.floor() as i32,
                m.position.y.floor() as i32,
                m.position.z.floor() as i32,
            );
            let signal =
                self.with_level(|b, level, ticks| b.best_own_or_neighbor_signal(level, ticks, at));
            if signal != 0 {
                sulfur_cube::prime_with_fuse(&mut self.mobs[i], false, fuse);
            }
        }
    }
    /// `SulfurCubeSearchForItemsGoal` and `pickUpItem`: an adult with nothing
    /// inside hops to a block it can swallow within 8 and takes it in.
    pub(super) fn sulfur_cube_pickups(&mut self) {
        let griefing = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING);
        for i in 0..self.mobs.len() {
            // A pickup's reward function may take mobs out of the level.
            let Some(m) = self.mobs.get(i) else {
                break;
            };
            if m.species() != Species::SulfurCube || !self.creatures.ticked.contains(&m.id) {
                continue;
            }
            if !m.alive() || m.is_baby() || sulfur_cube::has_body(m) || m.extra.ints[3] > 0 {
                self.mobs[i].extra.point = None;
                continue;
            }
            // SulfurCubeSearchForItemsGoal: getEntitiesOfClass over the
            // (8, 8, 8)-grown box, a box test like the pickup below.
            let reach = m
                .bounds()
                .inflate(horizon_core::geometry::Vec3::new(8.0, 8.0, 8.0));
            let touch = m
                .bounds()
                .inflate(horizon_core::geometry::Vec3::new(1.0, 0.0, 1.0));
            // Mob.aiStep tries every item box in reach. The first swallow fills
            // the body slot. Only the search goal needs the nearest target.
            let mut pickup = None;
            let mut nearest = None;
            let mut nearest_distance = f64::INFINITY;
            for (j, e) in self.dropped.iter().enumerate() {
                if e.pickup_delay != 0
                    || !reach.intersects(e.bounds())
                    || !sulfur_cube::swallowable(m, &e.stack.item)
                {
                    continue;
                }
                if griefing && touch.intersects(e.bounds()) {
                    pickup = Some(j);
                    break;
                }
                let distance = e.position.distance_squared(m.position);
                if distance < nearest_distance {
                    nearest_distance = distance;
                    nearest = Some([e.position.x, e.position.y, e.position.z]);
                }
            }
            let Some(j) = pickup else {
                self.mobs[i].extra.point = nearest;
                continue;
            };
            let e = &self.dropped[j];
            let mut swallowed = e.stack.clone();
            swallowed.count = 1;
            let (taken_item, id) = (e.clone(), self.mobs[i].id);
            // `SulfurCube.pickUpItem` calls `onItemPickup` first: the whole
            // stack, for whoever threw it, a server's player in their turn.
            self.mob_item_pickup_trigger(i, &taken_item);
            // An advancement it finishes runs its reward function at once,
            // which can remove or move the item and the cube, so both are
            // found again by id. Vanilla's `take` skips a removed item, but
            // the cube still swallows a copy of the stack it read first.
            if let Some((j, emptied)) = split_one(&mut self.dropped, taken_item.id) {
                horizon_gameplay::mob_level::MobLevel::take(self, id, 1, taken_item);
                if emptied {
                    self.remove_dropped(j);
                }
            }
            let Some(i) = self.mobs.iter().position(|m| m.id == id) else {
                continue;
            };
            let m = &mut self.mobs[i];
            m.extra.set_body_stack(Some(swallowed));
            // SulfurCube.pickUpItem: setGuaranteedDrop(BODY).
            horizon_client::mobs::finalize::guarantee_equipped_drop(
                m,
                horizon_items::equipment::BODY,
            );
            m.extra.point = None;
            self.sulfur_sound(i, "entity.sulfur_cube.absorb");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swallowed_block_uses_vanilla_lift_and_baby_scale() {
        let base = glam::Mat4::from_translation(glam::Vec3::new(3.0, 4.0, -2.0))
            * glam::Mat4::from_rotation_y(0.7)
            * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0));
        for baby in [false, true] {
            let size = if baby { 0.5 } else { 1.0 };
            let block = block_transform(base, baby);
            for (point, expected) in [
                (glam::Vec3::ZERO, glam::Vec3::new(-0.5, 0.518, 0.5)),
                (glam::Vec3::ONE, glam::Vec3::new(0.5, -0.482, -0.5)),
            ] {
                let actual = block.transform_point3(point);
                let expected = base.transform_point3(expected * size);
                assert!(actual.abs_diff_eq(expected, 1e-5), "baby={baby}");
            }
            assert!(block.transform_vector3(glam::Vec3::Y).y > 0.0);
        }
    }

    #[test]
    fn swallowed_tnt_flashes_white_over_hurt_using_the_interpolated_fuse() {
        let white = horizon_client::overlay::WHITE + 15;
        assert_eq!(block_overlay(-1, 0.0, false), 0);
        assert_eq!(block_overlay(-1, 0.0, true), 1);
        assert_eq!(block_overlay(9, 0.0, true), white);
        assert_eq!(block_overlay(9, 0.5, false), 0);
        assert_eq!(block_overlay(9, 0.5, true), 1);
        assert_eq!(block_overlay(0, 0.5, false), white);
    }

    #[test]
    fn contained_block_emission_preserves_brighter_light_and_the_sky_channel() {
        assert_eq!(block_light(0x2050, 1), 0x2050);
        assert_eq!(block_light(0x2050, 7), 0x7050);
        assert_eq!(block_light(0x0070, 0), 0x0070);
    }

    /// `SulfurCube.pickUpItem` reads the stack, then `onItemPickup` can finish
    /// an advancement whose reward function runs at once. One that kills
    /// items moves the rest down the list, or takes the chosen item itself:
    /// the split takes one from that item wherever it went, no other stack
    /// loses any, and nothing is split once it is gone.
    #[test]
    fn the_split_follows_the_item_a_reward_function_moved_or_removed() {
        let at = horizon_core::geometry::Vec3::ZERO;
        let mut dropped: JoinList<ItemEntity> = JoinList::default();
        for (id, item, count) in [
            (5, "minecraft:tnt", 2),
            (6, "minecraft:tnt", 1),
            (7, "minecraft:sand", 3),
        ] {
            dropped.push(ItemEntity::new(
                id,
                ItemStack::new(item, count),
                at,
                at,
                0.0,
            ));
        }
        let counts = |dropped: &JoinList<ItemEntity>| {
            dropped
                .iter()
                .map(|e| (e.id, e.stack.count))
                .collect::<Vec<_>>()
        };
        // The function killed item 5: the cube's choice, item 7, went from
        // third to second, and only it loses one.
        dropped.remove(0);
        assert_eq!(split_one(&mut dropped, 7), Some((1, false)));
        assert_eq!(counts(&dropped), [(6, 1), (7, 2)]);
        // Had the cube chosen item 5, nothing is split.
        assert_eq!(split_one(&mut dropped, 5), None);
        assert_eq!(counts(&dropped), [(6, 1), (7, 2)]);
        // Splitting an item's last one empties it, for `remove_dropped`.
        assert_eq!(split_one(&mut dropped, 6), Some((0, true)));
    }

    /// Mob.aiStep pickup reach (#20559): a sulfur cube swallows a swallowable
    /// item whose box overlaps its box grown by (1, 0, 1) -- centre up to
    /// width/2 + 1 + 0.125 away sideways, box top up to the cube's top and
    /// down to 0.25 below its feet -- and leaves one past that.
    #[test]
    #[ignore = "daily"]
    fn a_sulfur_cube_swallows_by_box_reach() {
        use horizon_core::geometry::Vec3;
        crate::game::native_entity_refs::tests::with_game(|game| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:sulfur_cube")
                .unwrap()
                .clone();
            let item = kind.tempt.first().expect("a swallowable item").to_string();
            for (at, takes) in [
                ([1.3, 0.0, 0.0], true),
                ([1.5, 0.0, 0.0], false),
                ([0.0, -0.2, 0.0], true),
                ([0.0, -0.3, 0.0], false),
            ] {
                game.mobs.clear();
                game.dropped.clear();
                game.mobs.push(Mob::new(12, kind.clone(), Vec3::ZERO, 0.0));
                game.creatures.ticked.insert(12);
                game.spawn_item(ItemStack::new(&item, 1), at, [0.0; 3], 0);
                game.sulfur_cube_pickups();
                assert_eq!(
                    game.mobs[0].extra.body_id().is_some(),
                    takes,
                    "item at {at:?}"
                );
                assert_eq!(game.dropped.is_empty(), takes, "item at {at:?}");
            }
            // The search goal tests the item's box against the (8, 8, 8)
            // grow, not its centre point: one just past the box whose box
            // still overlaps it is targeted, one past the box entirely is not.
            game.mobs.clear();
            game.dropped.clear();
            game.mobs.push(Mob::new(12, kind.clone(), Vec3::ZERO, 0.0));
            game.creatures.ticked.insert(12);
            let reach = game.mobs[0].bounds().inflate(Vec3::new(8.0, 8.0, 8.0));
            for (past, targeted) in [(0.05, true), (0.3, false)] {
                game.dropped.clear();
                let at = [reach.max_position().x + past, 0.0, 0.0];
                game.spawn_item(ItemStack::new(&item, 1), at, [0.0; 3], 0);
                let drop = &game.dropped[0];
                assert!(!reach.contains(drop.position), "at {at:?}");
                assert_eq!(reach.intersects(drop.bounds()), targeted, "at {at:?}");
                let point = targeted.then_some([drop.position.x, drop.position.y, drop.position.z]);
                game.sulfur_cube_pickups();
                assert_eq!(game.mobs[0].extra.point, point, "at {at:?}");
                assert_eq!(game.dropped.len(), 1, "at {at:?}");
            }
        });
    }

    /// `SulfurCube.mobInteract` with flint and steel or a fire charge:
    /// `primeTime`'s primed sound and `PRIME_FUSE` go out with the click —
    /// the interact drains the cube's outbox itself, so neither waits for
    /// the next mob tick's drain. The lighter is heard after it, at the
    /// centre of the cube's block and from a silent cube too:
    /// `FlintAndSteelItem.playSound` on PLAYERS, `FireChargeItem.playSound`
    /// on BLOCKS. A cube already lit takes no second click and no sound.
    #[test]
    #[ignore = "daily"]
    fn player_ignition_primes_a_sulfur_cube_at_once() {
        use horizon_core::geometry::Vec3;
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.creative = false;
            sulfur_cube::set_tnt_explodes(true);
            let kind = game
                .res
                .mob_types()
                .get("minecraft:sulfur_cube")
                .unwrap()
                .clone();
            let flint = ("minecraft:item.flintandsteel.use", 7);
            let charge = ("minecraft:item.firecharge.use", 4);
            for (id, item, silent, lighter) in [
                (12, "minecraft:flint_and_steel", false, flint),
                (13, "minecraft:fire_charge", false, charge),
                (14, "minecraft:flint_and_steel", true, flint),
                (15, "minecraft:fire_charge", true, charge),
            ] {
                game.mobs.clear();
                let mut mob = Mob::new(id, kind.clone(), Vec3::new(-2.8, 64.0, 3.3), 0.0);
                mob.silent = silent;
                mob.extra.set_body(Some("minecraft:tnt".into()));
                mob.extra.armor_attributes =
                    game.motion.attributes.create(&mob.kind.id).map(Box::new);
                sulfur_cube::adopt_body(&mut mob);
                game.mobs.push(mob);
                game.inventory[game.selected] = Some(ItemStack::new(item, 1));
                game.audio.capture = Some(Vec::new());
                assert!(game.interact_sulfur_cube(0, item).unwrap(), "{item}");
                let cube = &game.mobs[0];
                assert!(sulfur_cube::primed(cube), "{item}: the fuse is lit");
                assert!(
                    cube.outbox.is_empty(),
                    "{item}: the outbox is drained at once, left {:?}",
                    cube.outbox
                );
                let heard = game.audio.capture.take().unwrap_or_default();
                let events: Vec<_> = heard.iter().map(|s| s.event.as_str()).collect();
                let expected = ["minecraft:entity.tnt.primed", lighter.0];
                assert_eq!(events, expected[usize::from(silent)..], "{item}");
                let sound = heard.last().unwrap();
                assert_eq!(sound.source, lighter.1, "{item}");
                assert_eq!(sound.position, [-2.5, 64.5, 3.5], "{item}");
                assert_eq!(sound.volume, 1.0, "{item}");
                game.audio.capture = Some(Vec::new());
                assert!(!game.interact_sulfur_cube(0, item).unwrap(), "{item}");
                assert!(
                    game.audio.capture.take().unwrap().is_empty(),
                    "{item}: a lit cube takes no second click"
                );
            }
        });
    }

    /// `SulfurCube.hurtServer`: a burning arrow and a burning thrown
    /// trident prime an explosive cube inside the hurt — the primed sound
    /// already plays and the outbox is drained when the hit lands — while a
    /// trident that is not on fire only knocks it.
    #[test]
    #[ignore = "daily"]
    fn burning_projectiles_prime_a_sulfur_cube_in_the_hurt() {
        use horizon_client::projectiles::{Hit, Projectile, ProjectileKind};
        use horizon_core::geometry::Vec3;
        crate::game::native_entity_refs::tests::with_game(|game| {
            sulfur_cube::set_tnt_explodes(true);
            let kind = game
                .res
                .mob_types()
                .get("minecraft:sulfur_cube")
                .unwrap()
                .clone();
            for (id, shot_kind, on_fire, primes) in [
                (
                    21,
                    ProjectileKind::Arrow {
                        base_damage: 2.0,
                        critical: false,
                        effect: None,
                    },
                    true,
                    true,
                ),
                (22, ProjectileKind::Trident { critical: false }, true, true),
                (
                    23,
                    ProjectileKind::Trident { critical: false },
                    false,
                    false,
                ),
            ] {
                game.mobs.clear();
                let mut mob = Mob::new(id, kind.clone(), Vec3::ZERO, 0.0);
                mob.extra.set_body(Some("minecraft:tnt".into()));
                mob.extra.armor_attributes =
                    game.motion.attributes.create(&mob.kind.id).map(Box::new);
                sulfur_cube::adopt_body(&mut mob);
                game.mobs.push(mob);
                let mut p = Projectile::new(shot_kind, Vec3::new(2.0, 0.0, 0.0), Some(Who::Player));
                p.id = 900 + id;
                p.previous = Vec3::new(2.0, 0.0, 0.0);
                p.velocity = Vec3::new(-1.0, 0.0, 0.0);
                // The projectile's own on-fire state, as `Entity.isOnFire`.
                if on_fire {
                    p.fire_ticks = 100;
                }
                game.audio.capture = Some(Vec::new());
                game.projectile_hit(
                    &p,
                    Hit::Entity {
                        who: Who::Mob(id),
                        at: Vec3::ZERO,
                    },
                )
                .unwrap();
                let cube = &game.mobs[0];
                assert_eq!(
                    sulfur_cube::primed(cube),
                    primes,
                    "id={id} on_fire={on_fire}"
                );
                assert!(
                    cube.outbox.is_empty(),
                    "id={id}: the hurt drains the cube's outbox: {:?}",
                    cube.outbox
                );
                let heard = game.audio.capture.take().unwrap_or_default();
                let primed_sounds = heard
                    .iter()
                    .filter(|s| s.event == "minecraft:entity.tnt.primed")
                    .count();
                assert_eq!(
                    primed_sounds,
                    usize::from(primes),
                    "id={id}: priming sounds in the hurt, not after it: {heard:?}"
                );
            }
        });
    }
}

#[cfg(test)]
mod off_level_tests {
    use super::*;
    use horizon_core::geometry::Vec3;

    #[test]
    #[ignore = "daily"]
    fn power_does_not_prime_a_frozen_sulfur_cube() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            let power = game
                .pack
                .assets
                .registry
                .default_state("minecraft:redstone_block")
                .unwrap();
            let kind = game
                .res
                .mob_types()
                .get("minecraft:sulfur_cube")
                .unwrap()
                .clone();
            for (id, x, mount) in [(73, 1, Some(72)), (74, 4, None)] {
                game.world.set(x, 79, 1, power).unwrap();
                let mut m = horizon_client::mobs::Mob::new(
                    id,
                    kind.clone(),
                    Vec3::new(f64::from(x), 80.0, 1.0),
                    0.0,
                );
                m.extra.set_body(Some("minecraft:tnt".into()));
                m.extra.armor_attributes = game.motion.attributes.create(&m.kind.id).map(Box::new);
                sulfur_cube::adopt_body(&mut m);
                m.extra.mount = mount;
                game.mobs.push(m);
            }
            let ghost = horizon_client::mobs::Mob::new(72, kind, Vec3::ZERO, 0.0);
            game.persist
                .off_level
                .insert(72, crate::game::persist::OffLevel::Mob(ghost));
            let primable = game.sulfur_cubes_adopted_explosive();
            game.sulfur_cube_power_priming(&primable);
            assert!(!sulfur_cube::primed(game.mob_object(73).unwrap()));
            assert!(sulfur_cube::primed(game.mob_object(74).unwrap()));
        });
    }
}

#[cfg(test)]
mod thrower_tests {
    use horizon_client::{advancements as adv, items::ItemStack, mobs::Mob};
    use horizon_core::geometry::Vec3;
    use horizon_world::lazy_json::LazyJson;

    /// `SulfurCube.pickUpItem` calls `onItemPickup`, which fires
    /// THROWN_ITEM_PICKED_UP_BY_ENTITY for the player who threw the item (how
    /// "Uh Oh" counts dropped TNT). The cube takes it in its own tick, outside
    /// any turn, and a server has no player of its own: the thrower is a
    /// player it serves, who earns it, and no one else does.
    #[test]
    #[ignore = "daily"]
    fn a_sulfur_cube_credits_the_served_player_who_threw_the_item() {
        const ADV: &str = "horizon:test/sulfur_cube_pickup";
        const TRIGGER: &str = "minecraft:thrown_item_picked_up_by_entity";
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let mut tree = adv::Tree::default();
            tree.list.push(adv::Advancement {
                id: ADV.into(),
                parent: None,
                display: None,
                criteria: vec![adv::Criterion {
                    name: "pickup".into(),
                    trigger: TRIGGER.into(),
                    conditions: LazyJson::new(&serde_json::json!({})),
                }],
                requirements: vec![vec!["pickup".into()]],
                rewards: Default::default(),
            });
            tree.by_id.insert(ADV.into(), 0);
            tree.by_trigger.insert(TRIGGER.into(), vec![(0, 0)]);
            game.adv.tree = std::sync::Arc::new(tree);
            game.lan.as_mut().unwrap().hub.guests.update_all(|guest| {
                guest.loaded = true;
                guest.advancements_loaded = true;
            });
            let kind = game
                .res
                .mob_types()
                .get("minecraft:sulfur_cube")
                .unwrap()
                .clone();
            let item = kind.tempt.first().expect("a swallowable item").to_string();
            game.next_entity += 1;
            let id = game.next_entity;
            game.mobs.push(Mob::new(id, kind, Vec3::ZERO, 0.0));
            game.creatures.ticked.insert(id);
            game.spawn_item(ItemStack::new(&item, 1), [0.0; 3], [0.0; 3], 0);
            // `ItemEntity.getOwner`: guest 13 threw it.
            game.just_spawned_item().unwrap().thrower = Some([0, 0, 0, 13]);
            game.sulfur_cube_pickups();
            let cube = game.mobs.iter().find(|m| m.id == id).unwrap();
            assert!(cube.extra.body_id().is_some(), "the cube took the item");
            let hub = &game.lan.as_ref().unwrap().hub;
            assert!(hub.guest(13).unwrap().advancements.has(ADV, "pickup"));
            assert!(!hub.guest(12).unwrap().advancements.has(ADV, "pickup"));
        });
    }
}
