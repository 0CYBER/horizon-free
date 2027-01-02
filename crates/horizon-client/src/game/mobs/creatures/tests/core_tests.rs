use super::mob_effect_instance;
use super::thrown_item_axes;
use super::thrown_item_quad;
use super::{ProjectileKind, is_item_billboard};
use horizon_client::camera::CameraType;
use horizon_client::{mobs::Mob, save::uuid_text};

#[test]
#[ignore = "daily"]
fn mob_geometry_renders_live_projectiles_when_mobs_is_empty() {
    use horizon_client::projectiles::Projectile;
    use horizon_core::geometry::Vec3;

    super::super::native_entity_refs::tests::with_client_game(|game| {
        assert!(game.mobs.is_empty());
        game.rendered_mobs.set(7);
        let mut projectile =
            Projectile::new(ProjectileKind::Snowball, Vec3::new(0.5, 64.5, 0.5), None);
        projectile.id = 1;
        game.creatures.projectiles.push(projectile);

        let mut out = Vec::new();
        game.joined_geometry(
            glam::DVec3::new(0.5, 64.5, -4.5),
            0.0,
            None,
            &mut out,
            &mut Vec::new(),
        );

        assert_eq!(game.rendered_mobs.get(), 0);
        assert!(
            !out.is_empty(),
            "live projectiles must still produce vertices when self.mobs is empty"
        );
    });
}

#[test]
#[ignore = "daily"]
fn conversion_transfers_tags_and_team() {
    use super::super::commands::Target;
    use horizon_client::mobs::conversion::Params;
    use horizon_core::geometry::Vec3;

    super::super::native_entity_refs::tests::with_game(|game| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:villager")
            .unwrap()
            .clone();
        let from = Mob::new(100, kind, Vec3::ZERO, 0.0);
        game.mobs.push(from.clone());
        game.next_entity = 100;
        game.set_entity_tags(Target::Mob(100), &["tracked".into()]);
        let old = uuid_text(game.uuid_for(100));
        game.load_scoreboard();
        game.score.board.add_team("test");
        game.score.board.add_to_team(&old, "test");
        let id = game
            .convert_to(
                &from,
                "minecraft:zombie_villager",
                Params {
                    keep_equipment: false,
                    preserve_can_pick_up_loot: true,
                },
                false,
                |_, _| {},
            )
            .unwrap();
        assert_eq!(game.tags_of(Target::Mob(id)), ["tracked"]);
        let new = uuid_text(game.uuid_for(id));
        assert_eq!(game.score.board.players_team(&new).unwrap().name, "test");
        assert!(game.score.board.players_team(&old).is_none());
    });
}

/// Both of `Zombie`'s trackers end in `handleAttributes` on the mob the
/// conversion made, whichever kind converted: a drowned freezing into a
/// zombie gets the spawn rolls of a zombie (`KnockbackResistance`'s
/// `random_spawn_bonus`).
#[test]
#[ignore = "daily"]
fn a_drowned_freezing_into_a_zombie_gets_the_zombie_spawn_rolls() {
    use horizon_client::mobs::conversion::Params;
    use horizon_client::mobs::finalize::{Attr, value};
    use horizon_core::geometry::Vec3;

    super::super::native_entity_refs::tests::with_game(|game| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:drowned")
            .unwrap()
            .clone();
        let from = Mob::new(100, kind, Vec3::ZERO, 0.0);
        game.mobs.push(from.clone());
        game.next_entity = 100;
        let id = game
            .convert_to(
                &from,
                "minecraft:zombie",
                Params {
                    keep_equipment: false,
                    preserve_can_pick_up_loot: true,
                },
                false,
                |_, _| {},
            )
            .unwrap();
        let zombie = game.mobs.iter().find(|m| m.id == id).unwrap();
        assert!(value(zombie, Attr::KnockbackResistance) > 0.0);
    });
}

