use super::*;
use crate::mobs::{Damage, DamageKind, Mob, MobEvent, MobTypes, MobWorld};
use horizon_core::geometry::Vec3;
use horizon_mod_package::{Package, content::Content, enabled::EnabledMods};
use mod_api::Side;
use std::{path::PathBuf, sync::Arc};

fn fixture(template: &str, sounds: serde_json::Value, run: impl FnOnce(&MobWorld, &MobTypes)) {
    let base = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.4.1")
        });
    if !base.join("entity-types.json").exists() {
        assert!(
            std::env::var_os("HORIZON_TEST_RESOURCES").is_none(),
            "missing requested resources"
        );
        eprintln!("skipped: no prepared resources for entity sounds");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bird.hmod");
    let manifest = "id = \"bird\"\nname = \"Bird\"\nversion = \"1.0\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n";
    let declaration = serde_json::json!({"template":template,"sounds":sounds}).to_string();
    std::fs::write(
        &path,
        Package::write_files(
            manifest,
            &[(
                "data/bird/horizon/entity_type/vulture.json",
                declaration.as_bytes(),
            )],
        )
        .unwrap(),
    )
    .unwrap();
    let package = Package::read(&path).unwrap();
    let mods = [crate::mod_content::ContentMod {
        id: "bird".into(),
        content: Content::read(&path, &package.manifest).unwrap(),
        jars: vec![],
    }];
    let inventory = EnabledMods::new([("bird".into(), Side::Both)]);
    let root = crate::mod_content::resource_root(&base, dir.path(), &mods, dir.path(), &inventory)
        .unwrap();
    assert!(crate::mobs::world::with_resource_test_world(
        &root,
        &[],
        true,
        true,
        |world, registry| {
            world
                .chunks
                .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
            world
                .set(0, 0, 0, registry.default_state("minecraft:stone").unwrap())
                .unwrap();
        },
        run
    ));
}
fn mob(types: &MobTypes, id: &str) -> Mob {
    let mut mob = Mob::new(
        1,
        Arc::new(types.types[id].clone()),
        Vec3::new(0.5, 1.0, 0.5),
        0.0,
    );
    mob.on_ground = true;
    mob.supporting = Some([0, 0, 0]);
    mob
}
// Use the production audio capture consumed by server packet delivery, then replay
// the captured ids through seeded client audio. Muted slots reach neither sink.
fn ids(events: &[MobEvent]) -> Vec<String> {
    captured(events)
        .into_iter()
        .map(|sound| sound.event)
        .collect()
}
fn captured(events: &[MobEvent]) -> Vec<crate::audio::CapturedSound> {
    let source = horizon_assets::resource_source::ResourceSource::directory(PathBuf::from(
        "/nonexistent/horizon-content-entity-sounds",
    ));
    let mut server = crate::audio::Audio::silent(&source);
    let mut remote = crate::audio::Audio::silent(&source);
    server.capture = Some(vec![]);
    for event in events {
        match event {
            MobEvent::Sound(id, at, volume, pitch) => {
                server.play(&full_id(id), Some(*at), *volume, *pitch)
            }
            MobEvent::SoundId(id, at, volume, pitch) => server.play(id, Some(*at), *volume, *pitch),
            MobEvent::SourcedSound(id, source, at, volume, pitch) => {
                server.play_on(source.index(), &full_id(id), Some(*at), *volume, *pitch)
            }
            MobEvent::SourcedSoundId(id, source, at, volume, pitch) => {
                server.play_on(source.index(), id, Some(*at), *volume, *pitch)
            }
            _ => {}
        }
    }
    let captured = server.capture.take().unwrap();
    // The packet carries the category: the client plays it there.
    for sound in &captured {
        remote.play_on_seeded(
            sound.source,
            &sound.event,
            Some(sound.position),
            sound.volume,
            sound.pitch,
            42,
        );
    }
    assert_eq!(remote.heard.values().sum::<u32>() as usize, captured.len());
    assert_eq!(server.heard, remote.heard);
    assert!(
        captured
            .iter()
            .all(|sound| !sound.event.contains("minecraft:minecraft:"))
    );
    captured
}
fn ambient(m: &mut Mob, w: &MobWorld) -> Vec<String> {
    let mut events = vec![];
    crate::mobs::ai::ambient_sound(m, w, &mut events);
    ids(&events)
}
fn steps(m: &mut Mob, w: &MobWorld) -> Vec<String> {
    let mut events = vec![];
    m.movement_emission(w, Vec3::new(2.0, 0.0, 0.0), &mut events);
    ids(&events)
}
fn hit(m: &mut Mob, amount: f32) -> Vec<String> {
    let mut fixture = crate::health::TestLevel::new(0);
    assert!(m.damage(
        &mut fixture.level(),
        amount,
        Damage::of(DamageKind::Generic)
    ));
    ids(&std::mem::take(&mut m.outbox))
}

