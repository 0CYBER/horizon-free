use super::super::sculk::darkness_blend_added;
use super::*;
use horizon_client::{motion::PlayerMotion, screen_effects::nausea_blend_added};
#[test]
#[ignore = "daily"]
fn lifecycle_cloud_commands_and_parked_owners() {
    super::super::entity::taken_pass_tests::LifecycleFixture {
        seed: |game, entries| {
            game.breath_clouds.clear();
            for &(id, at) in entries {
                game.spawn_creeper_cloud(at, Vec::new(), Vec::new(), Vec::new(), 0);
                let i = game.breath_clouds.len() - 1;
                let mut cloud = game.breath_clouds.remove(i);
                cloud.id = id;
                game.breath_clouds.push(cloud);
            }
        },
        ids: |game| game.breath_clouds.iter().map(|c| c.id).collect(),
        target: super::super::commands::Target::Cloud,
        unloads_with_chunk: true,
        remote: None,
    }
    .run();
}

#[test]
#[ignore = "daily"]
fn taken_breath_tick_keeps_both_spawns_before_survivors() {
    cloud_spawns_during_pass(false);
}

#[test]
#[ignore = "daily"]
fn taken_potion_tick_keeps_both_spawns_before_survivors() {
    cloud_spawns_during_pass(true);
}

fn cloud_spawns_during_pass(potion_pass: bool) {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.breath_clouds.clear();
        for _ in 0..2 {
            game.spawn_creeper_cloud([0.0, 80.0, 0.0], Vec::new(), Vec::new(), Vec::new(), 0);
        }
        if !potion_pass {
            game.breath_clouds.for_each_mut(|c| c.potion = None);
        }
        let first = game.breath_clouds[0].id;
        let second = game.breath_clouds[1].id;
        let next = game.next_entity;
        super::super::entity::taken_pass_tests::with_spawn(
            |game| {
                assert!(game.breath_clouds.is_empty());
                for _ in 0..2 {
                    game.spawn_creeper_cloud(
                        [0.0, 80.0, 0.0],
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        0,
                    );
                }
            },
            || {
                if potion_pass {
                    game.tick_potion_clouds();
                } else {
                    game.begin_ordered_ticks();
                    game.tick_breath();
                }
            },
        );
        assert_eq!(
            game.breath_clouds
                .iter()
                .map(|c| (c.id, c.age))
                .collect::<Vec<_>>(),
            [(next + 1, 0), (next + 2, 0), (first, 1), (second, 1)]
        );
    });
}

/// `ThrowableProjectile.handleFirstTickBubbleColumn` on the bespoke
/// thrown-potion tick: a potion spawned inside an up column (more column
/// above it, so not the surface) gains its 0.06 before the first
/// gravity step, and rises where an unpushed potion would fall.
#[test]
#[ignore = "daily"]
fn a_thrown_potion_first_tick_is_pushed_by_its_bubble_column() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let registry = &game.pack.assets.registry.clone();
        let mut lift = registry
            .state(registry.default_state("minecraft:bubble_column").unwrap())
            .unwrap()
            .clone();
        lift.properties.insert("drag".into(), "false".into());
        let lift = registry.resolve(&lift).unwrap();
        for y in 64..=66 {
            game.world.set(1, y, 1, lift).unwrap();
        }
        let at = Vec3::new(1.5, 64.5, 1.5);
        game.potions
            .add_remote_thrown(77, "minecraft:splash_potion", at, Vec3::ZERO);
        game.tick_thrown_potions();
        let thrown = game.potions.thrown_entities();
        assert_eq!(thrown.len(), 1, "still flying: {thrown:?}");
        let risen = thrown[0].1.y - at.y;
        assert!(
            (0.005..0.02).contains(&risen),
            "the column's first-tick push lifts it {risen}, gravity alone would sink it"
        );
        // The push is first-tick only. Take the column away so the
        // next tick falls under gravity alone, without pinning the
        // after-move column sweep this path does not run.
        let air = registry.default_state("minecraft:air").unwrap();
        for y in 64..=66 {
            game.world.set(1, y, 1, air).unwrap();
        }
        game.tick_thrown_potions();
        let fallen = game.potions.thrown_entities()[0].1.y;
        assert!(fallen < thrown[0].1.y, "no second push: {fallen}");
    });
}

/// A loaded cloud keeps `Fire` as given until its first tick, which clears
/// a positive value only (`Entity.baseTick` of a fire-immune entity).
#[test]
#[ignore = "daily"]
fn a_cloud_clears_a_positive_fire_on_its_tick_and_keeps_a_negative_one() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.breath_clouds.clear();
        for _ in 0..2 {
            game.spawn_creeper_cloud([0.0, 80.0, 0.0], Vec::new(), Vec::new(), Vec::new(), 0);
        }
        let burning = game.breath_clouds[0].id;
        let frozen_fire = game.breath_clouds[1].id;
        for (id, snbt) in [(burning, "{Fire:300s}"), (frozen_fire, "{Fire:-5s}")] {
            let (tag, _) = horizon_core::nbt::parse_snbt(snbt).unwrap();
            game.persist.raw.insert(id, tag);
        }
        let fire = |game: &crate::game::Game<'_>, id| {
            horizon_client::save::number(game.persist.raw[&id].get("Fire"))
        };
        assert_eq!(fire(game, burning), Some(300));
        game.tick_potion_clouds();
        assert_eq!(fire(game, burning), Some(0));
        assert_eq!(fire(game, frozen_fire), Some(-5));
    });
}

