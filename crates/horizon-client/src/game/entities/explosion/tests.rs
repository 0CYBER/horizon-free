#[test]
fn collider_columns_match_block_reads_across_sections_and_missing_chunks() {
    use horizon_client::chunk::{Chunk, ColumnLayout, Section};
    use std::sync::Arc;

    let mut world = World::new(BlockStateId(5), 0);
    let mut chunk = Chunk::with_layout(-1, 0, ColumnLayout::new(-32, 64).unwrap());
    Arc::make_mut(&mut chunk.sections[0]).blocks = Section::from_blocks(&[9; 4096]);
    let mixed = std::array::from_fn(|i| {
        let (x, y, z) = (i & 15, i >> 8, (i >> 4) & 15);
        if (3 * x + 5 * y + z) % 7 < 3 { 9 } else { 0 }
    });
    Arc::make_mut(&mut chunk.sections[1]).blocks = Section::from_blocks(&mixed);
    world.chunks.insert((-1, 0), Arc::new(chunk));

    let may_collide = |state: BlockStateId| matches!(state.0, 5 | 9);
    for y in -50..=36 {
        let lo = [-17, y, -1];
        for (x, z) in [(0, 1), (1, 1), (3, 15), (16, 16), (17, 1), (1, 17)] {
            let (wx, wz) = (lo[0] + x as i32, lo[2] + z as i32);
            let chunk = world.chunks.get_chunk(wx >> 4, wz >> 4);
            for height in [1, 16, 25, 32] {
                let expected = (0..height).fold(0, |marks, i| {
                    let block = chunk.map_or(world.air, |c| c.block(wx & 15, y + i, wz & 15));
                    marks | (u32::from(may_collide(block)) << i)
                });
                assert_eq!(
                    collider_column(&world, may_collide, lo, height, x, z),
                    expected,
                    "at {wx},{y},{wz} with height {height}"
                );
            }
        }
    }
}

#[test]
fn air_targets_are_rechecked_after_a_block_appears_in_another_section() {
    use horizon_client::chunk::Chunk;
    use std::sync::Arc;

    let air = BlockStateId(0);
    let mut world = World::new(air, 0);
    world.chunks.insert((-1, 0), Arc::new(Chunk::empty(-1, 0)));
    let targets = [[1, 63, 1], [-1, 64, 0], [0, 63, 0]];
    let clear = |world: &World| targets_are_air(world, &targets, |state| state == air);
    assert!(clear(&world));
    world.set(-1, 64, 0, BlockStateId(1)).unwrap();
    assert!(!clear(&world));
}

#[test]
fn late_air_change_restores_the_same_hash_order_before_shuffling() {
    use horizon_client::chunk::Chunk;
    use std::sync::Arc;

    let air = BlockStateId(0);
    let mut world = World::new(air, 0);
    world.chunks.insert((-1, 0), Arc::new(Chunk::empty(-1, 0)));
    let visits: Vec<_> = (0..96)
        .map(|i| Key([-1 - i % 12, 60 + i / 12, 1]))
        .collect();
    let mut set = JavaHashMap::default();
    for &key in &visits {
        set.put(key, ());
    }
    let expected: Vec<_> = set.entries().map(|(key, _)| key.0).collect();

    let mut targets = ExplosionTargets::from_visits(visits, true);
    assert_ne!(targets.positions, expected);
    assert_eq!(
        targets.prepare_block_step(&world, true, |s| s == air),
        Some(96)
    );
    assert_ne!(targets.positions, expected);
    // A nested action during entity damage places a block in another section.
    world.set(-1, 64, 1, BlockStateId(1)).unwrap();
    assert_eq!(targets.prepare_block_step(&world, true, |s| s == air), None);
    assert_eq!(targets.positions, expected);
    // Once a listener sees the ordered list, even its duplicates survive.
    targets.positions.swap(0, 1);
    targets.positions.push(expected[0]);
    let edited = targets.positions.clone();
    assert_eq!(
        targets.prepare_block_step(&world, false, |s| s == air),
        None
    );
    assert_eq!(targets.positions, edited);
}