/// `AbstractCubeMob.remove` + `ConversionType.convertCommon`: a dead
/// cube's split children join the parent's scoreboard team, and the
/// parent leaves it.
#[test]
#[ignore = "daily"]
fn split_cube_children_inherit_the_parents_team() {
    use horizon_core::geometry::Vec3;

    super::super::native_entity_refs::tests::with_game(|game| {
        let kind = game.res.mob_types().get("minecraft:slime").unwrap().clone();
        let mut parent = Mob::new(100, kind, Vec3::ZERO, 0.0);
        horizon_client::mobs::cube::set_size(&mut parent, 4);
        game.mobs.push(parent.clone());
        game.next_entity = 100;
        let old = uuid_text(game.uuid_for(100));
        game.load_scoreboard();
        game.score.board.add_team("test");
        game.score.board.add_to_team(&old, "test");
        game.split_dead_cube(parent);
        let children: Vec<u32> = game
            .mobs
            .iter()
            .filter(|m| m.id != 100)
            .map(|m| m.id)
            .collect();
        assert!(children.len() >= 2, "a size-4 slime splits: {children:?}");
        for id in &children {
            let name = uuid_text(game.uuid_for(*id));
            assert_eq!(
                game.score.board.players_team(&name).unwrap().name,
                "test",
                "split child {id} keeps the parent's team"
            );
        }
        assert!(
            game.score.board.players_team(&old).is_none(),
            "the dead parent leaves the team"
        );
    });
}

/// `ConversionType.convertCommon` for `SPLIT_ON_DEATH`: each small cube keeps the parent's
/// tags and custom data, and a sulfur cube's children also its `from_bucket`.
#[test]
#[ignore = "daily"]
fn split_cube_children_inherit_tags_custom_data_and_from_bucket() {
    use crate::game::commands::Target;
    use horizon_core::{geometry::Vec3, nbt::Tag};

    for kind in ["slime", "magma_cube", "sulfur_cube"] {
        super::super::native_entity_refs::tests::with_game(|game| {
            let kind = format!("minecraft:{kind}");
            let t = game.res.mob_types().get(kind.as_str()).unwrap().clone();
            let sulfur = kind == "minecraft:sulfur_cube";
            let mut parent = Mob::new(100, t, Vec3::ZERO, 0.0);
            if sulfur {
                horizon_client::mobs::sulfur_cube::from_nbt(
                    &mut parent,
                    &Tag::compound([("Size", Tag::Int(1)), ("from_bucket", Tag::Byte(1))]),
                );
            } else {
                horizon_client::mobs::cube::set_size(&mut parent, 2);
            }
            game.mobs.push(parent.clone());
            game.next_entity = 100;
            let data = Tag::compound([("wave", Tag::Int(3))]);
            game.persist
                .raw
                .insert(100, Tag::compound([("data", data.clone())]));
            game.set_entity_tags(Target::Mob(100), &["arena".into()]);
            game.split_dead_cube(parent);
            let children: Vec<u32> = game
                .mobs
                .iter()
                .filter(|m| m.id != 100)
                .map(|m| m.id)
                .collect();
            assert!(children.len() >= 2, "{kind} splits: {children:?}");
            for id in children {
                assert_eq!(game.tags_of(Target::Mob(id)), ["arena"], "{kind}");
                assert_eq!(game.custom_data_of(Target::Mob(id)), Some(data.clone()));
                if sulfur {
                    let child = game.mobs.iter().find(|m| m.id == id).unwrap();
                    let mut saved = Default::default();
                    horizon_client::mobs::sulfur_cube::to_nbt(child, &mut saved);
                    assert_eq!(saved.get(&"from_bucket".into()), Some(&Tag::Byte(1)));
                }
            }
        });
    }
}