/// `Entity.playSound` plays on the entity's own `getSoundSource`, whatever the
/// sound's name: a block's step sound (`Entity.playStepSound`), a hurt voice
/// (`LivingEntity.playHurtSound`) and the fire hiss
/// (`Entity.playEntityOnFireExtinguishedSound`). `Rabbit.getSoundSource`
/// makes a killer bunny hostile.
#[test]
fn a_mobs_steps_voice_and_hiss_play_on_its_own_sound_source() {
    fixture("minecraft:villager", serde_json::json!({}), |w, types| {
        let sources = |events: &[MobEvent]| -> Vec<(String, &'static str)> {
            captured(events)
                .into_iter()
                .map(|sound| (sound.event, crate::settings::SOUND_SOURCES[sound.source]))
                .collect()
        };
        let stone = |source| vec![("minecraft:block.stone.step".to_owned(), source)];
        for (id, source) in [
            ("minecraft:villager", "neutral"),
            ("minecraft:creeper", "hostile"),
        ] {
            let mut m = mob(types, id);
            let mut events = vec![];
            m.movement_emission(w, Vec3::new(2.0, 0.0, 0.0), &mut events);
            assert_eq!(sources(&events), stone(source), "{id}");
        }
        let mut bunny = mob(types, "minecraft:rabbit");
        bunny.extra.variant = crate::mobs::rabbit::EVIL;
        let mut fixture = crate::health::TestLevel::new(0);
        assert!(bunny.damage(&mut fixture.level(), 1.0, Damage::of(DamageKind::Generic)));
        assert_eq!(
            sources(&std::mem::take(&mut bunny.outbox)),
            [("minecraft:entity.rabbit.hurt".to_owned(), "hostile")]
        );
        let mut zombie = mob(types, "minecraft:zombie");
        zombie.fire_ticks = 40;
        zombie.extinguish_fire();
        assert_eq!(
            sources(&std::mem::take(&mut zombie.outbox)),
            [(
                "minecraft:entity.generic.extinguish_fire".to_owned(),
                "hostile"
            )]
        );
    });
}