struct DropProbe {
    edit: bool,
    seen: std::sync::Arc<std::sync::Mutex<Vec<[i32; 3]>>>,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for DropProbe {
    fn loot_drops(&self, _: &mut dyn mod_api::ServerHost, event: &mut mod_api::LootDropsEvent<'_>) {
        if self.edit {
            *event.drops = vec![
                mod_api::ItemStack::new(
                    mod_api::__private::item_key("minecraft:diamond").unwrap(),
                    1,
                )
                .unwrap(),
            ];
        }
    }
    fn block_drops(
        &self,
        _: &dyn mod_api::LevelHost,
        event: &mut mod_api::BlockDropsEvent<'_>,
    ) -> mod_api::Flow {
        let pos = [event.pos.x, event.pos.y, event.pos.z];
        self.seen.lock().unwrap().push(pos);
        assert!(event.breaker.is_none() && event.tool.is_none());
        assert!(
            event.breaker_entity.is_none() && event.block_entity.is_none(),
            "a blast and an untagged break give no breaker entity or block entity"
        );
        assert_eq!(event.drops.len(), 1);
        assert_eq!(
            event.drops[0].stack.count(),
            1,
            "only this block's contribution"
        );
        if self.edit {
            assert_eq!(
                mod_api::__private::item_key_id(event.drops[0].stack.item()).unwrap(),
                "minecraft:diamond",
                "loot modifiers ran first"
            );
            event.experience = 5;
            if matches!(event.pos.x, 1 | 4) {
                return mod_api::Flow::Cancel;
            }
            *event.drops = vec![ItemDrop::new(
                mod_api::ItemStack::new(
                    mod_api::__private::item_key("minecraft:emerald").unwrap(),
                    3,
                )
                .unwrap(),
                [7.0, 80.0, 7.0],
                [0.1, 0.2, 0.3],
                42,
            )];
        }
        mod_api::Flow::Continue
    }
}

/// A no-op listener preserves cross-block merging and level-random draws.
/// Edits/cancel affect only the originating block, after loot modifiers, on
/// both real caller paths; cancel also suppresses a mob break's silverfish.
#[test]
#[ignore = "daily"]
fn explosion_and_mob_breaks_apply_block_drops() {
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_client::mobs::MobEvent;
    use std::sync::{Arc, Mutex};
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        let dirt = game
            .pack
            .assets
            .registry
            .default_state("minecraft:dirt")
            .unwrap();
        let infested = game
            .pack
            .assets
            .registry
            .default_state("minecraft:infested_stone")
            .unwrap();
        let blast = |game: &mut Game<'_>| {
            game.dropped.clear();
            game.orbs.clear();
            game.world.random.set_seed(7);
            let mut drops = ExplosionDrops::default();
            for pos in [[1, 64, 1], [2, 64, 1]] {
                game.world.set(pos[0], pos[1], pos[2], dirt).unwrap();
                game.explosion_hit_block(
                    pos,
                    4.0,
                    BlockInteraction::Destroy,
                    &ExplosionStart::from(mod_api::__private::built::ExplosionStart {
                        dimension: "minecraft:overworld",
                        center: [0.0; 3],
                        radius: 4.0,
                        fire: false,
                        interaction: mod_api::BlockInteraction::Destroy,
                        damage_type: "minecraft:explosion",
                        source: None,
                        owner: None,
                    }),
                    &mut drops,
                )
                .unwrap();
            }
            game.spawn_explosion_drops(drops);
            game.world.random.next_int()
        };
        let baseline = blast(game);
        assert_eq!(game.dropped.len(), 1);
        assert_eq!(game.dropped[0].stack.count, 2);
        let position = game.dropped[0].position;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods = |edit| {
            vec![mod_api::ModEntry::new(
                "drop-probe",
                Box::new(DropProbe {
                    edit,
                    seen: seen.clone(),
                }),
            )]
            .into()
        };
        mod_platform::testing::with_mods(mods(false), || {
            assert_eq!(blast(game), baseline);
            assert_eq!(game.dropped.len(), 1);
            assert_eq!(game.dropped[0].stack.count, 2);
            assert_eq!(game.dropped[0].position, position);
            assert!(game.orbs.is_empty(), "explosions default to no XP");
        });
        assert_eq!(*seen.lock().unwrap(), [[1, 64, 1], [2, 64, 1]]);
        seen.lock().unwrap().clear();
        mod_platform::testing::with_mods(mods(true), || {
            blast(game);
            let check = |game: &Game<'_>| {
                assert_eq!(game.dropped.len(), 1);
                let item = &game.dropped[0];
                assert_eq!(&*item.stack.item, "minecraft:emerald");
                assert_eq!(item.stack.count, 3);
                assert_eq!(item.position, Vec3::new(7.0, 80.0, 7.0));
                assert_eq!(item.velocity, Vec3::new(0.1, 0.2, 0.3));
                assert_eq!(item.pickup_delay, 42);
                assert_eq!(
                    game.orbs
                        .iter()
                        .map(|orb| orb.points() * orb.count)
                        .sum::<u32>(),
                    5
                );
            };
            check(game);
            for (x, state) in [(3, dirt), (4, infested)] {
                game.dropped.clear();
                game.orbs.clear();
                game.world.set(x, 64, 1, state).unwrap();
                game.handle_mob_events(vec![MobEvent::BreakBlock {
                    pos: [x, 64, 1],
                    drop: true,
                    by: None,
                    breaker: None,
                }])
                .unwrap();
                if x == 3 {
                    check(game);
                } else {
                    assert!(game.dropped.is_empty() && game.orbs.is_empty());
                    assert!(game.mobs.is_empty(), "cancel suppresses spawnAfterBreak");
                }
                assert_eq!(game.world.block(x, 64, 1), game.world.air);
            }
            game.ui
                .rules
                .set("block_drops", horizon_client::gamerules::Value::Bool(false));
            game.world.set(5, 64, 1, dirt).unwrap();
            game.handle_mob_events(vec![MobEvent::BreakBlock {
                pos: [5, 64, 1],
                drop: true,
                by: None,
                breaker: None,
            }])
            .unwrap();
            assert!(game.dropped.is_empty() && game.orbs.is_empty());
        });
        assert_eq!(
            *seen.lock().unwrap(),
            [[1, 64, 1], [2, 64, 1], [3, 64, 1], [4, 64, 1], [5, 64, 1]]
        );
        game.ui
            .rules
            .set("block_drops", horizon_client::gamerules::Value::Bool(true));
        game.world.set(6, 64, 1, infested).unwrap();
        game.handle_mob_events(vec![MobEvent::BreakBlock {
            pos: [6, 64, 1],
            drop: true,
            by: None,
            breaker: None,
        }])
        .unwrap();
        assert_eq!(game.world.block(6, 64, 1), game.world.air);
        assert_eq!(
            game.mobs.len(),
            1,
            "allowed spawnAfterBreak runs exactly once"
        );
        assert_eq!(
            game.mobs[0].species(),
            horizon_client::mobs::Species::Silverfish
        );
    });
}