/// A loaded cloud's owner is an `EntityReference`: its UUID resolves to
/// the live thrower in place (here a mob), so the cloud's instant damage
/// keeps its kill credit after a reload, and the UUID still saves.
#[test]
#[ignore = "daily"]
fn a_loaded_cloud_resolves_its_owner_uuid_to_the_live_mob() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.breath_clouds.clear();
        let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        game.mobs
            .push(Mob::new(500, kind, Vec3::new(8.5, 64.0, 8.5), 0.0));
        let uuid = game.uuid_for(500);
        let (tag, _) = horizon_core::nbt::parse_snbt(&format!(
            "{{Pos:[0.5d,64d,0.5d],Owner:[I;{},{},{},{}],\
             potion_contents:{{custom_effects:[{{id:\"minecraft:poison\",duration:100,amplifier:0}}]}}}}",
            uuid[0], uuid[1], uuid[2], uuid[3]
        ))
        .unwrap();
        let id = game.load_potion_cloud(&tag).unwrap();
        let cloud = game.breath_clouds.iter().find(|c| c.id == id).unwrap();
        let potion = cloud.potion.as_ref().expect("a potion cloud");
        assert_eq!(potion.owner, Some(Who::Mob(500)), "the live thrower");
        assert_eq!(potion.guest, None);
        assert_eq!(potion.owner_uuid, Some(uuid), "the stored reference");
        let saved = potion_cloud_to_nbt(cloud, uuid, None);
        assert_eq!(
            saved.get("Owner"),
            Some(&Tag::IntArray(uuid.to_vec())),
            "the owner reference saves back"
        );
        // An owner nowhere in place stays unresolved, UUID retained.
        let (tag, _) =
            horizon_core::nbt::parse_snbt("{Pos:[0.5d,64d,0.5d],Owner:[I;9,9,9,9]}").unwrap();
        let id = game.load_potion_cloud(&tag).unwrap();
        let potion = game
            .breath_clouds
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .potion
            .as_ref()
            .unwrap();
        assert_eq!(potion.owner, None);
        assert_eq!(potion.owner_uuid, Some([9, 9, 9, 9]));
        // `/data` sets another `Owner`, then removes it.
        for (owner, uuid) in [(Some(Who::Mob(500)), Some(uuid)), (None, None)] {
            let tag = match uuid {
                Some([a, b, c, d]) => {
                    format!("{{Pos:[0.5d,64d,0.5d],Owner:[I;{a},{b},{c},{d}]}}")
                }
                None => "{Pos:[0.5d,64d,0.5d]}".to_owned(),
            };
            let (tag, _) = horizon_core::nbt::parse_snbt(&tag).unwrap();
            assert!(game.merge_potion_cloud_nbt(id, &tag));
            let cloud = game.breath_clouds.iter().find(|c| c.id == id).unwrap();
            let potion = cloud.potion.as_ref().unwrap();
            assert_eq!((potion.owner, potion.owner_uuid), (owner, uuid));
        }
    });
}

/// `AreaEffectCloud.serverTick` branches on `MobEffect.isInstantaneous`
/// for mobs too: saturation beside speed in a loaded cloud applies once
/// (a no-op on the cows) instead of landing as a timed effect, while the
/// speed lands timed as usual. The cow that joined after the cloud is
/// dosed in the cloud tick, the one that joined before it in the mob
/// loop at its join place, and neither path lands saturation timed.
#[test]
#[ignore = "daily"]
fn a_cloud_applies_instantaneous_effects_once_not_timed_on_mobs() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.breath_clouds.clear();
        let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        let cow = |id: u32| Mob::new(id, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
        game.mobs.push(cow(500));
        let (tag, _) = horizon_core::nbt::parse_snbt(
            "{Pos:[0.5d,64d,0.5d],Age:4,Duration:600,WaitTime:0,Radius:3f,\
             potion_contents:{custom_effects:[\
             {id:\"minecraft:saturation\",duration:600,amplifier:0},\
             {id:\"minecraft:speed\",duration:600,amplifier:0}]}}",
        )
        .unwrap();
        game.load_potion_cloud(&tag).unwrap();
        game.mobs.push(cow(501));
        game.load_ticking_neighbourhood(0, 0);
        // One tick, as the level runs it: the cloud doses the late cow
        // in its own tick and defers the early cow to the mob loop,
        // which doses it at its place there, before the late cow's turn.
        game.tick_potion_clouds();
        game.tick_creature_entities().unwrap();
        for id in [500, 501] {
            let cow = game.mobs.iter().find(|m| m.id == id).unwrap();
            assert!(
                cow.has_effect("minecraft:speed"),
                "cow {id}: the timed effect reached the mob"
            );
            assert!(
                !cow.has_effect("minecraft:saturation"),
                "cow {id}: an instantaneous effect must not land on a mob as a timed effect"
            );
        }
    });
}

#[test]
#[ignore = "daily"]
fn residency_cloud_load_expiry_bottling_and_late_ids() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.breath_clouds.clear();
        game.ominous_spawners.clear();
        let (tag, _) =
            horizon_core::nbt::parse_snbt("{Pos:[0d,80d,0d],Duration:2,WaitTime:0,Radius:3f}")
                .unwrap();
        let potion = game.load_potion_cloud(&tag).unwrap();
        for (age, duration) in [(20, 1), (0, 40)] {
            game.breath_clouds.push(super::super::dragon::Breath {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id: 0,
                at: [0.0, 80.0, 0.0],
                motion: [0.0; 3],
                radius: 3.0,
                age,
                duration,
                from_dragon: false,
                victims: Vec::new(),
                potion: None,
            });
        }
        game.add_remote_ominous_item_spawner(0, [0.0, 80.0, 0.0]);
        let before = game.next_entity;
        assert_eq!(game.breath_clouds[1].id, 0);
        game.lan_assign_ids();
        assert_eq!(game.ominous_spawners[0].id, before + 1);
        assert_eq!(game.breath_clouds[1].id, before + 2);
        assert_eq!(game.breath_clouds[2].id, before + 3);
        game.begin_ordered_ticks();
        game.tick_breath();
        assert_eq!(
            game.breath_clouds
                .iter()
                .map(|c| (c.id, c.age))
                .collect::<Vec<_>>(),
            [(potion, 0), (before + 3, 1)]
        );
        game.tick_potion_clouds();
        game.tick_potion_clouds();
        assert_eq!(game.breath_clouds.len(), 1);
        assert_eq!(game.breath_clouds[0].age, 1);
        game.breath_clouds.update(0, |c| c.from_dragon = true);
        assert!(
            collect_dragon_breath(
                Aabb::new(Vec3::new(-0.3, 80.0, -0.3), Vec3::new(0.3, 81.8, 0.3)),
                &mut game.breath_clouds
            )
            .is_some()
        );
        assert_eq!(game.breath_clouds[0].radius, 2.5);
        game.breath_clouds.clear();
        assert!(game.breath_clouds.is_empty());
    });
}

