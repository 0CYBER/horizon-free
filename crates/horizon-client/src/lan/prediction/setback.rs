//! Safe setback resolution for movement prediction and blatant corrections.
//!
//! When a player's last agreed position (`Replay::agreed` or `Over::gross_from`) has become
//! obstructed by authoritative block collisions — for example after a falling block lands, a block
//! is placed, a door/trapdoor/fence gate closes, or a dynamic block entity's collision shape grows
//! or closes — teleporting the player straight back into the obstructing volume traps them in a
//! repeated setback loop.
//!
//! [`safe_setback_position`] keeps unobstructed setbacks unchanged (the common case for normal
//! violations) and, when `agreed` collides with world geometry, searches tightly bounded face
//! ejections around the obstructing boxes so legitimate players land on the nearest valid free
//! space without permitting wall-phasing or ceiling-clipping.

use crate::{collisions::SceneCollisions, pose::Dimensions, world::World};
use horizon_core::{
    geometry::{Aabb, Vec3, border::BorderGeometry},
    position::BlockPos,
};
use horizon_world::{
    block_collision::BlockCollisionRegistry,
    collision_context::{CollisionContext, EntityContextKind},
    collision_exclusions::{self, CollisionExclusions},
    entity_obstruction::EntityIdentity,
    world_movement::CollisionCheckRequest,
};

/// Same inset `move_collision` uses so touching a floor or wall flush is unobstructed.
const SHRINK: f64 = 1.0e-5_f32 as f64;
/// Maximum upward ejection onto a feet-level shape (e.g. a 1.5-block dynamic block entity).
const MAX_FEET_SHAPE_UP: f64 = 1.55;
/// Maximum downward ejection below a head-level obstruction.
const MAX_DROP_DOWN: f64 = 1.05;

fn bounds_at(dimensions: Dimensions, pos: [f64; 3]) -> Aabb {
    let half_w = f64::from(dimensions.width) * 0.5;
    Aabb::new(
        Vec3::new(pos[0] - half_w, pos[1], pos[2] - half_w),
        Vec3::new(
            pos[0] + half_w,
            pos[1] + f64::from(dimensions.height),
            pos[2] + half_w,
        ),
    )
}

fn shrunk_bounds(dimensions: Dimensions, pos: [f64; 3]) -> Aabb {
    let raw = bounds_at(dimensions, pos);
    let inset = Vec3::new(SHRINK, SHRINK, SHRINK);
    let shrunk = raw.deflate(inset);
    if shrunk.min_position().x < shrunk.max_position().x
        && shrunk.min_position().y < shrunk.max_position().y
        && shrunk.min_position().z < shrunk.max_position().z
    {
        shrunk
    } else {
        raw
    }
}

fn within_border(border: Option<&BorderGeometry>, bounds: Aabb) -> bool {
    let Some(border) = border else {
        return true;
    };
    let [min_x, min_z, max_x, max_z] = border.bounds(0.0);
    bounds.min_position().x >= min_x
        && bounds.max_position().x <= max_x
        && bounds.min_position().z >= min_z
        && bounds.max_position().z <= max_z
}

fn is_clear(
    world: &World,
    collision: &BlockCollisionRegistry<'_>,
    border: Option<&BorderGeometry>,
    dimensions: Dimensions,
    exclusions: &CollisionExclusions,
    pos: [f64; 3],
) -> bool {
    if !pos.iter().all(|v| v.is_finite()) {
        return false;
    }
    let bounds = shrunk_bounds(dimensions, pos);
    if !within_border(border, bounds) {
        return false;
    }
    let mut scene = SceneCollisions {
        world,
        binding: collision,
        subject: None,
    };
    collision_exclusions::no_world_collision(
        &mut scene,
        exclusions,
        CollisionCheckRequest {
            entity: EntityIdentity(0),
            context: CollisionContext::position(pos[1]).with_entity_kind(EntityContextKind::Player),
            bounds,
            candidate_budget: 1_000_000,
        },
    )
    .unwrap_or(false)
}