/// `exploded_positions` before rays reused what they looked up: every step
/// looked its block up and put it in the set.
fn exploded_positions_stepwise(
    game: &mut Game<'_>,
    center: [f64; 3],
    radius: f32,
    resists: Option<([i32; 3], f32)>,
    portal_proof: bool,
) -> Vec<[i32; 3]> {
    let (min_y, max_y) = game.with_level(|_, level, _| {
        use horizon_world::level::LevelAccess;
        (level.min_y(), level.max_y())
    });
    let mut set: JavaHashMap<Key, ()> = JavaHashMap::default();
    for xx in 0..16 {
        for yy in 0..16 {
            for zz in 0..16 {
                if !(xx == 0 || xx == 15 || yy == 0 || yy == 15 || zz == 0 || zz == 15) {
                    continue;
                }
                let mut xd = f64::from(xx as f32 / 15.0 * 2.0 - 1.0);
                let mut yd = f64::from(yy as f32 / 15.0 * 2.0 - 1.0);
                let mut zd = f64::from(zz as f32 / 15.0 * 2.0 - 1.0);
                let d = (xd * xd + yd * yd + zd * zd).sqrt();
                (xd, yd, zd) = (xd / d, yd / d, zd / d);
                let mut power = radius * (0.7 + game.world.random.next_float() * 0.6);
                let (mut xp, mut yp, mut zp) = (center[0], center[1], center[2]);
                while power > 0.0 {
                    let pos = [xp.floor() as i32, yp.floor() as i32, zp.floor() as i32];
                    if pos[1] < min_y
                        || pos[1] >= max_y
                        || !(-30_000_000..30_000_000).contains(&pos[0])
                        || !(-30_000_000..30_000_000).contains(&pos[2])
                    {
                        break;
                    }
                    let state = game.world.block(pos[0], pos[1], pos[2]);
                    let f = game.res.facts().get(state);
                    let fluid = if f.fluid != Fluid::None {
                        100.0f32
                    } else {
                        0.0
                    };
                    let spared = portal_proof && &*f.name == "minecraft:nether_portal";
                    match resists {
                        _ if spared => {}
                        Some((at, resistance)) if at == pos => {
                            power -= (resistance + 0.3) * 0.3;
                        }
                        _ if !game.res.facts().is_air(state) || f.fluid != Fluid::None => {
                            let base = f.explosion_resistance.max(fluid);
                            power -= (blast_resistance(base, None, false) + 0.3) * 0.3;
                        }
                        _ => {}
                    }
                    if power > 0.0 && !spared {
                        set.put(Key(pos), ());
                    }
                    xp += xd * f64::from(0.3f32);
                    yp += yd * f64::from(0.3f32);
                    zp += zd * f64::from(0.3f32);
                    power -= 0.225_000_01;
                }
            }
        }
    }
    set.entries().map(|(k, _)| k.0).collect()
}