fn effect_test_mod() {
    use mod_api::{self, *};
    struct TestMod;
    #[mod_api::__subscriptions]
    impl Hooks for TestMod {
        fn should_apply_effect_tick_this_tick(
            &self,
            _: &dyn Host,
            event: &mut ShouldApplyEffectTickThisTickEvent,
        ) {
            event.apply = true;
        }
        fn apply_effect_tick(&self, _: &dyn Host, event: &mut ApplyEffectTickEvent<'_>) {
            match event.amplifier {
                0 => {
                    event.heal(10.0);
                    event.eat(4, 0.5);
                    event.add_exhaustion(1.5);
                }
                1 => event.hurt("minecraft:magic", 3.0),
                3 if event.health > 1.0 => event.hurt("minecraft:magic", 1.0),
                3 => {}
                4 => {
                    event.set_delta_movement([0.0, -0.5, 0.0]);
                    event.set_delta_movement([f64::NAN, 1.0, 1.0]);
                    event.stop_navigation();
                    event.set_target(None);
                }
                5 => {
                    let epoch = event.holder.entity().epoch();
                    event.set_target(Some(LivingRef::new(EntityRef::new(epoch, 13))));
                }
                _ => event.hurt("minecraft:wither", 100.0),
            }
        }
    }
    mod_platform::__private::install(std::sync::Arc::from([mod_api::ModEntry::new(
        "test-potions",
        Box::new(TestMod),
    )]));
    assert!(brewing::register_mod_effects_owned([(
        "test-potions".into(),
        "test:effect".into(),
        0,
        brewing::Category::Neutral,
        None,
    )]));
}

#[test]
#[ignore = "daily"]
fn mod_tick_heals_and_feeds_player() {
    // Mod effects are frozen process-wide: another fixture may have registered first.
    if super::super::native_entity_refs::tests::run_fresh_cases(
        "game::potions::tests::mod_tick_heals_and_feeds_player",
        "HORIZON_POTION_EFFECT_CHILD",
        &["effect"],
    ) {
        return;
    }
    effect_test_mod();
    super::super::native_entity_refs::tests::with_game(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        let player = game.player.as_mut().unwrap();
        player.set_health(18.0, false).unwrap();
        player.health.food.food = 14;
        player.health.food.saturation = 2.0;
        let id = brewing::effect("test:effect").unwrap().id;
        game.potions.effects.add(EffectInstance::new(id, 10, 0));
        game.tick_mob_effects();
        let player = game.player.as_ref().unwrap();
        assert_eq!(player.health.health(), 20.0);
        assert_eq!(player.health.food.food, 18);
        assert_eq!(player.health.food.saturation, 6.0);
        assert_eq!(player.health.food.exhaustion, 1.5);
    });
}

#[test]
#[ignore = "daily"]
fn mod_tick_magic_respects_player_hit_frames() {
    // Mod effects are frozen process-wide: another fixture may have registered first.
    if super::super::native_entity_refs::tests::run_fresh_cases(
        "game::potions::tests::mod_tick_magic_respects_player_hit_frames",
        "HORIZON_POTION_EFFECT_CHILD",
        &["effect"],
    ) {
        return;
    }
    effect_test_mod();
    super::super::native_entity_refs::tests::with_game(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        let id = brewing::effect("test:effect").unwrap().id;
        game.potions.effects.add(EffectInstance::new(id, 10, 1));
        game.tick_mob_effects();
        assert_eq!(game.player.as_ref().unwrap().health.health(), 17.0);
        game.tick_mob_effects();
        assert_eq!(game.player.as_ref().unwrap().health.health(), 17.0);
    });
}