#[test]
fn entity_sounds_inherit_template_ambient_and_stone_footsteps() {
    fixture(
        "minecraft:wandering_trader",
        serde_json::json!({}),
        |w, types| {
            let mut m = mob(types, "bird:vulture");
            assert_eq!(
                ambient(&mut m, w),
                ["minecraft:entity.wandering_trader.ambient"]
            );
        },
    );
    fixture("minecraft:villager", serde_json::json!({}), |w, types| {
        let mut template = mob(types, "minecraft:villager");
        let mut content = mob(types, "bird:vulture");
        assert_eq!(steps(&mut template, w), ["minecraft:block.stone.step"]);
        assert_eq!(steps(&mut content, w), ["minecraft:block.stone.step"]);
        content.extra.flag2 = true;
        template.extra.flag2 = true;
        assert_eq!(
            ambient(&mut content, w),
            ["minecraft:entity.villager.trade"]
        );
        assert_eq!(
            ambient(&mut template, w),
            ["minecraft:entity.villager.trade"]
        );
    });
}
#[test]
fn entity_sounds_override_each_trigger_with_exact_full_ids() {
    fixture(
        "minecraft:wandering_trader",
        serde_json::json!({"ambient":"bird:entity.vulture.ambient","hurt":"bird:hurt","death":"bird:death","step":"bird:step"}),
        |w, types| {
            assert_eq!(
                ambient(&mut mob(types, "bird:vulture"), w),
                ["bird:entity.vulture.ambient"]
            );
            assert_eq!(hit(&mut mob(types, "bird:vulture"), 1.0), ["bird:hurt"]);
            assert_eq!(hit(&mut mob(types, "bird:vulture"), 1000.0), ["bird:death"]);
            assert_eq!(steps(&mut mob(types, "bird:vulture"), w), ["bird:step"]);
        },
    );
}
#[test]
fn entity_sounds_mute_all_four_without_emitting_sound_events() {
    fixture(
        "minecraft:villager",
        serde_json::json!({"ambient":"none","hurt":"none","death":"none","step":"none"}),
        |w, types| {
            assert!(ambient(&mut mob(types, "bird:vulture"), w).is_empty());
            assert!(hit(&mut mob(types, "bird:vulture"), 1.0).is_empty());
            assert!(hit(&mut mob(types, "bird:vulture"), 1000.0).is_empty());
            assert!(steps(&mut mob(types, "bird:vulture"), w).is_empty());
        },
    );
}
#[test]
fn entity_sounds_partial_override_keeps_other_template_slots() {
    fixture(
        "minecraft:wandering_trader",
        serde_json::json!({"hurt":"bird:hurt"}),
        |w, types| {
            assert_eq!(
                ambient(&mut mob(types, "bird:vulture"), w),
                ["minecraft:entity.wandering_trader.ambient"]
            );
            assert_eq!(hit(&mut mob(types, "bird:vulture"), 1.0), ["bird:hurt"]);
            assert_eq!(
                hit(&mut mob(types, "bird:vulture"), 1000.0),
                ["minecraft:entity.wandering_trader.death"]
            );
            assert_eq!(
                steps(&mut mob(types, "bird:vulture"), w),
                ["minecraft:block.stone.step"]
            );
        },
    );
}
#[test]
fn entity_sounds_explicit_minecraft_id_is_not_prefixed_twice() {
    fixture(
        "minecraft:villager",
        serde_json::json!({"ambient":"minecraft:entity.wandering_trader.ambient"}),
        |w, types| {
            assert_eq!(
                ambient(&mut mob(types, "bird:vulture"), w),
                ["minecraft:entity.wandering_trader.ambient"]
            );
        },
    );
}

#[test]
fn entity_sounds_step_only_override_and_mute_preserve_ambient() {
    for step in ["bird:step", "none"] {
        fixture(
            "minecraft:villager",
            serde_json::json!({"step":step}),
            |w, types| {
                assert_eq!(
                    ambient(&mut mob(types, "bird:vulture"), w),
                    ["minecraft:entity.villager.ambient"]
                );
                let heard = steps(&mut mob(types, "bird:vulture"), w);
                if step == "none" {
                    assert!(heard.is_empty());
                } else {
                    assert_eq!(heard, ["bird:step"]);
                }
            },
        );
    }
}