#[test]
#[ignore = "daily"]
fn rays_reusing_their_last_block_explode_what_each_step_did() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    let registry = &game.pack.assets.registry;
    let states: Vec<BlockStateId> = [
        "minecraft:stone",
        "minecraft:air",
        "minecraft:water",
        "minecraft:dirt",
        "minecraft:obsidian",
        "minecraft:nether_portal",
        "minecraft:oak_planks",
        "minecraft:glass",
    ]
    .iter()
    .map(|n| registry.default_state(n).unwrap())
    .collect();
    // A jumble of blocks of every resistance around the blast, in the
    // loaded chunk at the origin.
    for x in 0..16 {
        for z in 0..16 {
            for y in 56..74 {
                let i = ((x * 7 + y * 3 + z * 5) as usize) % states.len();
                game.world.set(x, y, z, states[i]).unwrap();
            }
        }
    }
    // The fourth centre's rays reach negative cells, the fifth radius passes the ray grid,
    // and the rest start on cell borders, at the level's height and at the world's edge.
    let middle = [8.3, 64.6, 7.9];
    for (center, radius, resists, portal_proof) in [
        (middle, 4.0, None, false),
        (middle, 6.0, None, true),
        (middle, 4.0, Some(([8, 64, 8], 1200.0)), false),
        ([0.5, 64.0, 0.2], 4.0, None, false),
        (middle, 40.0, None, false),
        ([-3.0, 64.0, -2.0], 4.0, None, false),
        // In air, with a ray exactly on a face or one ulp away.
        ([0.0, 192.0, -0.5], 4.0, None, false),
        ([0.0_f64.next_down(), 192.0, -0.5], 4.0, None, false),
        (
            [29_999_992.999_999_99, 197.5, -29_999_993.0],
            4.0,
            None,
            false,
        ),
        ([8.3, -63.0, 7.9], 4.0, None, false),
        ([8.0, 319.5, 8.0], 4.0, None, false),
        ([29_999_999.0, 64.0, -30_000_000.0], 4.0, None, false),
        ([f64::NAN, 64.0, 8.0], 4.0, None, false),
        // 2^32 + 8.3: its low 32 bits are a cell inside the level.
        ([4_294_967_304.3, 64.0, 8.0], 4.0, None, false),
    ] {
        game.world.random.set_seed(7);
        let expected =
            exploded_positions_stepwise(&mut game, center, radius, resists, portal_proof);
        let expected_state = game.world.random.state();
        game.world.random.set_seed(7);
        let start = ExplosionStart::from(mod_api::__private::built::ExplosionStart {
            dimension: "minecraft:overworld",
            center,
            radius,
            fire: false,
            interaction: mod_api::BlockInteraction::Destroy,
            damage_type: "minecraft:explosion",
            source: None,
            owner: None,
        });
        let mut targets = game.exploded_positions(center, radius, resists, portal_proof, &start);
        targets.order();
        let got = targets.positions;
        // Not the centres with no x or far past the level, which find next to nothing.
        if center[0].abs() < 1.0e9 {
            assert!(expected.len() > 20, "{center:?}: {}", expected.len());
        }
        assert_eq!(got, expected, "radius {radius}, {resists:?}");
        assert_eq!(game.world.random.state(), expected_state, "{center:?}");
    }
}

/// A dangerous wither skull's blast treats a block as at most 0.8 harder to
/// break, but a `#wither_immune` block keeps its own resistance and any
/// other blast is unchanged.
#[test]
fn a_dangerous_wither_skull_caps_block_resistance() {
    assert_eq!(blast_resistance(4.0, Some(0.8), false), 0.8);
    assert_eq!(blast_resistance(0.3, Some(0.8), false), 0.3, "already low");
    assert_eq!(blast_resistance(4.0, Some(0.8), true), 4.0, "wither immune");
    assert_eq!(blast_resistance(4.0, None, false), 4.0, "another blast");
}

/// A dropped item survives a mob's blast untouched while `mobGriefing` is
/// off, and is thrown and hurt as usual by one that destroys blocks or by
/// any blast with the rule back on.
#[test]
fn items_ignore_a_blast_that_keeps_blocks_with_griefing_off() {
    assert!(items_ignore_explosion(false, BlockInteraction::Keep));
    assert!(!items_ignore_explosion(false, BlockInteraction::Destroy));
    assert!(!items_ignore_explosion(
        false,
        BlockInteraction::DestroyWithDecay
    ));
    assert!(!items_ignore_explosion(true, BlockInteraction::Keep));
}