#[test]
#[ignore = "daily"]
fn mod_tick_kills_mob_through_death_and_drops() {
    // Mod effects are frozen process-wide: another fixture may have registered first.
    if super::super::native_entity_refs::tests::run_fresh_cases(
        "game::potions::tests::mod_tick_kills_mob_through_death_and_drops",
        "HORIZON_POTION_EFFECT_CHILD",
        &["effect"],
    ) {
        return;
    }
    effect_test_mod();
    super::super::native_entity_refs::tests::with_game(|game| {
        // Death drops read the server's loot, which a world open loads.
        game.load_server_loot();
        use horizon_client::chunk::Chunk;
        use std::sync::Arc;
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mut mob = Mob::new(12, kind, Vec3::new(1.0, 64.0, 1.0), 0.0);
        mob.extra
            .set_main_hand(Some(Arc::from("minecraft:iron_sword")));
        mob.extra.drop_chances = Some(Box::new([2.0; 8]));
        mob.add_effect(brewing::effect("test:effect").unwrap().id, 10, 2);
        game.mobs.push(mob);
        game.tick_creature_entities().unwrap();
        assert!(!game.mobs[0].alive());
        assert!(
            game.dropped
                .iter()
                .any(|item| &*item.stack.item == "minecraft:iron_sword")
        );
        for _ in 0..20 {
            game.tick_creature_entities().unwrap();
        }
        assert!(game.mobs.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn mod_tick_moves_and_retargets_its_mob() {
    // Mod effects are frozen process-wide: another fixture may have registered first.
    if super::super::native_entity_refs::tests::run_fresh_cases(
        "game::potions::tests::mod_tick_moves_and_retargets_its_mob",
        "HORIZON_POTION_EFFECT_CHILD",
        &["effect"],
    ) {
        return;
    }
    effect_test_mod();
    super::super::native_entity_refs::tests::with_game(|game| {
        use horizon_client::chunk::Chunk;
        use std::sync::Arc;
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let effect = brewing::effect("test:effect").unwrap().id;
        // Without AI nothing but the effect writes the motion, path or target.
        for (id, x, amplifier) in [(12, 1.0, Some(4)), (13, 8.0, None), (14, 12.0, Some(5))] {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let mut mob = Mob::new(id, kind, Vec3::new(x, 64.0, 1.0), 0.0);
            mob.no_ai = true;
            if let Some(amplifier) = amplifier {
                mob.add_effect(effect, 10, amplifier);
            }
            game.mobs.push(mob);
        }
        let held = &mut game.mobs[0];
        held.velocity = Vec3::new(0.3, 0.2, 0.1);
        held.ai.target = Some(Who::Mob(13));
        held.ai.nav.path = Some(horizon_client::mobs::path::Path {
            nodes: Vec::new(),
            next: 0,
            target: [0, 64, 0],
            dist_to_target: 0.0,
            reached: false,
        });
        game.tick_creature_entities().unwrap();
        let held = &game.mobs[0];
        assert_eq!(held.velocity, Vec3::new(0.0, -0.5, 0.0));
        assert!(held.ai.nav.path.is_none());
        assert_eq!(held.ai.target, None);
        assert_eq!(game.mobs[2].ai.target, Some(Who::Mob(13)));
        // A player holder has none of the three: the effect only counts down.
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.potions.effects.add(EffectInstance::new(effect, 10, 4));
        game.tick_mob_effects();
        assert_eq!(game.potions.effects.list[0].duration, 9);
    });
}

#[test]
#[ignore = "daily"]
fn mod_tick_sees_prior_regeneration() {
    // Mod effects are frozen process-wide: another fixture may have registered first.
    if super::super::native_entity_refs::tests::run_fresh_cases(
        "game::potions::tests::mod_tick_sees_prior_regeneration",
        "HORIZON_POTION_EFFECT_CHILD",
        &["effect"],
    ) {
        return;
    }
    effect_test_mod();
    super::super::native_entity_refs::tests::with_game(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.player
            .as_mut()
            .unwrap()
            .set_health(1.0, false)
            .unwrap();
        game.potions
            .effects
            .add(EffectInstance::new("regeneration", 50, 0));
        let id = brewing::effect("test:effect").unwrap().id;
        game.potions.effects.add(EffectInstance::new(id, 10, 3));
        game.tick_mob_effects();
        assert_eq!(game.player.as_ref().unwrap().health.health(), 1.0);
    });
}

/// A mod effect's damage type keeps its registry id and tags whether it is
/// vanilla's or a datapack's, and one the registry lacks is refused.
#[test]
fn effect_damage_sources_retain_their_ids() {
    let type_json = |id: &str| {
        serde_json::json!({
            "id": id, "message_id": "m", "exhaustion": "00000000",
            "scaling": "never", "effects": "hurt", "death_message_type": "default"
        })
    };
    let catalog = horizon_world::damage_source::Catalog::from_json(
        &serde_json::json!({
            "data_version": horizon_world::DATA_VERSION,
            "types": [type_json("minecraft:magic"), type_json("demo:scorch")],
        }),
        &serde_json::json!({
            "minecraft:is_fire": "{\"values\":[\"demo:scorch\"]}",
            "minecraft:bypasses_armor": "{\"values\":[\"demo:scorch\",\"minecraft:magic\"]}",
        }),
    )
    .unwrap();
    for (id, tags) in [
        ("minecraft:magic", NamedDamage::BYPASSES_ARMOR),
        (
            "demo:scorch",
            NamedDamage::IS_FIRE | NamedDamage::BYPASSES_ARMOR,
        ),
    ] {
        let named = NamedDamage::registered(&catalog, id).unwrap();
        assert_eq!((named.name, named.tags), (id, tags));
        let kind = Game::damage_kind(&catalog, id);
        assert_eq!(
            super::super::creatures::source_damage_type(Damage::of(kind)),
            id
        );
    }
    assert_eq!(NamedDamage::registered(&catalog, "demo:missing"), None);
}

/// `AreaEffectCloud.addAdditionalSaveData` with `readAdditionalSaveData`: a
/// lingering cloud written at a save reads back with its lifetime, radius,
/// use settings and the effects it sprays, with the hidden and ambient
/// flags it carried.
#[test]
fn a_lingering_cloud_survives_a_save() {
    let cloud = Breath {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id: 7,
        at: [1.5, 64.0, -2.5],
        motion: [0.6, 0.0, 0.0],
        radius: 3.5,
        age: 12,
        duration: 400,
        from_dragon: false,
        victims: Vec::new(),
        potion: Some(PotionCloud {
            settings: CloudSettings {
                wait_time: 10,
                reapplication_delay: 25,
                radius_on_use: -0.5,
                duration_on_use: -5,
                duration_scale: 0.5,
            },
            effects: vec![("poison", 200, 1), ("slowness", 100, 0)],
            hidden: vec!["slowness"],
            ambient: vec!["poison"],
            radius_per_tick: -0.008_750,
            color: 0x0033_FF44,
            custom_particle: None,
            victims: Vec::new(),
            source: Text::translate("entity.minecraft.area_effect_cloud", &[]),
            owner: None,
            guest: None,
            owner_uuid: None,
            has_custom_color: true,
            custom_name: None,
        }),
    };
    let tag = potion_cloud_to_nbt(&cloud, [1, 2, 3, 4], None);
    let (at, back) = potion_cloud_from_nbt(&tag).expect("the cloud reads back");
    assert_eq!(at, Vec3::new(1.5, 64.0, -2.5), "the position");
    assert_eq!(back.motion, [0.6, 0.0, 0.0], "the motion");
    assert_eq!((back.age, back.duration), (12, 400));
    assert!((back.radius - 3.5).abs() < 1.0e-6, "{}", back.radius);
    let potion = back.potion.expect("a potion cloud");
    assert_eq!(
        (
            potion.settings.wait_time,
            potion.settings.reapplication_delay,
            potion.settings.duration_on_use
        ),
        (10, 25, -5)
    );
    assert!((potion.settings.radius_on_use + 0.5).abs() < 1.0e-6);
    assert!((potion.settings.duration_scale - 0.5).abs() < 1.0e-6);
    assert!((potion.radius_per_tick + 0.008_750).abs() < 1.0e-6);
    assert_eq!(
        potion.effects,
        vec![("poison", 200, 1), ("slowness", 100, 0)]
    );
    assert_eq!(potion.hidden, vec!["slowness"]);
    assert_eq!(potion.ambient, vec!["poison"]);
    assert_eq!(potion.color, 0x0033_FF44, "the colour it was drawn in");
    // The vanilla field names the reader of another client would look for.
    for key in [
        "Age",
        "Duration",
        "Radius",
        "RadiusPerTick",
        "WaitTime",
        "ReapplicationDelay",
        "RadiusOnUse",
        "DurationOnUse",
        "potion_duration_scale",
        "potion_contents",
    ] {
        assert!(tag.get(key).is_some(), "{key}");
    }
    assert_eq!(
        horizon_client::entity_nbt::kind(&tag).as_deref(),
        Some("minecraft:area_effect_cloud")
    );
}

/// `PotionContents.CODEC` reads a bare string as the potion's id.
#[test]
fn a_cloud_reads_its_potion_from_a_bare_id() {
    for contents in ["swiftness", ":swiftness", "minecraft:swiftness"] {
        let (tag, _) = horizon_core::nbt::parse_snbt(&format!(
            "{{Pos:[0.5d,64d,0.5d],potion_contents:\"{contents}\"}}"
        ))
        .unwrap();
        let (_, cloud) = potion_cloud_from_nbt(&tag).expect("the cloud reads");
        assert_eq!(
            cloud.potion.expect("a potion cloud").effects,
            vec![("speed", 3600, 0)]
        );
    }
}

/// `PotionContents.equals(EMPTY)` is record equality: contents carrying
/// only a custom colour at the base water colour, or only a custom name,
/// are not EMPTY, so the save writes `potion_contents` for them (and a
/// reload reads the same presence back). Truly empty contents skip it.
#[test]
fn a_cloud_with_only_a_base_custom_colour_or_a_custom_name_still_saves_its_contents() {
    use horizon_client_core::potions::BASE_POTION_COLOR;
    let round_trip = |contents: &str| {
        let (tag, _) = horizon_core::nbt::parse_snbt(&format!(
            "{{Pos:[0.5d,64d,0.5d],potion_contents:{contents}}}"
        ))
        .unwrap();
        let (_, cloud) = potion_cloud_from_nbt(&tag).expect("the cloud reads");
        potion_cloud_to_nbt(&cloud, [1, 2, 3, 4], None)
    };
    // Only the base colour, present: written, with the colour in it.
    let saved = round_trip(&format!("{{custom_color:{BASE_POTION_COLOR}}}"));
    let contents = saved
        .get("potion_contents")
        .expect("a present base colour is not EMPTY");
    assert_eq!(
        horizon_client::save::number(contents.get("custom_color")),
        Some(i64::from(BASE_POTION_COLOR))
    );
    // Only a custom name: written, with the name in it.
    let saved = round_trip("{custom_name:'\"Murky\"'}");
    let contents = saved
        .get("potion_contents")
        .expect("a present custom name is not EMPTY");
    assert_eq!(
        contents.get("custom_name"),
        Some(&Tag::String("\"Murky\"".into()))
    );
    // Nothing at all: still skipped, as EMPTY's.
    let saved = round_trip("{}");
    assert!(
        saved.get("potion_contents").is_none(),
        "empty contents write no potion_contents"
    );
}

/// `immune_to_wither` refuses the boss only the wither effect: its `addEffect`
/// refuses the rest, but a cloud of strength or healing still counts the boss
/// as a victim (`AreaEffectCloud.serverTick` asks `canBeAffected`).
#[test]
fn a_cloud_still_counts_the_wither_as_a_victim() {
    let tags = std::collections::HashMap::from([(
        "minecraft:immune_to_wither".to_owned(),
        std::collections::HashSet::from(["minecraft:wither".to_owned()]),
    )]);
    for effect in ["strength", "instant_health"] {
        assert!(
            mob_can_be_affected(&tags, "minecraft:wither", effect),
            "{effect}"
        );
    }
    assert!(!mob_can_be_affected(&tags, "minecraft:wither", "wither"));
}

/// #5876: a potion thrown straight up from inside its thrower's box does
/// not hit them while it climbs out, then hits them on the way down;
/// another player in its path is hit at once.
#[test]
fn a_thrown_potion_hits_its_thrower_only_after_leaving_them() {
    // A player's box: 0.6 wide, 1.8 high, feet at the origin.
    let body = |x: f64| Aabb::new(Vec3::new(x - 0.3, 0.0, -0.3), Vec3::new(x + 0.3, 1.8, 0.3));
    let thrower = Who::Mob(1);
    let players = [(thrower, body(0.0)), (Who::Mob(2), body(5.0))];
    let ridden = [body(0.0)];
    let eye = Vec3::new(0.0, 1.52, 0.0);
    let up = Vec3::new(0.0, 0.5, 0.0);
    let m = thrown_margin(10);
    assert!((m - 0.3).abs() < 1e-12 && thrown_margin(1) == 0.0);
    // Thrown from the eye: still within a block of its thrower.
    assert!(!thrown_left_owner(&ridden, eye, up));
    assert!(thrown_player_at(&players, &[thrower], eye, m).is_none());
    // Without the gate the thrower's box does hold it.
    assert_eq!(
        thrown_player_at(&players, &[], eye, m).map(|t| t.0),
        Some(thrower)
    );
    // Four blocks up and rising: clear of the box grown by a block.
    let high = Vec3::new(0.0, 5.0, 0.0);
    assert!(thrown_left_owner(&ridden, high, up));
    // Falling back (left_owner now set), the thrower is hit at their head.
    let head = Vec3::new(0.0, 2.0, 0.0);
    assert_eq!(
        thrown_player_at(&players, &[], head, m).map(|t| t.0),
        Some(thrower)
    );
    // Another player is hit though the thrower has not left; a miss is none.
    let beside = Vec3::new(5.2, 1.0, 0.0);
    assert_eq!(
        thrown_player_at(&players, &[thrower], beside, m).map(|t| t.0),
        Some(Who::Mob(2))
    );
    assert!(thrown_player_at(&players, &[thrower], Vec3::new(2.5, 1.0, 0.0), m).is_none());
    // A passenger sharing the thrower's vehicle is skipped like the thrower.
    assert!(thrown_player_at(&players, &[thrower, Who::Mob(2)], beside, m).is_none());
    // The vehicle's box keeps it from leaving: a mount 2 blocks wide.
    let mount = Aabb::new(Vec3::new(-1.0, -1.0, -1.0), Vec3::new(1.0, 1.0, 1.0));
    let beside_mount = Vec3::new(1.9, 0.0, 0.0);
    assert!(thrown_left_owner(&[body(0.0)], beside_mount, up));
    assert!(!thrown_left_owner(&[body(0.0), mount], beside_mount, up));
    // No thrower (a dispenser's potion): it has left them already.
    assert!(thrown_left_owner(&[], eye, up));
}

/// #20451: on a served world, a guest's splash potion falling back on
/// them breaks on their head and splashes them, instead of flying past
/// every player to the ground (AbstractThrownPotion.onHitEntity once
/// Projectile.leftOwner lets it hit its thrower).
#[test]
#[ignore = "daily"]
fn a_guests_splash_potion_breaks_on_them_falling_back() {
    use crate::game::game_tests::tests::server_game;
    use crate::game::lan::LanSettings;
    use horizon_client::{
        chunk::Chunk,
        lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig},
    };
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::{Arc, atomic::AtomicI32, mpsc};

    const CONN: u32 = 7;
    let mut resources = None;
    let mut game = server_game(&mut resources);
    for x in -2..=2 {
        for z in -2..=2 {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, z));
        }
    }
    let config = HubConfig {
        default_game_mode: 0,
        guest_commands: true,
        force_game_mode: false,
        hardcore: false,
        view_distance: 2,
        simulation_distance: 2,
        dimension: "minecraft:overworld".into(),
        allow_flight: false,
        seed: 0,
        max_players: 2,
        integrated: false,
        levels: game.level_shapes.clone(),
        level_seeds: game.levels.runtime.seeds(),
    };
    game.lan_host(
        LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        },
        NetConfig {
            listen: false,
            announce: false,
            ..NetConfig::loopback(0, String::new(), 2)
        },
        config,
    )
    .unwrap();
    let (tx, _rx) = mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn: CONN,
            uuid: u128::from(CONN),
            name: "Alice".into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:7".parse().unwrap(),
            expected: false,
        },
        CONN as i32,
        [0.5, 100.0, 0.5],
        2,
    );
    guest.dimension = "minecraft:overworld".into();
    guest.placed = true;
    guest.loaded = true;
    guest.load_timeout = 0;
    guest.health = 20.0;
    game.lan.as_mut().unwrap().hub.guests.push(guest);
    // The guest's potion coming back down on them (feet at 100, head at
    // 101.8), from high enough to leave its owner first: its box widened
    // by a block must clear theirs (`Projectile.checkLeftOwner`).
    let stack = ItemStack::new("minecraft:splash_potion", 1).with_potion("minecraft:regeneration");
    let mut potion = Projectile::new(
        ProjectileKind::Potion(Box::new(stack), false),
        Vec3::new(0.5, 105.0, 0.5),
        Some(Who::Player),
    );
    potion.velocity = Vec3::new(0.0, -0.3, 0.0);
    potion.guest = Some(CONN);
    let id = game.add_projectile(potion);
    let mut last_y = f64::NAN;
    for _ in 0..30 {
        let Some(p) = game.creatures.projectiles.iter().find(|p| p.id == id) else {
            break;
        };
        last_y = p.position.y;
        game.tick().unwrap();
    }
    assert!(
        last_y > 101.5,
        "the potion broke on the guest falling back, last seen at {last_y}"
    );
    let guest = game
        .lan
        .as_ref()
        .unwrap()
        .hub
        .guests
        .iter()
        .find(|g| g.conn == CONN)
        .unwrap();
    assert!(
        guest.effects.get("regeneration").is_some(),
        "the splash reached the guest"
    );
}