/// Returns `agreed` when it is unobstructed; otherwise returns the closest unobstructed position
/// tightly outside the colliding block shapes intersecting `agreed`, or `agreed` if entombed.
pub fn safe_setback_position(
    world: &World,
    collision: &BlockCollisionRegistry<'_>,
    border: Option<&BorderGeometry>,
    dimensions: Dimensions,
    exclusions: &CollisionExclusions,
    agreed: [f64; 3],
) -> [f64; 3] {
    if !agreed.iter().all(|v| v.is_finite()) {
        return agreed;
    }
    if is_clear(world, collision, border, dimensions, exclusions, agreed) {
        return agreed;
    }

    let agreed_bounds = shrunk_bounds(dimensions, agreed);
    let min = agreed_bounds.min_position();
    let max = agreed_bounds.max_position();
    let x_lo = min.x.floor() as i32 - 1;
    let x_hi = max.x.floor() as i32 + 1;
    let y_lo = min.y.floor() as i32 - 1;
    let y_hi = max.y.floor() as i32 + 1;
    let z_lo = min.z.floor() as i32 - 1;
    let z_hi = max.z.floor() as i32 + 1;

    let ctx = CollisionContext::position(agreed[1]).with_entity_kind(EntityContextKind::Player);
    let mut scene = SceneCollisions {
        world,
        binding: collision,
        subject: None,
    };
    let mut obstructing = Vec::new();
    for bx in x_lo..=x_hi {
        for by in y_lo..=y_hi {
            for bz in z_lo..=z_hi {
                let block_pos = BlockPos::new(bx, by, bz);
                let state = world.block(bx, by, bz);
                let Ok(shape) =
                    collision.collision_shape_with_context(&mut scene, state, block_pos, &ctx)
                else {
                    continue;
                };
                let shape = collision_exclusions::cut(shape, block_pos, exclusions.boxes());
                if shape.is_empty() {
                    continue;
                }
                let offset = Vec3::new(f64::from(bx), f64::from(by), f64::from(bz));
                for local in shape.boxes() {
                    let world_box = Aabb::new(
                        local.min_position().add_vector(offset),
                        local.max_position().add_vector(offset),
                    );
                    if world_box.intersects(agreed_bounds) {
                        obstructing.push(world_box);
                    }
                }
            }
        }
    }

    if obstructing.is_empty() {
        return agreed;
    }

    let half_w = f64::from(dimensions.width) * 0.5;
    let height = f64::from(dimensions.height);
    // Allows escaping the center of a 1-block cube (0.5 + half_w), while staying strictly below
    // 1.0 + half_w so a player touching one face of a 1-block wall cannot be ejected across it.
    let max_horiz = half_w + 0.55;

    let mut xs = Vec::new();
    let mut zs = Vec::new();
    let mut candidates = Vec::new();

    for b in &obstructing {
        let bmin = b.min_position();
        let bmax = b.max_position();

        // Upward onto the obstructing box's top face (never through a ceiling block above mid-calf).
        let dy_up = bmax.y - agreed[1];
        if dy_up > 0.0 && bmin.y < agreed[1] + 0.5 && dy_up <= MAX_FEET_SHAPE_UP {
            candidates.push([agreed[0], bmax.y, agreed[2]]);
        }

        // Downward below a head-level obstruction when airspace exists underneath.
        let down_y = bmin.y - height;
        let dy_down = agreed[1] - down_y;
        if dy_down > 0.0 && dy_down <= MAX_DROP_DOWN {
            candidates.push([agreed[0], down_y, agreed[2]]);
        }

        for cand_x in [bmin.x - half_w, bmax.x + half_w] {
            if (cand_x - agreed[0]).abs() <= max_horiz {
                xs.push(cand_x);
                candidates.push([cand_x, agreed[1], agreed[2]]);
            }
        }
        for cand_z in [bmin.z - half_w, bmax.z + half_w] {
            if (cand_z - agreed[2]).abs() <= max_horiz {
                zs.push(cand_z);
                candidates.push([agreed[0], agreed[1], cand_z]);
            }
        }
    }

    // L-corner ejections combining valid X and Z face shifts within the same horizontal budget.
    let max_horiz_sq = max_horiz * max_horiz;
    for &cx in &xs {
        for &cz in &zs {
            let dx = cx - agreed[0];
            let dz = cz - agreed[2];
            if dx * dx + dz * dz <= max_horiz_sq {
                candidates.push([cx, agreed[1], cz]);
            }
        }
    }

    let mut best: Option<(f64, [f64; 3])> = None;
    for cand in candidates {
        let dist_sq = (0..3).map(|i| (cand[i] - agreed[i]).powi(2)).sum::<f64>();
        if best.is_some_and(|(best_sq, _)| dist_sq >= best_sq) {
            continue;
        }
        if is_clear(world, collision, border, dimensions, exclusions, cand) {
            best = Some((dist_sq, cand));
        }
    }

    best.map_or(agreed, |(_, pos)| pos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_entity_anim::{Shulker, ShulkerStatus};
    use crate::lan::prediction::Replay;
    use crate::lan::prediction::record::Record;
    use crate::lan::prediction::turn::{self, Turn};
    use crate::motion::closest_space::closest_space_nudge;
    use crate::motion::{MotionWorld, PlayerMotion};
    use crate::sprint::Keys;

    const STANDING: Dimensions = Dimensions {
        width: 0.6,
        height: 1.8,
        eye_height: 1.62,
    };
    const CROUCHING: Dimensions = Dimensions {
        width: 0.6,
        height: 1.5,
        eye_height: 1.27,
    };

    #[test]
    fn unobstructed_agreed_position_is_unchanged() {
        let Some(f) = crate::test_fixtures::vanilla() else {
            return;
        };
        let mut world = World::test_scene(&f.assets, &f.render, 1).unwrap();
        let stone = f.assets.registry.default_state("minecraft:stone").unwrap();
        world.set(10, 63, 10, stone).unwrap();
        let at = [10.5, 64.0, 10.5];
        let resolved = safe_setback_position(
            &world,
            &f.collision,
            None,
            STANDING,
            &CollisionExclusions::default(),
            at,
        );
        assert_eq!(resolved, at);
    }

    #[test]
    fn obstructed_setbacks_escape_full_partial_and_dynamic_blocks() {
        let Some(f) = crate::test_fixtures::vanilla() else {
            return;
        };
        let stone = f.assets.registry.default_state("minecraft:stone").unwrap();
        let soul_sand = f
            .assets
            .registry
            .default_state("minecraft:soul_sand")
            .unwrap();
        let slab = f
            .assets
            .registry
            .default_state("minecraft:oak_slab")
            .unwrap();
        let trapdoor = f
            .assets
            .registry
            .default_state("minecraft:oak_trapdoor")
            .unwrap();
        let shulker = f
            .assets
            .registry
            .id_by_properties("minecraft:blue_shulker_box", &[("facing", "up")])
            .unwrap();

        // 1. Full block placed on player (e.g. falling gravel / placed stone): ejects cleanly.
        {
            let mut world = World::test_scene(&f.assets, &f.render, 1).unwrap();
            world.set(10, 63, 10, stone).unwrap();
            world.set(10, 64, 10, stone).unwrap();
            let agreed = [10.75, 64.0, 10.5];
            let safe = safe_setback_position(
                &world,
                &f.collision,
                None,
                STANDING,
                &CollisionExclusions::default(),
                agreed,
            );
            assert_ne!(safe, agreed);
            assert!(is_clear(
                &world,
                &f.collision,
                None,
                STANDING,
                &CollisionExclusions::default(),
                safe
            ));
            assert!(
                (safe[0] - 11.3).abs() < 1e-6,
                "closest free face is +X at 11.3, got {safe:?}"
            );
        }

        // 2. Partial blocks (bottom slab, closed trapdoor, soul sand): ejects cleanly onto top or side.
        for (name, state) in [
            ("oak_slab", slab),
            ("oak_trapdoor", trapdoor),
            ("soul_sand", soul_sand),
        ] {
            let mut world = World::test_scene(&f.assets, &f.render, 1).unwrap();
            world.set(10, 63, 10, stone).unwrap();
            world.set(10, 64, 10, state).unwrap();
            let agreed = [10.5, 64.0, 10.5];
            let safe = safe_setback_position(
                &world,
                &f.collision,
                None,
                STANDING,
                &CollisionExclusions::default(),
                agreed,
            );
            assert!(
                is_clear(
                    &world,
                    &f.collision,
                    None,
                    STANDING,
                    &CollisionExclusions::default(),
                    safe
                ),
                "{name}: resolved setback {safe:?} must be unobstructed"
            );
        }

        // 3. Dynamic block entity (opening/opened 1.5-tall shulker box when player stood at y=65.0
        //    on the closed top face): lifts cleanly onto y=65.5.
        {
            let mut world = World::test_scene(&f.assets, &f.render, 1).unwrap();
            world.set(10, 63, 10, stone).unwrap();
            world.set(10, 64, 10, shulker).unwrap();
            world.shulkers.insert(
                [10, 64, 10],
                Shulker {
                    status: ShulkerStatus::Opened,
                    progress: 1.0,
                    progress_old: 1.0,
                    open_count: 1,
                },
            );
            let agreed = [10.5, 65.0, 10.5];
            let safe = safe_setback_position(
                &world,
                &f.collision,
                None,
                STANDING,
                &CollisionExclusions::default(),
                agreed,
            );
            assert!(
                (safe[1] - 65.5).abs() < 1e-6 && safe[0] == 10.5 && safe[2] == 10.5,
                "expected lift onto opened shulker lid at y=65.5, got {safe:?}"
            );
            assert!(is_clear(
                &world,
                &f.collision,
                None,
                STANDING,
                &CollisionExclusions::default(),
                safe
            ));
        }

        // 4. Crouching dimensions work the same way (partial ceiling clearance).
        {
            let mut world = World::test_scene(&f.assets, &f.render, 1).unwrap();
            world.set(10, 63, 10, stone).unwrap();
            world.set(10, 64, 10, stone).unwrap();
            world.set(11, 66, 10, stone).unwrap(); // 2-block clearance: fits standing or crouching
            let agreed = [10.75, 64.0, 10.5];
            let safe = safe_setback_position(
                &world,
                &f.collision,
                None,
                CROUCHING,
                &CollisionExclusions::default(),
                agreed,
            );
            assert!(is_clear(
                &world,
                &f.collision,
                None,
                CROUCHING,
                &CollisionExclusions::default(),
                safe
            ));
        }
    }

    #[test]
    fn safe_setback_cannot_phase_through_walls_ceilings_or_world_border() {
        let Some(f) = crate::test_fixtures::vanilla() else {
            return;
        };
        let stone = f.assets.registry.default_state("minecraft:stone").unwrap();

        // 1. Entombed in a 3x3x3 solid cube: stays at agreed (never teleports out of solid rock).
        {
            let mut world = World::test_scene(&f.assets, &f.render, 1).unwrap();
            for x in 9..=11 {
                for y in 63..=66 {
                    for z in 9..=11 {
                        world.set(x, y, z, stone).unwrap();
                    }
                }
            }
            let agreed = [10.5, 64.0, 10.5];
            assert_eq!(
                safe_setback_position(
                    &world,
                    &f.collision,
                    None,
                    STANDING,
                    &CollisionExclusions::default(),
                    agreed,
                ),
                agreed
            );
        }

        // 2. Slightly inside west side of a 1-block wall at x=10 with west (x=9) blocked:
        //    must NOT eject across the wall to x=11.3 (distance 1.4 > max_horiz 0.85).
        {
            let mut world = World::test_scene(&f.assets, &f.render, 1).unwrap();
            for z in 9..=11 {
                for y in 64..=66 {
                    world.set(9, y, z, stone).unwrap();
                    world.set(10, y, z, stone).unwrap();
                }
            }
            // Roof above prevents +Y escape; east side (x=11) is open air.
            world.set(10, 67, 10, stone).unwrap();
            let agreed = [9.9, 64.0, 10.5];
            let safe = safe_setback_position(
                &world,
                &f.collision,
                None,
                STANDING,
                &CollisionExclusions::default(),
                agreed,
            );
            assert_eq!(
                safe, agreed,
                "must never phase across a wall into open space on the far side"
            );
        }

        // 3. Ceiling block at y=65 overlapping head must NEVER lift player onto y=66.
        {
            let mut world = World::test_scene(&f.assets, &f.render, 1).unwrap();
            for x in 9..=11 {
                for z in 9..=11 {
                    world.set(x, 63, z, stone).unwrap();
                    world.set(x, 65, z, stone).unwrap();
                }
            }
            let agreed = [10.5, 64.0, 10.5];
            let safe = safe_setback_position(
                &world,
                &f.collision,
                None,
                STANDING,
                &CollisionExclusions::default(),
                agreed,
            );
            assert!(
                safe[1] < 65.5,
                "must never clip player up through ceiling block: {safe:?}"
            );
        }

        // 4. World border blocks ejection outside the border.
        {
            let mut world = World::test_scene(&f.assets, &f.render, 1).unwrap();
            world.set(10, 63, 10, stone).unwrap();
            world.set(10, 64, 10, stone).unwrap();
            // Border ends at x = 11.0: agreed (max_x = 10.95) is inside, while +X (11.3) is outside,
            // so safe_setback_position must reject +X and pick an unobstructed face inside the border.
            let border = BorderGeometry::new([6.0, 10.5], 10.0, 100).unwrap();
            let agreed = [10.65, 64.0, 10.5];
            let safe = safe_setback_position(
                &world,
                &f.collision,
                Some(&border),
                STANDING,
                &CollisionExclusions::default(),
                agreed,
            );
            assert!(
                within_border(Some(&border), shrunk_bounds(STANDING, safe)),
                "safe setback {safe:?} must stay within world border"
            );
        }
    }

    #[test]
    fn legitimate_escape_from_closed_shulker_passes_replay_while_cheats_still_flag() {
        let Some(f) = crate::test_fixtures::vanilla() else {
            return;
        };
        let stone = f.assets.registry.default_state("minecraft:stone").unwrap();
        let shulker = f
            .assets
            .registry
            .id_by_properties("minecraft:blue_shulker_box", &[("facing", "up")])
            .unwrap();
        let glass = f.assets.registry.default_state("minecraft:glass").unwrap();

        let make_world = |block| {
            let mut world = World::test_scene(&f.assets, &f.render, 1).unwrap();
            for x in 8..=12 {
                for z in 8..=12 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
            world.set(10, 64, 10, block).unwrap();
            if block == shulker {
                world.shulkers.insert([10, 64, 10], Shulker::default());
            }
            world
        };

        let tick_once = |world: &mut World, body: &mut PlayerMotion| {
            body.nudge = closest_space_nudge(body, world, &f.suffocation, &[]);
            MotionWorld {
                entities: &[],
                player: body,
                scene: world,
                assets: &f.assets,
                collision_binding: &f.collision,
                resources: &f.motion,
                health: &f.motion.health,
                tag_items: None,
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
            }
            .replayed_tick(Keys::default(), false)
            .unwrap();
            [body.position.x, body.position.y, body.position.z]
        };

        // Case A: Legitimate client embedded inside a closed shulker box runs moveTowardsClosestSpace
        // for 6 ticks with zero movement keys and escapes cleanly with 0 prediction flags.
        {
            let mut client_world = make_world(shulker);
            let mut server_world = make_world(shulker);
            let start = [10.65, 64.0, 10.5];
            let mut client =
                PlayerMotion::new(&f.motion, Vec3::new(start[0], start[1], start[2])).unwrap();
            client.ground.on_ground = true;
            let mut server_base = client.clone();

            let mut replay: Option<Box<Replay>> = None;
            let mut record = Record::default();
            record.teleported(start, false);

            let mut last = start;
            for tick in 1..=6u64 {
                let next = tick_once(&mut client_world, &mut client);
                assert!(
                    next[0] > last[0] || tick >= 4,
                    "client must be nudged out of closed shulker on tick {tick}: {last:?} -> {next:?}"
                );
                last = next;
                record.moved(
                    Some(next),
                    Some((0.0, 0.0)),
                    u8::from(client.ground.on_ground),
                );
                record.tick_end(0, false);
            }
            assert!(
                last[0] >= 11.2,
                "player should have escaped closed shulker cleanly: {last:?}"
            );

            let (over, _) = turn::turn(
                &mut record,
                &mut replay,
                &server_base,
                Turn {
                    held: false,
                    waiting: false,
                    position: last,
                    tolerance: 0.03,
                    blatant_speed: 0.25,
                },
                |body, keys, sprinting| {
                    body.nudge = closest_space_nudge(body, &server_world, &f.suffocation, &[]);
                    MotionWorld {
                        entities: &[],
                        player: body,
                        scene: &mut server_world,
                        assets: &f.assets,
                        collision_binding: &f.collision,
                        resources: &f.motion,
                        health: &f.motion.health,
                        tag_items: None,
                        block_registries: None,
                        loop_context: crate::test_resources::server_loop_context(),
                        damage_hooks: &crate::health::DamageHooks::NONE,
                    }
                    .replayed_tick(keys, sprinting)
                },
            );
            assert!(
                over.is_none(),
                "legitimate closed-shulker escape must not flag prediction: {over:?}"
            );
            let _ = &mut server_base;
        }

        // Case B: Cheater claiming fake +0.100 nudges in open air or inside non-suffocating glass
        // MUST still be flagged!
        for (label, block, start) in [
            ("open air", stone, [8.5, 64.0, 8.5]),
            ("glass", glass, [10.65, 64.0, 10.5]),
        ] {
            let mut server_world = make_world(block);
            let mut server_base =
                PlayerMotion::new(&f.motion, Vec3::new(start[0], start[1], start[2])).unwrap();
            server_base.ground.on_ground = true;

            let mut replay: Option<Box<Replay>> = None;
            let mut record = Record::default();
            record.teleported(start, false);
            let mut last = start;
            for tick in 1..=3u64 {
                last = [start[0] + 0.1 * tick as f64, start[1], start[2]];
                record.moved(Some(last), Some((0.0, 0.0)), 1);
                record.tick_end(0, false);
            }
            let (over, _) = turn::turn(
                &mut record,
                &mut replay,
                &server_base,
                Turn {
                    held: false,
                    waiting: false,
                    position: last,
                    tolerance: 0.03,
                    blatant_speed: 0.25,
                },
                |body, keys, sprinting| {
                    body.nudge = closest_space_nudge(body, &server_world, &f.suffocation, &[]);
                    MotionWorld {
                        entities: &[],
                        player: body,
                        scene: &mut server_world,
                        assets: &f.assets,
                        collision_binding: &f.collision,
                        resources: &f.motion,
                        health: &f.motion.health,
                        tag_items: None,
                        block_registries: None,
                        loop_context: crate::test_resources::server_loop_context(),
                        damage_hooks: &crate::health::DamageHooks::NONE,
                    }
                    .replayed_tick(keys, sprinting)
                },
            );
            assert!(
                over.is_some_and(|o| o.ticks > 0),
                "fake +0.100 nudge in {label} must remain flagged"
            );
        }

        // Case C: Cheater attempting a +0.8/tick speed hack while starting inside a closed shulker
        // MUST still be flagged (blatant + prediction)!
        {
            let mut server_world = make_world(shulker);
            let start = [10.65, 64.0, 10.5];
            let mut server_base =
                PlayerMotion::new(&f.motion, Vec3::new(start[0], start[1], start[2])).unwrap();
            server_base.ground.on_ground = true;
            let mut replay: Option<Box<Replay>> = None;
            let mut record = Record::default();
            record.teleported(start, false);
            let jumped = [start[0] + 0.8, start[1], start[2]];
            record.moved(Some(jumped), Some((0.0, 0.0)), 1);
            record.tick_end(0, false);
            let (over, _) = turn::turn(
                &mut record,
                &mut replay,
                &server_base,
                Turn {
                    held: false,
                    waiting: false,
                    position: jumped,
                    tolerance: 0.03,
                    blatant_speed: 0.25,
                },
                |body, keys, sprinting| {
                    body.nudge = closest_space_nudge(body, &server_world, &f.suffocation, &[]);
                    MotionWorld {
                        entities: &[],
                        player: body,
                        scene: &mut server_world,
                        assets: &f.assets,
                        collision_binding: &f.collision,
                        resources: &f.motion,
                        health: &f.motion.health,
                        tag_items: None,
                        block_registries: None,
                        loop_context: crate::test_resources::server_loop_context(),
                        damage_hooks: &crate::health::DamageHooks::NONE,
                    }
                    .replayed_tick(keys, sprinting)
                },
            );
            assert!(
                over.is_some_and(|o| o.ticks > 0 && o.gross > 0),
                "speed hack from inside a closed shulker must still flag prediction and blatant"
            );
        }
    }
}