#[test]
fn the_squared_reach_passes_over_what_the_root_and_division_do() {
    for diameter in [
        8.0,
        2.0e-5,
        6.0,
        0.3,
        12.000000476837158,
        1.0e3,
        f64::INFINITY,
    ] {
        let reach = super::squared_reach(diameter);
        let mut d2 = diameter * diameter;
        for _ in 0..4 {
            d2 = d2.next_down();
        }
        for _ in 0..12 {
            assert_eq!(d2 > reach, d2.sqrt() / diameter > 1.0, "{diameter} {d2}");
            d2 = d2.next_up();
        }
    }
    for d2 in [0.0, f64::INFINITY, f64::NAN] {
        assert_eq!(d2 > super::squared_reach(8.0), d2.sqrt() / 8.0 > 1.0);
    }
    assert!(super::squared_reach(f64::NAN).is_nan());
}

#[test]
fn blasts_reach_entities_within_their_diameter() {
    // A TNT blast: radius 4, so the entity pass reaches 8 blocks out.
    let center = [0.5, 64.0, 0.5];
    assert!(blast_reaches(center, 8.0, [8.5, 64.0, 0.5]));
    assert!(blast_reaches(center, 8.0, [-3.5, 68.0, 4.5]));
    assert!(!blast_reaches(center, 8.0, [8.6, 64.0, 0.5]));
}

/// A zombie's type with only what a hurt and a push read.
fn zombie_type() -> std::sync::Arc<horizon_client::mobs::MobType> {
    use horizon_client::mobs::{Anim, Brain, MobType, Part, Species};
    std::sync::Arc::new(MobType {
        shadow: None,
        id: "minecraft:zombie".into(),
        species: Species::Zombie,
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
        model: std::sync::Arc::new(Part {
            name: "root".into(),
            pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons: Vec::new(),
            children: Vec::new(),
        }),
        layers: Default::default(),
        texture: String::new(),
        brain: Brain::Passive,
        anim: Anim::Humanoid { zombie_arms: true },
        sounds: ["", "", ""],
        sound_overrides: Default::default(),
        food: Default::default(),
        tempt: Default::default(),
        passenger_attachments: Vec::new(),
    })
}

#[test]
fn a_mob_that_refuses_the_hit_is_still_pushed() {
    let mut test_level = horizon_client::health::TestLevel::new(0);
    // Vanilla's `#wither_friends` (`#undead`), for the wither below.
    let mut items = horizon_client::items::Items::for_tests(Default::default());
    std::sync::Arc::make_mut(&mut items.entity_type_tags).insert(
        "minecraft:wither_friends".into(),
        ["minecraft:skeleton".to_owned()].into(),
    );
    let level = &mut test_level.level_with(&items);
    use horizon_client::mobs::{Damage, DamageKind, Mob, Species};
    let hit = (10.0, Damage::of(DamageKind::Explosion));
    let push = Vec3::new(0.5, 0.25, -0.5);
    let mob = |id, species| {
        let mut kind = (*zombie_type()).clone();
        kind.species = species;
        Mob::new(id, std::sync::Arc::new(kind), Vec3::ZERO, 0.0)
    };
    let pushed = |m: &Mob| {
        assert_eq!(m.velocity, Vec3::new(0.5, 0.25, -0.5));
        assert!(m.needs_sync);
    };
    // An ordinary mob is hurt and pushed.
    let mut m = mob(1, Species::Zombie);
    let health = m.health;
    hurt_mob(level, &mut m, true, None, hit);
    m.push_from_explosion(push);
    assert!(m.health < health);
    pushed(&m);
    // An invulnerable one refuses the hit, and is pushed all the same.
    let mut m = mob(2, Species::Zombie);
    m.invulnerable_flag = true;
    let health = m.health;
    hurt_mob(level, &mut m, true, None, hit);
    m.push_from_explosion(push);
    assert_eq!(m.health, health);
    pushed(&m);
    // A team mate of the exploding mob is not hurt, but pushed.
    let mut m = mob(3, Species::Zombie);
    let health = m.health;
    hurt_mob(level, &mut m, false, None, hit);
    m.push_from_explosion(push);
    assert_eq!(m.health, health);
    pushed(&m);
    // A wither shrugs off a blast an undead caused, and is pushed.
    let mut m = mob(4, Species::Wither);
    let health = m.health;
    hurt_mob(level, &mut m, true, Some(Species::Skeleton), hit);
    m.push_from_explosion(push);
    assert_eq!(m.health, health);
    pushed(&m);
}