/// A server's client (multiplayer and the default single player) fades
/// the darkness effect in over its 22 blend ticks, holds it, and fades
/// it out over the last 22 (arismoko/horizon#3393).
#[test]
fn a_servers_client_blends_the_darkness_effect() {
    let mut effects = PlayerEffects::default();
    effects.add(EffectInstance::new("darkness", 60, 0));
    let mut darkness = (0.0, 0.0);
    client_tick_effects(&mut effects, &mut darkness);
    assert_eq!(darkness, (0.0, 1.0 / 22.0), "the first tick fades in");
    for _ in 1..22 {
        client_tick_effects(&mut effects, &mut darkness);
    }
    assert!((darkness.1 - 1.0).abs() < 1e-5, "{darkness:?}");
    // 38 ticks left: full until 22 remain, then the fade out.
    for _ in 0..16 {
        client_tick_effects(&mut effects, &mut darkness);
    }
    assert_eq!(effects.get("darkness").map(|e| e.duration), Some(22));
    assert!(
        darkness.1 < darkness.0,
        "fading out at 22 left: {darkness:?}"
    );
    for _ in 0..21 {
        client_tick_effects(&mut effects, &mut darkness);
    }
    assert!(darkness.1.abs() < 1e-5, "{darkness:?}");
}

/// `ClientPacketListener.handleUpdateMobEffect`: a new darkness fades in
/// when the server blends it; one sent unblended (joining, changing
/// dimension) is at full strength at once.
#[test]
fn a_new_darkness_starts_blended_or_at_once() {
    let e = EffectInstance::new("darkness", 260, 0);
    assert_eq!(darkness_blend_added(&e, true), (0.0, 0.0));
    assert_eq!(darkness_blend_added(&e, false), (1.0, 1.0));
    let ending = EffectInstance::new("darkness", 10, 0);
    assert_eq!(darkness_blend_added(&ending, false), (0.0, 0.0));
    let infinite = EffectInstance::new("darkness", -1, 0);
    assert_eq!(darkness_blend_added(&infinite, false), (1.0, 1.0));
}