#[test]
fn entity_sounds_malformed_row_reports_entity_id() {
    for sounds in [serde_json::json!({"hurt":42}), serde_json::Value::Null] {
        let row = serde_json::json!({"sounds":sounds});
        let error = Sounds::load("bird:vulture", &row).unwrap_err().to_string();
        assert!(error.contains("bird:vulture"), "{error}");
        let dir = tempfile::tempdir().unwrap();
        let mut row = row;
        row["template"] = serde_json::json!("minecraft:villager");
        std::fs::write(
            dir.path().join("entity-types.json"),
            serde_json::to_vec(&serde_json::json!({"bird:vulture":row})).unwrap(),
        )
        .unwrap();
        let attributes =
            horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
                "data_version": horizon_world::DATA_VERSION,
                "attributes": [],
                "entities": {},
            }))
            .unwrap();
        let Err(error) = MobTypes::load_for_server(dir.path(), &attributes) else {
            panic!("malformed sounds were admitted by the entity loader");
        };
        assert!(error.to_string().contains("bird:vulture"), "{error}");
    }
    assert!(Sounds::load("bird:vulture", &serde_json::json!({})).is_ok());
}

fn synthetic_mob_types(rows: serde_json::Value) -> MobTypes {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("entity-types.json"),
        serde_json::to_vec(&rows).unwrap(),
    )
    .unwrap();
    let attributes = horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
        "data_version": horizon_world::DATA_VERSION,
        "attributes": [],
        "entities": {},
    }))
    .unwrap();
    MobTypes::load_for_server(dir.path(), &attributes).unwrap()
}

#[test]
fn entity_sounds_declared_step_plays_at_its_volume_and_pitch() {
    let types = synthetic_mob_types(serde_json::json!({
        "bird:tuned": {
            "template": "minecraft:cow",
            "sounds": {
                "step": {"sound": "bird:step", "volume": 1.0, "pitch": 0.8}
            }
        },
        "bird:plain": {
            "template": "minecraft:cow",
            "sounds": {"step": "bird:step"}
        },
        "bird:muted": {
            "template": "minecraft:cow",
            "sounds": {"step": "none"}
        },
        "minecraft:cow": {}
    }));
    assert!(matches!(
        types.types["bird:tuned"].sound_overrides.step,
        StepSelection::Id("bird:step", v, p) if v == 1.0 && p == 0.8
    ));
    assert!(matches!(
        types.types["bird:plain"].sound_overrides.step,
        StepSelection::Id("bird:step", v, p) if v == 0.15 && p == 1.0
    ));
    assert!(matches!(
        types.types["bird:muted"].sound_overrides.step,
        StepSelection::Mute
    ));
    assert!(matches!(
        types.types["minecraft:cow"].sound_overrides.step,
        StepSelection::Inherit
    ));

    // When prepared resources are present, verify end-to-end step emission through movement_emission.
    fixture(
        "minecraft:villager",
        serde_json::json!({"step": {"sound": "bird:step", "volume": 1.0, "pitch": 0.8}}),
        |w, types| {
            let mut tuned = mob(types, "bird:vulture");
            let mut events = vec![];
            tuned.movement_emission(w, Vec3::new(2.0, 0.0, 0.0), &mut events);
            let heard = captured(&events);
            assert_eq!(heard.len(), 1);
            assert_eq!(heard[0].event, "bird:step");
            assert_eq!(heard[0].volume, 1.0);
            assert_eq!(heard[0].pitch, 0.8);

            let mut template = mob(types, "minecraft:villager");
            let mut events = vec![];
            template.movement_emission(w, Vec3::new(2.0, 0.0, 0.0), &mut events);
            let heard = captured(&events);
            assert_eq!(heard.len(), 1);
            assert_eq!(heard[0].event, "minecraft:block.stone.step");
        },
    );
}