#[test]
fn a_non_finite_explosion_push_is_rejected_whole_but_damage_still_lands() {
    let start = Vec3::new(1.0, 2.0, 3.0);
    let good = Vec3::new(0.5, 0.25, -0.5);
    // The gate the local player's velocity and packet knockback share:
    // only an accepted push is applied and reported.
    assert_eq!(
        finite_velocity_add(start, good),
        Some(Vec3::new(1.5, 2.25, 2.5))
    );
    for push in [
        Vec3::new(f64::NAN, 0.25, -0.5),
        Vec3::new(0.5, f64::INFINITY, -0.5),
        Vec3::new(0.5, 0.25, f64::NEG_INFINITY),
    ] {
        assert_eq!(finite_velocity_add(start, push), None, "push {push:?}");
    }
    // Finite + finite overflowing to infinity is rejected whole too.
    assert_eq!(
        finite_velocity_add(
            Vec3::new(f64::MAX, 2.0, 3.0),
            Vec3::new(f64::MAX, 0.25, -0.5)
        ),
        None
    );
    // An already non-finite current velocity stays as it is: no finite
    // push sums back to a finite velocity.
    for current in [
        Vec3::new(f64::NAN, 2.0, 3.0),
        Vec3::new(1.0, f64::INFINITY, 3.0),
        Vec3::new(1.0, 2.0, f64::NEG_INFINITY),
    ] {
        assert_eq!(
            finite_velocity_add(current, good),
            None,
            "current {current:?}"
        );
    }

    let mut test_level = horizon_client::health::TestLevel::new(0);
    let items = horizon_client::items::Items::for_tests(Default::default());
    let level = &mut test_level.level_with(&items);
    use horizon_client::mobs::{Damage, DamageKind, Mob};
    let hit = (10.0, Damage::of(DamageKind::Explosion));
    let mob = |velocity| {
        let kind = (*zombie_type()).clone();
        let mut m = Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
        m.velocity = velocity;
        m
    };
    // A rejected push: velocity and sync flag stand, damage lands.
    for (velocity, push) in [
        (start, Vec3::new(f64::NAN, 0.25, -0.5)),
        (start, Vec3::new(0.5, f64::INFINITY, -0.5)),
        (start, Vec3::new(0.5, 0.25, f64::NEG_INFINITY)),
        (
            Vec3::new(f64::MAX, 2.0, 3.0),
            Vec3::new(f64::MAX, 0.25, -0.5),
        ),
        // Already non-finite: the push changes nothing.
        (Vec3::new(f64::NAN, 2.0, 3.0), good),
        (Vec3::new(1.0, f64::INFINITY, 3.0), good),
    ] {
        let mut m = mob(velocity);
        let health = m.health;
        hurt_mob(level, &mut m, true, None, hit);
        assert!(m.health < health, "push {push:?}: blast damage still lands");
        let sync = m.needs_sync;
        m.push_from_explosion(push);
        assert_eq!(m.velocity, velocity, "push {push:?} rejected whole");
        assert_eq!(m.needs_sync, sync, "push {push:?} marks no sync");
    }
    // A normal finite push still applies.
    let mut m = mob(start);
    let health = m.health;
    hurt_mob(level, &mut m, true, None, hit);
    assert!(m.health < health);
    m.push_from_explosion(good);
    assert_eq!(m.velocity, Vec3::new(1.5, 2.25, 2.5));
    assert!(m.needs_sync);

    // A projectile's own override rejects the same pushes whole, and
    // applies a finite one.
    use horizon_client::projectiles::{Projectile, ProjectileKind};
    let mut p = Projectile::new(ProjectileKind::Snowball, Vec3::ZERO, None);
    p.velocity = start;
    p.push_from_explosion(Vec3::new(0.5, f64::INFINITY, -0.5));
    assert_eq!(p.velocity, start, "projectile push rejected whole");
    assert!(!p.needs_sync);
    p.push_from_explosion(Vec3::new(f64::NAN, 0.25, -0.5));
    assert_eq!(p.velocity, start, "projectile push rejected whole");
    assert!(!p.needs_sync);
    p.push_from_explosion(good);
    assert_eq!(p.velocity, Vec3::new(1.5, 2.25, 2.5));
    assert!(p.needs_sync);
}

#[test]
fn mob_griefing_off_spares_decorations_from_kept_and_mob_blasts() {
    use BlockInteraction::{Destroy, DestroyWithDecay, Keep};
    // mobGriefing on: every blast breaks them, a creeper's included.
    assert!(!blast_spares_decorations(
        true,
        DestroyWithDecay,
        false,
        false
    ));
    assert!(!blast_spares_decorations(true, Keep, false, false));
    // Off: TNT still breaks them (ExplosionInteraction.TNT destroys blocks).
    assert!(!blast_spares_decorations(false, Destroy, false, false));
    assert!(!blast_spares_decorations(
        false,
        DestroyWithDecay,
        false,
        false
    ));
    // Off: a blast that keeps blocks, or one a refused mob causes, does not.
    assert!(blast_spares_decorations(false, Keep, false, false));
    assert!(blast_spares_decorations(false, Destroy, true, false));
    // A source in water spares them whatever the rules (`BlockAttachedEntity.ignoreExplosion`).
    assert!(blast_spares_decorations(
        true,
        DestroyWithDecay,
        false,
        true
    ));
    assert!(blast_spares_decorations(true, Destroy, true, true));
}