/// `ClientPacketListener.handleUpdateMobEffect`: a new nausea fades in
/// when the server blends it; one sent unblended (joining, changing
/// dimension) is at full strength at once, unless it is already within
/// its blend-out ticks.
#[test]
fn a_new_nausea_starts_blended_or_at_once() {
    let e = EffectInstance::new("nausea", 600, 0);
    assert_eq!(nausea_blend_added(&e, true), (0.0, 0.0));
    assert_eq!(nausea_blend_added(&e, false), (1.0, 1.0));
    let ending = EffectInstance::new("nausea", 40, 0);
    assert_eq!(nausea_blend_added(&ending, false), (0.0, 0.0));
    let infinite = EffectInstance::new("nausea", -1, 0);
    assert_eq!(nausea_blend_added(&infinite, false), (1.0, 1.0));
}

/// `BottleItem.use`: collecting dragon's breath from an ender dragon's cloud (#8054).
#[test]
fn glass_bottle_collects_dragon_breath_from_dragon_cloud() {
    let player_box = Aabb::new(Vec3::new(-0.3, 64.0, -0.3), Vec3::new(0.3, 65.8, 0.3));
    let mut clouds = [super::super::dragon::Breath {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id: 1,
        at: [1.0, 64.0, 0.0],
        motion: [0.0; 3],
        radius: 5.0,
        age: 0,
        duration: 200,
        from_dragon: true,
        victims: Vec::new(),
        potion: None,
    }]
    .into_iter()
    .collect();
    assert!(collect_dragon_breath(player_box, &mut clouds).is_some());
    assert_eq!(clouds[0].radius, 4.5);
    assert!(collect_dragon_breath(player_box, &mut clouds).is_some());
    assert_eq!(clouds[0].radius, 4.0);
}