/// `EvokerSummonSpellGoal.performSpellCasting`: a summoned vex joins its
/// summoner's scoreboard team (`addPlayerToTeam` when the summoner's
/// team is non-null), and a teamless summoner's vex joins none.
#[test]
#[ignore = "daily"]
fn a_summoned_vex_joins_its_summoners_team() {
    use horizon_client::mobs::{MobEvent, SpawnSetup, Species};
    use horizon_core::geometry::Vec3;

    for teamed in [true, false] {
        super::super::native_entity_refs::tests::with_game(|game| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:evoker")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(100, kind, Vec3::new(0.5, 64.0, 0.5), 0.0));
            game.next_entity = 100;
            game.load_scoreboard();
            if teamed {
                game.score.board.add_team("red");
                let evoker_name = uuid_text(game.uuid_for(100));
                game.score.board.add_to_team(&evoker_name, "red");
            }
            game.handle_mob_events(vec![MobEvent::SpawnKind {
                kind: "minecraft:vex".into(),
                at: [0.5, 65.0, 0.5],
                setup: SpawnSetup {
                    owner_mob: Some(100),
                    home: Some([0, 65, 0]),
                    life: Some(600),
                    ..Default::default()
                },
            }])
            .unwrap();
            let vex = game
                .mobs
                .iter()
                .find(|m| m.species() == Species::Vex)
                .expect("the summon spawned a vex");
            assert_eq!(vex.extra.counter2, 100, "the summoner owns the vex");
            let vex_name = uuid_text(game.uuid_for(vex.id));
            assert_eq!(
                game.score
                    .board
                    .players_team(&vex_name)
                    .map(|t| t.name.as_str()),
                teamed.then_some("red"),
                "a teamed summoner's vex shares its team; a teamless one's has none"
            );
        });
    }
}

#[test]
#[ignore = "daily"]
fn wolf_owner_rejoining_receives_the_kill_statistic() {
    use horizon_client::advancements::{Advancement, Criterion, Rewards, Tree};
    use horizon_client::mobs::{Damage, Who};
    use horizon_core::{geometry::Vec3, position::BlockPos};
    use std::sync::Arc;

    for dedicated in [false, true] {
        super::super::native_guest_turn_tests::with_guests(|game| {
            if dedicated {
                game.options.dedicated = Some(Vec::new());
            }
            let mut tree = Tree::default();
            tree.list.push(Advancement {
                id: "test:catalyst".into(),
                parent: None,
                display: None,
                criteria: vec![Criterion {
                    name: "kill".into(),
                    trigger: "minecraft:kill_mob_near_sculk_catalyst".into(),
                    conditions: serde_json::json!({}).into(),
                }],
                requirements: vec![vec!["kill".into()]],
                rewards: Rewards::default(),
            });
            tree.by_id.insert("test:catalyst".into(), 0);
            tree.by_trigger.insert(
                "minecraft:kill_mob_near_sculk_catalyst".into(),
                vec![(0, 0)],
            );
            game.adv.tree = Arc::new(tree);
            game.adv.loaded = true;
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            let catalyst = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sculk_catalyst")
                .unwrap();
            game.with_level(|b, level, ticks| {
                b.set_block(level, ticks, BlockPos::new(1, 0, 0), catalyst, 2 | 16);
            });
            game.sculk_prepare();
            game.sculk_sync_index();
            assert!(game.world.block_entities.contains_key(&(1, 0, 0)));
            let wolf_type = game.res.mob_types().get("minecraft:wolf").unwrap().clone();
            let pig_type = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mut wolf = Mob::new(100, wolf_type, Vec3::ZERO, 0.0);
            wolf.extra.tame = true;
            wolf.extra.owner = Some(horizon_client::lan::playerdata::uuid_ints(12));
            game.mobs.push(wolf);
            game.mobs.push(Mob::new(101, pig_type, Vec3::ZERO, 0.0));
            {
                let value = false;
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update(0, |guest| guest.placed = value);
            }
            game.resolve_player_responsible(101, Damage::mob(100, [0.0; 3]));
            let credit = *game.last_hurt_by_player.get(&101).unwrap();
            assert!(game.resolve_player_credit(credit).is_none());
            {
                let value = true;
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update(0, |guest| guest.placed = value);
            }
            assert_eq!(game.resolve_player_credit(credit), Some(Some(12)));
            let mut victim = game.mobs[1].clone();
            // The wolf's bite names it as `lastHurtByMob`: the owner takes
            // the kill but not It Spreads (`tryAwardItSpreadsAdvancement`).
            victim.ai.hurt_by(Who::Mob(100), victim.age as i32);
            game.mob_died(&victim);
            let stats = &game.lan.as_ref().unwrap().play.get(&12).unwrap().stats;
            assert_eq!(stats.get("custom", "minecraft:mob_kills"), 1);
            game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                assert!(!guest.advancements.has("test:catalyst", "kill"));
            });
            // The guest's own last hit grants it.
            let mut second = victim.clone();
            second.id = 102;
            second.ai.hurt_by(Who::Player, second.age as i32);
            game.last_hurt_by_player
                .insert(102, super::super::combat::PlayerCredit(12));
            game.as_guest(12, |game| game.mob_died(&second)).unwrap();
            let host = game.lan.as_ref().unwrap();
            assert_eq!(host.play[&12].stats.get("custom", "minecraft:mob_kills"), 2);
            assert!(host.hub.guests[0].advancements.has("test:catalyst", "kill"));
            {
                let value = "minecraft:the_nether".into();
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update(0, |guest| guest.dimension = value);
            }
            let mut third = victim.clone();
            third.id = 103;
            game.resolve_player_responsible(101, Damage::mob(100, [0.0; 3]));
            let credit = game.last_hurt_by_player.remove(&101).unwrap();
            game.last_hurt_by_player.insert(103, credit);
            game.mob_died(&third);
            let host = game.lan.as_ref().unwrap();
            assert_eq!(host.play[&12].stats.get("custom", "minecraft:mob_kills"), 3);
            game.mobs[0].extra.owner = None;
            game.resolve_player_responsible(101, Damage::mob(100, [0.0; 3]));
            assert!(!game.last_hurt_by_player.contains_key(&101));
        });
    }
}

