use super::*;
use serde_json::json;

pub(crate) fn kind() -> Arc<MobType> {
    Arc::new(MobType {
        shadow: None,
        id: "minecraft:cow".into(),
        species: Species::Cow,
        width: 0.9,
        height: 1.4,
        eye_height: 1.3,
        category: "creature".into(),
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
        flags: Flags {
            animal: true,
            ..Default::default()
        },
        model: Arc::new(Part::parse("root", &json!({}))),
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
}
#[test]
#[ignore = "daily"]
fn declared_health_spawn_fields_match_computed_values() {
    use horizon_world::attributes::entity::Catalog;
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let catalog =
        Catalog::from_json(&horizon_world::json_file::read(&root.join("attributes.json")).unwrap())
            .unwrap();
    // Attributes.MAX_HEALTH is ranged from 1 to 1024 in vanilla.
    for (declared, expected) in [(-5.0, 1.0), (5000.0, 1024.0), (1e300, 1024.0)] {
        let merged = Arc::new(
            catalog
                .with_entity_row(
                    "ruby:ghoul",
                    "minecraft:zombie",
                    &[("minecraft:max_health".into(), declared)],
                )
                .unwrap(),
        );
        let mut mob_type = Arc::unwrap_or_clone(kind());
        mob_type.id = "ruby:ghoul".into();
        mob_type.take_attribute_row(Arc::new(merged.entity_row("ruby:ghoul").unwrap()), &merged);
        let mut live = merged.create("ruby:ghoul").unwrap();
        let health = merged.id("minecraft:max_health").unwrap();
        assert_eq!(live.base_value(health).unwrap(), declared);
        assert_eq!(mob_type.attributes["minecraft:max_health"], declared);
        assert_eq!(live.value(health).unwrap(), expected);
        for mob in [
            Mob::new(7, Arc::new(mob_type.clone()), Vec3::ZERO, 0.0),
            Mob::new_remote(7, Arc::new(mob_type.clone()), Vec3::ZERO, 0.0),
        ] {
            assert_eq!(f64::from(mob.health), expected, "declared {declared}");
            assert_eq!(
                f64::from(mob.attrs.max_health),
                expected,
                "declared {declared}"
            );
        }
    }
}

/// `n` mobs in pens of 20 spread over a square of `side` blocks, as on a
/// server's farms; their snapshot and its grid.
fn herd(n: u32, side: f64) -> (Vec<Seen>, seen_grid::SeenGrid) {
    let kind = kind();
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = |range: f64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 11) as f64 / (1u64 << 53) as f64 * range
    };
    let mut pen = Vec3::ZERO;
    let seen: Vec<Seen> = (0..n)
        .map(|id| {
            if id % 20 == 0 {
                pen = Vec3::new(next(side), 64.0, next(side));
            }
            let at = Vec3::new(pen.x + next(8.0), 64.0, pen.z + next(8.0));
            Mob::new(id, kind.clone(), at, 0.0).seen(None, &crate::items::Items::empty())
        })
        .collect();
    let grid = seen_grid::SeenGrid::new(seen.iter().map(|s| s.bounds));
    (seen, grid)
}
/// `NearestLivingEntitySensor` over every mob, as the brains ran it.
fn scan(seen: &[Seen], me: &Seen, area: Aabb) -> Vec<u32> {
    seen.iter()
        .filter(|o| o.id != me.id && o.alive && o.bounds.intersects(area))
        .map(|o| o.id)
        .collect()
}
fn indexed(seen: &[Seen], grid: &seen_grid::SeenGrid, me: &Seen, area: Aabb) -> Vec<u32> {
    let mut near = Vec::new();
    assert!(grid.candidates(area, &mut near));
    near.iter()
        .map(|&i| &seen[i as usize])
        .filter(|o| o.id != me.id && o.alive && o.bounds.intersects(area))
        .map(|o| o.id)
        .collect()
}

#[test]
fn the_grid_finds_what_the_scan_finds() {
    let (seen, grid) = herd(600, 160.0);
    for me in &seen {
        let area = me.bounds.inflate(Vec3::new(16.0, 16.0, 16.0));
        assert_eq!(indexed(&seen, &grid, me, area), scan(&seen, me, area));
    }
}