#[test]
fn entity_sounds_declared_volume_and_voice_pitch_reach_ambient_hurt_and_death() {
    use horizon_core::random::{EntityRandom, LegacyRandom, RandomSource};

    let types = synthetic_mob_types(serde_json::json!({
        "bird:tuned": {
            "template": "minecraft:cow",
            "sounds": {
                "ambient": "bird:ambient",
                "hurt": "bird:hurt",
                "death": "bird:death",
                "volume": 0.25,
                "voice_pitch": 0.5
            }
        },
        "bird:zv": {
            "template": "minecraft:zombie_villager",
            "sounds": {
                "voice_pitch": 0.5
            }
        },
        "bird:ghast": {
            "template": "minecraft:happy_ghast",
            "sounds": {
                "voice_pitch": 0.7
            }
        },
        "minecraft:cow": {}
    }));

    // Adult tuned mob: ambient voice uses declared volume 0.25 and pitch centered at 0.5.
    let mut adult = mob(&types, "bird:tuned");
    adult.random = EntityRandom::own(LegacyRandom::new(12345));
    let mut expected_rng = LegacyRandom::new(12345);
    let expected_pitch = (expected_rng.next_float() - expected_rng.next_float()) * 0.2 + 0.5;
    let mut events = vec![];
    adult.voice("bird:ambient", &mut events);
    let heard = captured(&events);
    assert_eq!(heard.len(), 1);
    assert_eq!(heard[0].event, "bird:ambient");
    assert_eq!(heard[0].volume, 0.25);
    assert_eq!(heard[0].pitch, expected_pitch);

    // Baby tuned mob: baby factor 1.5 * base 0.5 = 0.75.
    let mut baby = mob(&types, "bird:tuned");
    baby.extra.age = -24_000;
    baby.random = EntityRandom::own(LegacyRandom::new(12345));
    let mut expected_rng = LegacyRandom::new(12345);
    let expected_baby_pitch =
        (expected_rng.next_float() - expected_rng.next_float()) * 0.2 + 1.5 * 0.5;
    let mut events = vec![];
    baby.voice("bird:ambient", &mut events);
    let heard = captured(&events);
    assert_eq!(heard.len(), 1);
    assert_eq!(heard[0].pitch, expected_baby_pitch);

    // Zombie villager baby factor 2.0 * base 0.5 = 1.0.
    let mut zv = mob(&types, "bird:zv");
    zv.extra.age = -24_000;
    zv.random = EntityRandom::own(LegacyRandom::new(77));
    let mut expected_rng = LegacyRandom::new(77);
    let expected_zv_pitch =
        (expected_rng.next_float() - expected_rng.next_float()) * 0.2 + 2.0 * 0.5;
    assert_eq!(zv.voice_pitch(), expected_zv_pitch);

    // Happy ghast returns declared base directly.
    let mut ghast = mob(&types, "bird:ghast");
    assert_eq!(ghast.voice_pitch(), 0.7);

    // Hurt and death sounds also carry declared volume 0.25.
    let mut hurt_mob = mob(&types, "bird:tuned");
    let mut level = crate::health::TestLevel::new(0);
    assert!(hurt_mob.damage(&mut level.level(), 1.0, Damage::of(DamageKind::Generic)));
    let hurt_heard = captured(&std::mem::take(&mut hurt_mob.outbox));
    assert_eq!(hurt_heard.len(), 1);
    assert_eq!(hurt_heard[0].event, "bird:hurt");
    assert_eq!(hurt_heard[0].volume, 0.25);

    let mut death_mob = mob(&types, "bird:tuned");
    assert!(death_mob.damage(&mut level.level(), 1000.0, Damage::of(DamageKind::Generic)));
    let death_heard = captured(&std::mem::take(&mut death_mob.outbox));
    assert_eq!(death_heard.len(), 1);
    assert_eq!(death_heard[0].event, "bird:death");
    assert_eq!(death_heard[0].volume, 0.25);

    // Undeclared cow keeps vanilla 0.4 volume and 1.0 base pitch.
    let mut cow = mob(&types, "minecraft:cow");
    cow.random = EntityRandom::own(LegacyRandom::new(12345));
    let mut expected_rng = LegacyRandom::new(12345);
    let expected_cow_pitch = (expected_rng.next_float() - expected_rng.next_float()) * 0.2 + 1.0;
    let mut events = vec![];
    cow.voice(cow.kind.sounds[0], &mut events);
    let cow_heard = captured(&events);
    assert_eq!(cow_heard.len(), 1);
    assert_eq!(cow_heard[0].volume, 0.4);
    assert_eq!(cow_heard[0].pitch, expected_cow_pitch);
}