/// The type a blast hurts with and the attacker its death message names
/// come from one cause (`DamageSources.explosion`): `player_explosion`
/// "blown up by" that mob, or `explosion` with no one when it has none.
fn blast_hurt(
    owner: Option<u32>,
    exploding: Option<u32>,
    live: &[(u32, Text)],
    exploded: &[(u32, Text)],
) -> (&'static str, Option<(u32, Text)>) {
    let find = |id| live.iter().find(|(m, _)| *m == id).map(|(_, n)| n.clone());
    let cause = blast_cause(owner, exploding, find, exploded);
    let kind = horizon_client::mobs::DamageKind::Explosion;
    (
        super::super::creatures::damage_type(kind, cause.is_some()),
        cause,
    )
}

#[test]
fn a_caused_blast_names_its_cause_under_player_explosion() {
    let creeper = Text::translate("entity.minecraft.creeper", &[]);
    let ghast = Text::translate("entity.minecraft.ghast", &[]);
    // A creeper's blast: it left the mob list, its event named it.
    assert_eq!(
        blast_hurt(None, Some(7), &[], &[(7, creeper.clone())]),
        ("minecraft:player_explosion", Some((7, creeper)))
    );
    // A ghast's fireball: its owner is still in the level.
    assert_eq!(
        blast_hurt(Some(3), None, &[(3, ghast.clone())], &[]),
        ("minecraft:player_explosion", Some((3, ghast.clone())))
    );
    // The ghast was removed before its fireball landed: no owner.
    assert_eq!(
        blast_hurt(Some(3), None, &[], &[]),
        ("minecraft:explosion", None)
    );
    // Nothing caused it.
    assert_eq!(
        blast_hurt(None, None, &[], &[]),
        ("minecraft:explosion", None)
    );
    // A projectile's owner wins over the exploding mob, and a removed
    // owner gives no cause even when a mob is exploding.
    let zombie = Text::translate("entity.minecraft.zombie", &[]);
    let live = [(3, ghast.clone()), (5, zombie.clone())];
    assert_eq!(
        blast_hurt(Some(3), Some(5), &live, &[]),
        ("minecraft:player_explosion", Some((3, ghast)))
    );
    assert_eq!(
        blast_hurt(Some(4), Some(5), &live, &[]),
        ("minecraft:explosion", None)
    );
    // A mob still in the level is named as it is now, before its name
    // in the exploded list.
    let named = Text::literal("Bob".to_owned());
    assert_eq!(
        blast_hurt(None, Some(5), &live, &[(5, named)]),
        ("minecraft:player_explosion", Some((5, zombie)))
    );
}

#[test]
fn block_pos_hash_matches_vec3i() {
    // Vec3i.hashCode: (y + z * 31) * 31 + x
    assert_eq!(Key([1, 2, 3]).java_hash(), (2 + 3 * 31) * 31 + 1);
    assert_eq!(Key([-5, 64, -7]).java_hash(), (64 - 7 * 31) * 31 - 5);
    assert_eq!(
        Key([0, 1, 0]).comparable_compare(&Key([5, 0, 9])),
        Some(Ordering::Greater)
    );
    assert_eq!(
        Key([1, 0, 2]).comparable_compare(&Key([0, 0, 3])),
        Some(Ordering::Less)
    );
}

#[test]
fn drops_merge_up_to_sixteen() {
    let stack = |item: &str| ItemStack::new(item, 1);
    let max = |s: &ItemStack| {
        if &*s.item == "minecraft:diamond_sword" {
            1
        } else {
            64
        }
    };
    let mut stacks = Vec::new();
    for _ in 0..20 {
        add_or_append_stack(
            &mut stacks,
            stack("minecraft:dirt"),
            [0, 0, 0],
            &max,
            |_, _| {},
        );
    }
    add_or_append_stack(
        &mut stacks,
        stack("minecraft:stone"),
        [1, 0, 0],
        &max,
        |_, _| {},
    );
    let counts: Vec<u32> = stacks.iter().map(|(_, s)| s.count).collect();
    assert_eq!(counts, vec![16, 4, 1]);
}

/// A loot roll's 12 stones with a `max_stack_size` of 5, split 5/5/2,
/// stay so; plain stones still merge up to 16.
#[test]
fn drops_merge_within_their_own_max_stack_size() {
    let items = horizon_client::items::Items::empty();
    let stone = |count, size: Option<i32>| {
        let mut stack = ItemStack::new("minecraft:stone", count);
        if let Some(n) = size {
            let data = stack.data_mut();
            data.set_other(
                "minecraft:max_stack_size",
                Some(horizon_core::nbt::Tag::Int(n)),
            );
        }
        stack
    };
    let max = |s: &ItemStack| drop_max_stack(&items, s);
    let mut stacks = Vec::new();
    for count in [5, 5, 2] {
        add_or_append_stack(
            &mut stacks,
            stone(count, Some(5)),
            [0, 0, 0],
            &max,
            |_, _| {},
        );
    }
    for _ in 0..20 {
        add_or_append_stack(&mut stacks, stone(1, None), [0, 0, 0], &max, |_, _| {});
    }
    let counts: Vec<u32> = stacks.iter().map(|(_, s)| s.count).collect();
    assert_eq!(counts, vec![5, 5, 2, 16, 4]);
}