#[test]
#[ignore = "daily"]
fn dead_mob_keeps_player_kill_credit_until_memory_expires_or_body_leaves() {
    use horizon_client::mobs::Damage;
    use horizon_client::motion::PlayerMotion;
    use horizon_core::geometry::Vec3;
    use std::sync::Arc;

    super::super::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.player.as_mut().unwrap().entity_id = 20;
        crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);

        let pig_type = game.res.mob_types().get("minecraft:pig").unwrap().clone();

        // Case 1: hurt by a player, then killed by a non-player source.
        // Credit remains after death until the hurt-by-player timer expires.
        let mut expiring = Mob::new(100, pig_type.clone(), Vec3::ZERO, 0.0);
        expiring.no_gravity = true;
        expiring.on_ground = true;
        expiring.ai.last_hurt_by_player = 5;
        expiring.health = 0.0;
        expiring.last_damage = Some((Damage::fall(), 0));
        game.mobs.push(expiring);
        // `setLastHurtByPlayer(player, 100)`: this hit's memory has five ticks left.
        game.remember_mob_player_credit(100);
        game.mobs.last_mut().unwrap().ai.last_hurt_by_player = 5;

        let living_expiring = game.living(game.entity(100).unwrap()).unwrap();
        game.tick_creature_entities().unwrap();
        assert!(game.died.contains(&100));
        assert_eq!(
            living_expiring.kill_credit(game).map(|e| e.id()),
            Some(20),
            "dead mob keeps player kill credit after mob_died"
        );

        for _ in 0..4 {
            game.tick_creature_entities().unwrap();
        }
        assert!(
            game.mobs.iter().any(|m| m.id == 100),
            "body is still present before 20 death ticks"
        );
        assert_eq!(
            living_expiring.kill_credit(game),
            None,
            "credit clears once hurt-by-player memory expires"
        );
        assert!(!game.last_hurt_by_player.contains_key(&100));

        // Case 2: dead body leaves the world before its 100-tick memory expires.
        let mut departing = Mob::new(101, pig_type, Vec3::ZERO, 0.0);
        departing.no_gravity = true;
        departing.on_ground = true;
        departing.ai.last_hurt_by_player = 100;
        departing.health = 0.0;
        departing.last_damage = Some((Damage::fall(), 0));
        game.mobs.push(departing);
        game.remember_mob_player_credit(101);

        let living_departing = game.living(game.entity(101).unwrap()).unwrap();
        game.tick_creature_entities().unwrap();
        assert_eq!(living_departing.kill_credit(game).map(|e| e.id()), Some(20));

        for _ in 0..20 {
            game.tick_creature_entities().unwrap();
        }
        assert!(
            !game.mobs.iter().any(|m| m.id == 101),
            "dead body is removed after 20 ticks"
        );
        assert!(
            !game.last_hurt_by_player.contains_key(&101),
            "departed body drops its player kill credit"
        );

        // Case 3: forced removal / dimension travel drops the entry too.
        game.remember_mob_player_credit(102);
        game.forget_entity(102);
        assert!(!game.last_hurt_by_player.contains_key(&102));

        game.remember_mob_player_credit(103);
        game.detach_entity(103);
        assert!(!game.last_hurt_by_player.contains_key(&103));
    });
}