/// `MobWorld::seen` once per mob (a target, a breeding partner...), by
/// scan as before and by the tick's id index.
#[test]
#[ignore]
fn lookup_cost() {
    for n in [500u32, 1000, 2000] {
        let (seen, _) = herd(n, 256.0);
        let index: crate::fast_hash::FxHashMap<u32, u32> = seen
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id, i as u32))
            .collect();
        let wanted: Vec<u32> = (0..n).map(|i| (i * 7919) % n).collect();
        let t = std::time::Instant::now();
        let a: usize = wanted
            .iter()
            .filter_map(|&id| seen.iter().find(|s| s.id == id))
            .map(|s| s.id as usize)
            .sum();
        let before = t.elapsed().as_secs_f64() * 1e3;
        let t = std::time::Instant::now();
        let b: usize = wanted
            .iter()
            .filter_map(|&id| index.get(&id).map(|&i| &seen[i as usize]))
            .map(|s| s.id as usize)
            .sum();
        let after = t.elapsed().as_secs_f64() * 1e3;
        assert_eq!(a, b);
        println!(
            "{n} lookups over {n} mobs ({} B each): {before:.3} ms -> {after:.3} ms",
            std::mem::size_of::<Seen>()
        );
    }
}

/// Natural spawning's `isUnobstructed` box test against every mob (real
/// `Mob`s), by scan and by a grid built once for the pass.
#[test]
#[ignore]
fn spawn_box_cost() {
    let kind = kind();
    for n in [500u32, 1000, 2000] {
        let (seen, _) = herd(n, 384.0);
        let mobs: Vec<Mob> = seen
            .iter()
            .map(|s| Mob::new(s.id, kind.clone(), s.position, 0.0))
            .collect();
        let mut seed = 7u64;
        let mut next = |range: f64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 11) as f64 / (1u64 << 53) as f64 * range
        };
        let queries: Vec<Aabb> = (0..100)
            .map(|_| {
                let (x, z) = (next(384.0), next(384.0));
                Aabb::new(Vec3::new(x, 64.0, z), Vec3::new(x + 0.9, 65.4, z + 0.9))
            })
            .collect();
        let t = std::time::Instant::now();
        let a: Vec<bool> = queries
            .iter()
            .map(|&q| {
                mobs.iter()
                    .any(|m| m.alive() && !m.removed && m.bounds().intersects(q))
            })
            .collect();
        let before = t.elapsed().as_secs_f64() * 1e3;
        let t = std::time::Instant::now();
        let boxes: Vec<Aabb> = mobs.iter().map(|m| m.bounds()).collect();
        let grid = seen_grid::SeenGrid::new(boxes.iter().copied());
        let build = t.elapsed().as_secs_f64() * 1e3;
        let mut near = Vec::new();
        let b: Vec<bool> = queries
            .iter()
            .map(|&q| {
                assert!(grid.candidates(q, &mut near));
                near.iter().any(|&i| boxes[i as usize].intersects(q))
            })
            .collect();
        let after = t.elapsed().as_secs_f64() * 1e3;
        assert_eq!(a, b);
        println!(
            "{n} mobs, 100 spawn box tests: {before:.3} ms -> {after:.3} ms (grid build {build:.3} ms included)"
        );
    }
}

/// One tick of sensing: a twentieth of the mobs fire their sensor.
#[test]
#[ignore]
fn sensor_cost() {
    for (n, side) in [(500u32, 256.0), (1000, 384.0), (2000, 512.0)] {
        let (seen, grid) = herd(n, side);
        let time = |f: &dyn Fn(&Seen, Aabb) -> usize| {
            let t = std::time::Instant::now();
            let mut found = 0;
            for me in &seen {
                found += f(me, me.bounds.inflate(Vec3::new(16.0, 16.0, 16.0)));
            }
            (t.elapsed().as_secs_f64() * 1e3 / 20.0, found)
        };
        let (before, a) = time(&|me, area| scan(&seen, me, area).len());
        let (after, b) = time(&|me, area| indexed(&seen, &grid, me, area).len());
        assert_eq!(a, b);
        println!("{n} mobs: per tick {before:.3} ms -> {after:.3} ms");
    }
}