/// Mob.playHurtSound resets its timer even when getHurtSoundForDamage
/// returns null. makeSound then skips the voice pitch draws.
#[test]
fn a_muted_hurt_resets_the_ambient_clock_and_leaves_pitch_and_death_alone() {
    use horizon_core::random::{EntityRandom, LegacyRandom, RandomSource};
    let types = synthetic_mob_types(serde_json::json!({
        "bird:quiet": {
            "template": "minecraft:cow",
            "sounds": {"hurt":"bird:ouch","death":"bird:dead","ambient_interval":120}
        }
    }));
    let mut items = crate::items::Items::empty();
    items.bind_damage_registry(
        vec!["minecraft:generic".into()],
        [(
            "minecraft:no_hurt_sound".into(),
            ["minecraft:generic".into()].into(),
        )]
        .into(),
    );
    let mut world = crate::health::TestLevel::new(0);
    let mut level = world.level_with(&items);
    let mut cow = mob(&types, "bird:quiet");
    cow.random = EntityRandom::own(LegacyRandom::new(42));
    let source = Damage::of(DamageKind::Generic);
    assert!(cow.damage(&mut level, 1.0, source));
    assert_eq!(cow.ambient_timer, -120);
    assert!(ids(&cow.outbox).is_empty());
    // java.util.Random(42).nextFloat()
    assert_eq!(cow.random.next_float(), 0.727_563_7);
    // A fresh target avoids the first hit's damage cooldown.
    let mut dying = mob(&types, "bird:quiet");
    assert!(dying.damage(&mut level, 100.0, source));
    assert_eq!(ids(&dying.outbox), ["bird:dead"]);
}

#[test]
fn entity_sounds_declared_interval_replaces_template_and_wraps_as_java_int() {
    let types = synthetic_mob_types(serde_json::json!({
        "bird:slow": {
            "template": "minecraft:cow",
            "sounds": {"ambient_interval": 200}
        },
        "bird:min": {
            "template": "minecraft:happy_ghast",
            "sounds": {"ambient_interval": i32::MIN}
        },
        "bird:max": {
            "template": "minecraft:happy_ghast",
            "sounds": {"ambient_interval": i32::MAX}
        },
        "bird:neg": {
            "template": "minecraft:cow",
            "sounds": {"ambient_interval": -5}
        },
        "bird:zero": {
            "template": "minecraft:cow",
            "sounds": {"ambient_interval": 0}
        },
        "minecraft:cow": {}
    }));
    assert_eq!(types.types["bird:slow"].ambient_interval, 200);
    assert_eq!(types.types["minecraft:cow"].ambient_interval, 120);

    for (id, interval) in [
        ("bird:min", i32::MIN),
        ("bird:max", i32::MAX),
        ("bird:neg", -5),
        ("bird:zero", 0),
    ] {
        let mut m = mob(&types, id);
        assert_eq!(m.ambient_interval(), interval);
        // Ridden happy ghast multiplies by 6 with wrapping.
        if m.species() == crate::mobs::Species::HappyGhast {
            m.rider = Some(crate::mobs::equine::Rider::default());
            assert_eq!(m.ambient_interval(), interval.wrapping_mul(6));
        }
        // Damage resets ambient_timer with wrapping negation.
        let mut level = crate::health::TestLevel::new(0);
        let expected_reset = m.ambient_interval().wrapping_neg();
        assert!(m.damage(&mut level.level(), 1.0, Damage::of(DamageKind::Generic)));
        assert_eq!(m.ambient_timer, expected_reset);
    }
}