/// The component-wise lowest and highest corner of the quad.
fn bounds(corners: &[glam::Vec3; 4]) -> (glam::Vec3, glam::Vec3) {
    (
        corners.iter().copied().reduce(glam::Vec3::min).unwrap(),
        corners.iter().copied().reduce(glam::Vec3::max).unwrap(),
    )
}

#[test]
#[ignore = "daily"]
fn ender_pearl_clears_impulse_before_next_fall() {
    use super::{Hit, Projectile, Vec3, Who};
    use horizon_client::motion::{MotionWorld, PlayerMotion};

    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    let mut player = PlayerMotion::new(game.motion, Vec3::new(0.0, 64.0, 0.0)).unwrap();
    player
        .impulse
        .set_ignore_fall_damage(true, Some(player.position));
    player.fall_distance = 4.0;
    game.player = Some(player);
    let destination = Vec3::new(0.0, 80.0, 0.0);
    let mut pearl = Projectile::new(ProjectileKind::EnderPearl, destination, Some(Who::Player));
    pearl.previous = destination;
    game.projectile_hit(
        &pearl,
        Hit::Block {
            pos: [0, 80, 0],
            at: destination,
            face: [0; 3],
        },
    )
    .unwrap();
    let player = game.player.as_mut().unwrap();
    assert_eq!(player.position, destination);
    assert_eq!(player.fall_distance, 0.0);
    let damaged = MotionWorld {
        entities: &[],
        player,
        scene: &mut game.world,
        assets: &game.pack.assets,
        collision_binding: game.collision,
        resources: game.motion,
        health: &game.health_resources,
        tag_items: Some(game.res.items()),
        loop_context: &game.loop_context,
        damage_hooks: &horizon_client::health::DamageHooks::NONE,
        block_registries: Some(&game.ui.registries),
    }
    .cause_mount_fall(10.0, 1.0, horizon_world::block_landing::LandingDamage::Fall)
    .unwrap();
    assert!(
        damaged,
        "a ten-block fall after the teleport must cause damage"
    );
}

#[test]
fn nautilus_breath_lands_in_creative_as_ambient() {
    // AbstractNautilus.applyEffects: MobEffectInstance(BREATH_OF_THE_NAUTILUS,
    // 60, 0, ambient true, visible true, showIcon true), no game-mode gate.
    let e = mob_effect_instance("minecraft:breath_of_the_nautilus", 60, 0, true, true)
        .expect("applies to a creative player");
    assert_eq!(
        (e.id, e.duration, e.amplifier),
        ("breath_of_the_nautilus", 60, 0)
    );
    assert!(e.ambient && e.visible);
    // Survival gets the same ambient instance.
    let e = mob_effect_instance("minecraft:breath_of_the_nautilus", 60, 0, true, false).unwrap();
    assert!(e.ambient);
}

#[test]
fn other_mob_effects_stay_blocked_in_creative() {
    assert!(mob_effect_instance("minecraft:poison", 140, 0, false, true).is_none());
    let e = mob_effect_instance("minecraft:poison", 140, 0, false, false).unwrap();
    assert!(!e.ambient);
}