/// `BottleItem.use`: clouds that are expired, non-dragon, lingering potions,
/// or out of reach cannot be bottled (#8054).
#[test]
fn glass_bottle_ignores_non_dragon_or_expired_or_out_of_range_clouds() {
    let player_box = Aabb::new(Vec3::new(-0.3, 64.0, -0.3), Vec3::new(0.3, 65.8, 0.3));
    // Non-dragon cloud (`from_dragon: false`).
    let mut non_dragon = [super::super::dragon::Breath {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id: 1,
        at: [0.0, 64.0, 0.0],
        motion: [0.0; 3],
        radius: 3.0,
        age: 0,
        duration: 600,
        from_dragon: false,
        victims: Vec::new(),
        potion: None,
    }]
    .into_iter()
    .collect();
    assert!(collect_dragon_breath(player_box, &mut non_dragon).is_none());
    assert_eq!(non_dragon[0].radius, 3.0);

    // Lingering potion cloud (`potion: Some(...)`).
    let mut lingering = [super::super::dragon::Breath {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id: 2,
        at: [0.0, 64.0, 0.0],
        motion: [0.0; 3],
        radius: 3.0,
        age: 0,
        duration: 600,
        from_dragon: true,
        victims: Vec::new(),
        potion: Some(PotionCloud {
            settings: CloudSettings::lingering(),
            effects: Vec::new(),
            hidden: Vec::new(),
            ambient: Vec::new(),
            radius_per_tick: -3.0 / 600.0,
            color: 0,
            custom_particle: None,
            victims: Vec::new(),
            source: Text::empty(),
            owner: None,
            guest: None,
            owner_uuid: None,
            has_custom_color: false,
            custom_name: None,
        }),
    }]
    .into_iter()
    .collect();
    assert!(collect_dragon_breath(player_box, &mut lingering).is_none());
    assert_eq!(lingering[0].radius, 3.0);

    // Its last tick before the wait-shifted end still holds breath
    // (`tickCount - waitTime < duration`).
    let mut last = [super::super::dragon::Breath {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id: 3,
        at: [0.0, 64.0, 0.0],
        motion: [0.0; 3],
        radius: 5.0,
        age: 219,
        duration: 200,
        from_dragon: true,
        victims: Vec::new(),
        potion: None,
    }]
    .into_iter()
    .collect();
    assert!(collect_dragon_breath(player_box, &mut last).is_some());
    assert_eq!(last[0].radius, 4.5);

    // Expired cloud (`tickCount - waitTime >= duration`).
    let mut expired = [super::super::dragon::Breath {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id: 3,
        at: [0.0, 64.0, 0.0],
        motion: [0.0; 3],
        radius: 5.0,
        age: 220,
        duration: 200,
        from_dragon: true,
        victims: Vec::new(),
        potion: None,
    }]
    .into_iter()
    .collect();
    assert!(collect_dragon_breath(player_box, &mut expired).is_none());
    assert_eq!(expired[0].radius, 5.0);

    // Out of horizontal reach: cloud at 10 blocks away with radius 1:
    // cloud X range [9.0, 11.0], player inflated X range [-2.3, 2.3] -> no overlap.
    let mut far = [super::super::dragon::Breath {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id: 4,
        at: [10.0, 64.0, 0.0],
        motion: [0.0; 3],
        radius: 1.0,
        age: 0,
        duration: 200,
        from_dragon: true,
        victims: Vec::new(),
        potion: None,
    }]
    .into_iter()
    .collect();
    assert!(collect_dragon_breath(player_box, &mut far).is_none());
    assert_eq!(far[0].radius, 1.0);

    // Out of vertical reach: cloud at Y=64.0 (Y bounds [64.0, 64.5]),
    // player at Y=67.0 (inflated Y bounds [65.0, 70.8] does not reach 64.5).
    let high_player = Aabb::new(Vec3::new(-0.3, 67.0, -0.3), Vec3::new(0.3, 68.8, 0.3));
    let mut ground_cloud = [super::super::dragon::Breath {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id: 5,
        at: [0.0, 64.0, 0.0],
        motion: [0.0; 3],
        radius: 1.0,
        age: 0,
        duration: 200,
        from_dragon: true,
        victims: Vec::new(),
        potion: None,
    }]
    .into_iter()
    .collect();
    assert!(collect_dragon_breath(high_player, &mut ground_cloud).is_none());
    assert_eq!(ground_cloud[0].radius, 1.0);
}