#[test]
fn unstackable_drops_stay_separate() {
    let sword = ItemStack::new("minecraft:diamond_sword", 1);
    let max = |_: &ItemStack| 1;
    let mut stacks = Vec::new();
    add_or_append_stack(&mut stacks, sword.clone(), [0, 0, 0], &max, |_, _| {});
    add_or_append_stack(&mut stacks, sword, [0, 0, 0], &max, |_, _| {});
    let counts: Vec<u32> = stacks.iter().map(|(_, s)| s.count).collect();
    assert_eq!(counts, vec![1, 1]);
}

#[test]
fn drops_with_different_damage_stay_separate() {
    let pick = |damage| ItemStack {
        stack_id: horizon_core::provenance::StackId::NONE,
        item: "minecraft:iron_pickaxe".into(),
        count: 1,
        damage,
        extra: None,
    };
    let max = |_: &ItemStack| 64;
    let mut stacks = Vec::new();
    add_or_append_stack(&mut stacks, pick(0), [0, 0, 0], &max, |_, _| {});
    add_or_append_stack(&mut stacks, pick(5), [0, 0, 0], &max, |_, _| {});
    assert_eq!(stacks.len(), 2);
}

/// A blast and a burst of wind cast their rays at, and push from the eyes of,
/// the mob as it stands: a baby's and a size-4 slime's own box and eye
/// height, not the adult kind's (`Entity.getBoundingBox`, `getEyeHeight`).
#[test]
fn a_scaled_mob_is_blasted_by_its_own_box_and_eye_height() {
    use crate::game::entity::Entity;
    use horizon_client::mobs::{Mob, Species};
    let mob = |species| {
        let mut kind = (*zombie_type()).clone();
        kind.species = species;
        Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0)
    };
    let adult = mob(Species::Zombie);
    assert_eq!(adult.explosion_box(), adult.bounds());
    let mut baby = mob(Species::Zombie);
    baby.extra.age = -24000;
    let mut slime = mob(Species::Slime);
    slime.extra.size = 4;
    for m in [&baby, &slime] {
        let b = Entity::explosion_box(m);
        assert_eq!(b, m.bounds());
        assert_eq!(Entity::explosion_eye_height(m), m.eye_height());
        assert_ne!(
            f64::from(m.height()),
            f64::from(adult.height()),
            "the case must scale the box"
        );
        assert_eq!(
            b.max_position().y - b.min_position().y,
            f64::from(m.height())
        );
    }
}

/// A listener supplies the blast's block positions: the ray walk is skipped
/// and only the given positions are hit.
#[test]
#[ignore = "daily"]
fn a_listener_supplies_the_explosion_positions() {
    use crate::game::native_entity_refs::tests::with_game;
    struct Positions {
        seen: std::sync::Arc<std::sync::Mutex<Option<(String, [f64; 3], f32)>>>,
    }
    let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Positions {
        fn explosion_positions(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::ExplosionPositionsEvent<'_>,
        ) -> mod_api::Flow {
            *self.seen.lock().unwrap() = Some((
                event.explosion.dimension.to_string(),
                event.explosion.center,
                event.explosion.radius,
            ));
            event.blocks.clear();
            // [2, 64, 1] is out of reach of the rays: only the listener can hit it.
            event.blocks.push([2, 64, 1]);
            mod_api::Flow::Cancel
        }
    }
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "positions",
        Box::new(Positions {
            seen: std::sync::Arc::clone(&seen),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            for pos in [[1, 64, 1], [2, 64, 1]] {
                game.world.set(pos[0], pos[1], pos[2], stone).unwrap();
            }
            game.explode(None, [1.5, 64.5, 1.5], 3.0, ExplosionSource::default())
                .unwrap();
            assert_eq!(
                *seen.lock().unwrap(),
                Some(("minecraft:overworld".to_string(), [1.5, 64.5, 1.5], 3.0)),
                "the listener receives the ExplosionStart context"
            );
            assert_eq!(
                game.world.block(2, 64, 1),
                game.world.air,
                "the listener's position is hit"
            );
            assert_eq!(
                game.world.block(1, 64, 1),
                stone,
                "only the given position is hit"
            );
        });
    });
}