#[test]
fn thrown_item_billboard_lifts_by_the_generated_ground_transform() {
    // The kinds vanilla draws with `ThrownItemRenderer` as a billboard: the
    // only lifted ones. A fireball hands `getItem` to the item renderer
    // instead, which carries the ground transform itself.
    assert!(is_item_billboard(&ProjectileKind::Snowball));
    assert!(is_item_billboard(&ProjectileKind::Egg));
    assert!(is_item_billboard(&ProjectileKind::EnderPearl));
    assert!(!is_item_billboard(&ProjectileKind::SmallFireball));
    let large = ProjectileKind::LargeFireball { power: 1 };
    assert!(!is_item_billboard(&large));
    // A projectile at y = 100 with right = +X, up = +Y: the sprite sits
    // 0.125 blocks above the entity (2 of `item/generated`'s 16 units) and
    // stays 0.5 blocks wide, so the quad's y runs 99.875 .. 100.375.
    let at = glam::Vec3::Y * 100.0;
    let (right, up) = (glam::Vec3::X, glam::Vec3::Y);
    let lifted = is_item_billboard(&ProjectileKind::Snowball);
    let (lo, hi) = bounds(&thrown_item_quad(at, right, up, 1.0, lifted));
    assert_eq!((lo.y, hi.y), (99.875, 100.375));
    assert_eq!((lo.x, hi.x), (-0.25, 0.25));
    // Llama spit shares the quad here but is a model in vanilla
    // (`LlamaSpitRenderer`): no lift at all.
    let lifted = is_item_billboard(&ProjectileKind::LlamaSpit);
    assert!(!lifted);
    let (lo, hi) = bounds(&thrown_item_quad(at, right, up, 1.0, lifted));
    assert_eq!((lo.y, hi.y), (99.75, 100.25));
    // The rise follows the billboard's own up axis, not world up.
    let (right, up) = (glam::Vec3::Z, glam::Vec3::X);
    let lifted = is_item_billboard(&ProjectileKind::Egg);
    let (lo, hi) = bounds(&thrown_item_quad(at, right, up, 1.0, lifted));
    assert_eq!((lo.x, hi.x), (-0.125, 0.375));
    assert_eq!((lo.y, hi.y), (100.0, 100.0));
}

/// `EntityRenderers` registers an ice ball as a snowball's `ThrownItemRenderer`,
/// so `item/generated`'s ground transform lifts it 0.125 blocks too.
#[test]
fn a_flying_ice_ball_is_drawn_as_high_as_a_snowball() {
    let lifted = is_item_billboard(&ProjectileKind::IceBall);
    assert!(lifted, "an ice ball takes the thrown item billboard's lift");
    let at = glam::Vec3::Y * 100.0;
    let (lo, hi) = bounds(&thrown_item_quad(
        at,
        glam::Vec3::X,
        glam::Vec3::Y,
        1.0,
        lifted,
    ));
    assert_eq!((lo.y, hi.y), (99.875, 100.375));
}

#[test]
fn thrown_item_billboard_does_not_flip_at_straight_up_or_down() {
    for yaw in [0.0f32, 37.5, 90.0, 180.0, -135.0] {
        for (edge, near) in [(-90.0f32, -89.9f32), (90.0, 89.9)] {
            let (right_edge, up_edge) = thrown_item_axes(CameraType::FirstPerson, yaw, edge);
            let (right_near, up_near) = thrown_item_axes(CameraType::FirstPerson, yaw, near);
            assert!(
                right_edge.dot(right_near) > 0.99 && up_edge.dot(up_near) > 0.99,
                "yaw {yaw}, pitch {edge}: {right_edge}/{up_edge} vs {right_near}/{up_near} at {near}"
            );
        }
    }
}

#[test]
fn thrown_item_billboard_faces_the_front_camera() {
    // Camera.setup turns the front camera round (yaw + 180, -pitch): its
    // right is the player's left.
    let (right, up) = thrown_item_axes(CameraType::FirstPerson, 0.0, 0.0);
    assert!(right.abs_diff_eq(glam::Vec3::NEG_X, 1e-5), "{right}");
    assert!(up.abs_diff_eq(glam::Vec3::Y, 1e-5), "{up}");
    let (right, up) = thrown_item_axes(CameraType::ThirdPersonFront, 0.0, 0.0);
    assert!(right.abs_diff_eq(glam::Vec3::X, 1e-5), "{right}");
    assert!(up.abs_diff_eq(glam::Vec3::Y, 1e-5), "{up}");
    let (right, _) = thrown_item_axes(CameraType::ThirdPersonBack, 0.0, 0.0);
    assert!(right.abs_diff_eq(glam::Vec3::NEG_X, 1e-5), "{right}");
}