/// Real panel painting/hover selection dispatches even for a fully visible
/// widget. Both inventories retain vanilla lines, suppression and layout rules.
#[test]
#[ignore = "daily"]
fn a_mod_adds_a_line_to_an_effect_tooltip() {
    use mod_api::{self, ClientHost, GatherEffectScreenTooltipsEvent, Hooks, ModEntry, Mods};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[derive(Clone, Copy)]
    struct Case {
        room: i32,
        id: &'static str,
        name: &'static str,
        default_tooltip: bool,
    }
    #[derive(Clone)]
    struct Mod {
        screen: &'static str,
        case: Case,
        suppress: bool,
        calls: Arc<AtomicUsize>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Mod {
        fn gather_effect_screen_tooltips(
            &self,
            _: &dyn ClientHost,
            event: &mut GatherEffectScreenTooltipsEvent<'_>,
        ) {
            self.calls.fetch_add(1, Ordering::Relaxed);
            assert_eq!(
                event.effect.id,
                mod_platform::__private::part_tests::effect_key(self.case.id)
            );
            assert_eq!((event.effect.duration, event.effect.amplifier), (450, 1));
            assert_eq!(event.screen.id, self.screen);
            let initial: Vec<_> = event
                .tooltip
                .iter()
                .map(|(text, color)| (text.clone(), *color))
                .collect();
            if self.case.default_tooltip {
                assert_eq!(
                    initial,
                    [
                        (mod_api::Text::literal(self.case.name), u32::MAX),
                        (mod_api::Text::literal("00:22"), u32::MAX)
                    ]
                );
            } else {
                assert!(initial.is_empty());
            }
            if self.suppress {
                event.tooltip.clear();
            } else {
                event
                    .tooltip
                    .push((mod_api::Text::literal("Fast feet"), 0xff55ffff));
            }
        }
    }
    struct HidePanels;
    #[mod_api::__subscriptions]
    impl Hooks for HidePanels {
        fn screen_render_inventory_mob_effects(
            &self,
            _: &dyn ClientHost,
            _: &mut mod_api::ScreenRenderInventoryMobEffectsEvent<'_>,
        ) -> mod_api::Flow {
            mod_api::Flow::Cancel
        }
    }
    super::super::native_entity_refs::tests::with_game(|game| {
        for (screen, screen_id, image_width) in [
            (Screen::Inventory, "inventory", 176),
            (Screen::Creative, "creative", 195),
        ] {
            game.screen = screen;
            // Fixed panel position; right-side room selects wide or compact.
            // The longer effect name also clips in the smallest wide layout.
            for case in [
                Case {
                    room: 200,
                    id: "speed",
                    name: "Speed II",
                    default_tooltip: false,
                },
                Case {
                    room: 100,
                    id: "speed",
                    name: "Speed II",
                    default_tooltip: true,
                },
                Case {
                    room: 120,
                    id: "fire_resistance",
                    name: "Fire Resistance II",
                    default_tooltip: true,
                },
            ] {
                game.potions.effects.list = vec![EffectInstance::new(case.id, 450, 1)];
                let left = 102 + image_width;
                let origin = (100.0, 50.0);
                let mut batch = HudBatch::scratch([(left + case.room) as u32, 480]);
                game.cursor = ((left + 7) as f32, 57.0).into();
                let vanilla = if case.default_tooltip {
                    vec![
                        (case.name.to_owned(), u32::MAX),
                        ("00:22".to_owned(), u32::MAX),
                    ]
                } else {
                    Vec::new()
                };
                let lines = game
                    .draw_inventory_effects(&mut batch, origin, image_width)
                    .unwrap();
                assert_eq!(
                    lines
                        .iter()
                        .map(|(text, color)| (text.plain(), *color))
                        .collect::<Vec<_>>(),
                    vanilla
                );
                // The existing shared renderer draws nothing for an unchanged
                // empty list, without running other tooltip hooks.
                let painted = batch.vertices.len();
                game.draw_tooltip_lines(
                    &mut batch,
                    &lines,
                    game.cursor.input().0,
                    game.cursor.input().1,
                );
                assert_eq!(batch.vertices.len() > painted, case.default_tooltip);

                for suppress in [false, true] {
                    let calls = Arc::new(AtomicUsize::new(0));
                    let listener = Mod {
                        screen: screen_id,
                        case,
                        suppress,
                        calls: calls.clone(),
                    };
                    let mods: Mods =
                        vec![ModEntry::new("effect-tips", Box::new(listener.clone()))].into();
                    mod_platform::testing::with_mods(mods, || {
                        let lines = game
                            .draw_inventory_effects(&mut batch, origin, image_width)
                            .unwrap();
                        let plain: Vec<_> = lines
                            .iter()
                            .map(|(text, color)| (text.plain(), *color))
                            .collect();
                        let mut expected = vanilla.clone();
                        if suppress {
                            expected.clear();
                        } else {
                            expected.push(("Fast feet".to_owned(), 0xff55ffff));
                        }
                        assert_eq!(plain, expected);
                        assert_eq!(calls.load(Ordering::Relaxed), 1);
                        let painted = batch.vertices.len();
                        game.draw_tooltip_lines(
                            &mut batch,
                            &lines,
                            game.cursor.input().0,
                            game.cursor.input().1,
                        );
                        assert_eq!(batch.vertices.len() > painted, !suppress);

                        // A miss, a hidden layout and too little room must
                        // never gather tooltips, even with a subscriber.
                        game.cursor = (0.0, 0.0).into();
                        assert!(
                            game.draw_inventory_effects(&mut batch, origin, image_width)
                                .is_none()
                        );
                        game.cursor = ((left + 7) as f32, 57.0).into();
                        let hidden: Mods = vec![
                            ModEntry::new("effect-tips", Box::new(listener.clone())),
                            ModEntry::new("hide-panels", Box::new(HidePanels)),
                        ]
                        .into();
                        mod_platform::testing::with_mods(hidden, || {
                            // Layout hooks run at screen construction, not painting.
                            game.frames += 1;
                            let space = Game::effects_space(
                                &batch,
                                [origin.0, origin.1],
                                image_width as f32,
                            );
                            let layout = game.inventory_effects_layout(
                                &space,
                                [origin.0, origin.1, image_width as f32, 166.0],
                            );
                            let panels = game.effect_panels(&space, &layout);
                            assert!(
                                inventory_effects::paint(
                                    &mut batch,
                                    &game.gui.atlas,
                                    &panels,
                                    [game.cursor.input().0 as i32, game.cursor.input().1 as i32],
                                )
                                .is_none()
                            );
                        });
                        let mut narrow = HudBatch::scratch([(left + 31) as u32, 480]);
                        assert!(
                            game.draw_inventory_effects(&mut narrow, origin, image_width)
                                .is_none()
                        );
                        assert_eq!(calls.load(Ordering::Relaxed), 1);
                    });
                }
            }
        }
    });
}
