use super::*;
use crate::{items::ItemStack, mod_content::ContentMod};
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
};

fn resources() -> &'static std::path::Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client/26.4.1");
        let scratch = std::env::temp_dir().join(format!("fresh-farming-{}", std::process::id()));
        let dir = scratch.join("mod");
        let mut files = vec![(
            "horizon-mod.toml".to_owned(),
            "id = \"fieldtest\"\nname = \"Field test\"\nversion = \"1.0\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n".to_owned(),
        )];
        for (id, template) in [
            ("soil", "farmland"),
            ("grain", "wheat"),
            ("roots", "beetroots"),
            ("flower", "torchflower_crop"),
            ("pod", "pitcher_crop"),
            ("fake_crop", "stone"),
        ] {
            files.push((
                format!("data/fieldtest/horizon/block/{id}.json"),
                format!(r#"{{"template":"minecraft:{template}"}}"#),
            ));
        }
        files.push((
            "data/minecraft/tags/item/villager_plantable_seeds.json".into(),
            r#"{"replace":true,"values":["fieldtest:grain","fieldtest:roots","fieldtest:seeds","minecraft:stick"]}"#.into(),
        ));
        files.push((
            "data/fieldtest/horizon/item/seeds.json".into(),
            r#"{"template":"minecraft:wheat_seeds","block":"fieldtest:grain"}"#.into(),
        ));
        for (name, text) in files {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let package = horizon_mod_package::Package::read(&dir).unwrap();
        let content = horizon_mod_package::Content::read(&dir, &package.manifest).unwrap();
        let out = scratch.join("resources");
        crate::mod_content::build(&base, std::path::Path::new(""), &[ContentMod { id: "fieldtest".into(), content, jars: Vec::new() }], &out, &horizon_mod_package::enabled::EnabledMods::new([("fieldtest".into(), mod_api::Side::Both)]))
            .unwrap();
        out
    })
}

fn farmer(types: &super::super::MobTypes) -> Mob {
    let mut m = Mob::new(
        1,
        Arc::new(types.types["minecraft:villager"].clone()),
        Vec3::new(0.5, 1.0, 0.5),
        0.0,
    );
    super::super::villager::set_profession(
        &mut m,
        horizon_client::mobs::villager::profession_table(),
        5,
    );
    m
}

fn harvest() -> B {
    B::HarvestFarmland {
        t: timed(60, 60),
        next_ok: 0,
        target: None,
        valid: Vec::new(),
        worked: 0,
    }
}

fn put(
    world: &mut crate::world::World,
    x: i32,
    y: i32,
    state: horizon_world::registry::BlockStateId,
) {
    if !world.chunks.contains_key(&(x >> 4, 0)) {
        world
            .chunks
            .insert((x >> 4, 0), Arc::new(crate::chunk::Chunk::empty(x >> 4, 0)));
    }
    world.set(x, y, 0, state).unwrap();
}

#[test]
#[ignore = "daily"]
fn mod_farmland_is_a_secondary_site_and_farming_target() {
    assert!(super::super::world::with_resource_test_world(
        resources(),
        &[],
        true,
        true,
        |world, reg| {
            put(world, 0, 0, reg.default_state("fieldtest:soil").unwrap());
        },
        |w, types| {
            let mut m = farmer(types);
            sense_secondary(&mut m, w);
            assert_eq!(
                mem(&mut m).secondary_job_site.value(),
                Some(vec![[0, 0, 0]])
            );
            let mut test_level = crate::health::TestLevel::new(11);
            let level = &mut test_level.level();
            let mut events = Vec::new();
            let mut cx = Bx {
                w,
                level,
                events: &mut events,
                now: 1000,
                delta: 1,
                refresh: false,
            };
            assert!(harvest().try_start(&mut m, &mut cx));
            let mut denied = w.clone();
            denied.mob_griefing = false;
            mem(&mut m).look_target.clear();
            mem(&mut m).walk_target.clear();
            cx.w = &denied;
            assert!(!harvest().try_start(&mut m, &mut cx));
        }
    ));
}

#[test]
#[ignore = "daily"]
fn mod_crops_are_harvested_only_at_their_vanilla_templates_max_age() {
    assert!(super::super::world::with_resource_test_world(
        resources(),
        &[],
        true,
        true,
        |world, reg| {
            for (x, block, age) in [
                (0, "grain", "6"),
                (1, "grain", "7"),
                (2, "roots", "3"),
                (3, "flower", "1"),
                (4, "pod", "4"),
            ] {
                let mut state = reg
                    .state(reg.default_state(&format!("fieldtest:{block}")).unwrap())
                    .unwrap()
                    .clone();
                state.properties.insert("age".into(), age.into());
                put(world, x, 1, reg.resolve(&state).unwrap());
            }
            put(
                world,
                5,
                1,
                reg.default_state("fieldtest:fake_crop").unwrap(),
            );
        },
        |w, types| {
            let mut m = farmer(types);
            let mut test_level = crate::health::TestLevel::new(12);
            let level = &mut test_level.level();
            let mut events = Vec::new();
            for (x, ripe) in [
                (0, false),
                (1, true),
                (2, true),
                (3, false),
                (4, false),
                (5, false),
            ] {
                events.clear();
                harvest_tick(
                    &mut m,
                    &mut Bx {
                        w,
                        level,
                        events: &mut events,
                        now: 1000,
                        delta: 1,
                        refresh: false,
                    },
                    &mut 0,
                    &mut Some([x, 1, 0]),
                    &mut Vec::new(),
                );
                // `destroyBlock(pos, true, villager)`: named, and no `LivingDestroyBlockEvent`.
                assert_eq!(events.iter().any(|e| matches!(e, MobEvent::BreakBlock { pos, drop: true, by: None, breaker: Some(_) } if *pos == [x, 1, 0])), ripe, "x={x}");
            }
        }
    ));
}

#[test]
#[ignore = "daily"]
fn farmer_plants_a_declared_items_block() {
    assert!(super::super::world::with_resource_test_world(
        resources(),
        &[],
        true,
        true,
        |world, reg| put(world, 0, 0, reg.default_state("fieldtest:soil").unwrap()),
        |w, types| {
            let mut m = farmer(types);
            super::super::villager::ext_mut(&mut m).inventory =
                vec![ItemStack::new("fieldtest:seeds", 2)];
            let mut test_level = crate::health::TestLevel::new(13);
            let level = &mut test_level.level();
            let mut events = Vec::new();
            harvest_tick(
                &mut m,
                &mut Bx {
                    w,
                    level,
                    events: &mut events,
                    now: 1000,
                    delta: 1,
                    refresh: false,
                },
                &mut 0,
                &mut Some([0, 1, 0]),
                &mut Vec::new(),
            );
            let expected = w.registry.default_state("fieldtest:grain").unwrap();
            assert!(events.iter().any(
                |e| matches!(e, MobEvent::SetBlock { pos: [0, 1, 0], state } if *state == expected)
            ));
            assert_eq!(
                super::super::villager::ext(&m).unwrap().inventory[0].count,
                1
            );
        }
    ));
}

#[test]
#[ignore = "daily"]
fn farming_uses_the_first_tagged_block_item_and_consumes_one_seed() {
    assert!(super::super::world::with_resource_test_world(
        resources(),
        &[],
        true,
        true,
        |world, reg| {
            for x in 0..=1 {
                put(world, x, 0, reg.default_state("fieldtest:soil").unwrap());
            }
        },
        |w, types| {
            let mut m = farmer(types);
            let inventory = &mut super::super::villager::ext_mut(&mut m).inventory;
            *inventory = vec![
                ItemStack::new("minecraft:wheat_seeds", 2),
                ItemStack::new("minecraft:stick", 2),
                ItemStack::new("fieldtest:flower", 2),
                ItemStack::new("fieldtest:roots", 1),
                ItemStack::new("fieldtest:grain", 2),
            ];
            let mut test_level = crate::health::TestLevel::new(13);
            let level = &mut test_level.level();
            let mut events = Vec::new();
            harvest_tick(
                &mut m,
                &mut Bx {
                    w,
                    level,
                    events: &mut events,
                    now: 1000,
                    delta: 1,
                    refresh: false,
                },
                &mut 0,
                &mut Some([0, 1, 0]),
                &mut Vec::new(),
            );
            let planted = events.iter().find_map(|e| match e {
                MobEvent::SetBlock { state, .. } => {
                    Some(w.registry.state(*state).unwrap().name.as_str())
                }
                MobEvent::SetBlockName { name, .. } => Some(*name),
                _ => None,
            });
            assert_eq!(planted, Some("fieldtest:roots"));
            let inventory = &super::super::villager::ext(&m).unwrap().inventory;
            assert_eq!(
                inventory
                    .iter()
                    .filter(|s| s.count > 0)
                    .map(|s| (&*s.item, s.count))
                    .collect::<Vec<_>>(),
                vec![
                    ("minecraft:wheat_seeds", 2),
                    ("minecraft:stick", 2),
                    ("fieldtest:flower", 2),
                    ("fieldtest:grain", 2)
                ]
            );
            events.clear();
            harvest_tick(
                &mut m,
                &mut Bx {
                    w,
                    level,
                    events: &mut events,
                    now: 1001,
                    delta: 1,
                    refresh: false,
                },
                &mut 0,
                &mut Some([1, 1, 0]),
                &mut Vec::new(),
            );
            let expected = w.registry.default_state("fieldtest:grain").unwrap();
            assert!(events.iter().any(
                |e| matches!(e, MobEvent::SetBlock { pos: [1, 1, 0], state } if *state == expected)
            ));
            assert_eq!(
                super::super::villager::ext(&m)
                    .unwrap()
                    .inventory
                    .last()
                    .unwrap()
                    .count,
                1
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(
                        e,
                        MobEvent::SourcedSound(
                            "item.crop.plant",
                            mod_api::SoundSource::Blocks,
                            _,
                            1.0,
                            1.0
                        )
                    ))
                    .count(),
                1
            );
        }
    ));
}

#[test]
#[ignore = "tools/test_villager_farming_parity.py supplies the vanilla oracle"]
fn vanilla_farming_classification_matches_the_oracle() {
    let path = std::env::var_os("HORIZON_FARMING_ORACLE").expect("vanilla oracle output");
    let rows: Vec<(u32, Vec<bool>)> = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| {
            let mut fields = line.split_whitespace();
            (
                fields.next().unwrap().parse().unwrap(),
                fields.map(|f| f.parse().unwrap()).collect(),
            )
        })
        .collect();
    assert!(!rows.is_empty());
    assert!(super::super::world::with_built_test_world(
        &[],
        |world, _| {
            for (x, (state, _)) in rows.iter().enumerate() {
                put(
                    world,
                    x as i32,
                    0,
                    horizon_world::registry::BlockStateId(*state),
                );
            }
        },
        |w, _| {
            for (x, (state, expected)) in rows.iter().enumerate() {
                let p = [x as i32, 0, 0];
                assert_eq!(
                    vec![
                        super::super::villager::crop(w, p),
                        super::super::villager::ripe_crop(w, p),
                        farmland_valid(w, [p[0], 1, 0])
                    ],
                    *expected,
                    "state={state}"
                );
            }
        }
    ));
}

/// `UseBonemeal.tick`: the repick is the grow tick's own draws
/// (`pickNextTarget` right after `growCrop`), applied by `bonemeal_grown`
/// in the same call -- the crop, its target and the next work cycle are set
/// before any later draw, not on the next tick.
#[test]
#[ignore = "daily"]
fn bonemeal_repick_is_applied_by_the_grow_call_with_that_ticks_draws() {
    use horizon_core::random::RandomSource as _;
    let valids = [[-1, 1, -1], [0, 1, 0], [1, 1, 1]];
    let ran = super::super::world::with_built_test_world(
        &[],
        |world, reg| {
            for p in valids {
                if !world.chunks.contains_key(&(p[0] >> 4, p[2] >> 4)) {
                    world.chunks.insert(
                        (p[0] >> 4, p[2] >> 4),
                        Arc::new(crate::chunk::Chunk::empty(p[0] >> 4, p[2] >> 4)),
                    );
                }
                world
                    .set(
                        p[0],
                        p[1],
                        p[2],
                        reg.default_state("minecraft:wheat").unwrap(),
                    )
                    .unwrap();
            }
        },
        |w, types| {
            let mut m = farmer(types);
            init(&mut m, 1000, 1000, 5);
            let center = block_of(m.position);
            let mut random = super::super::world::level_random(7);
            let crop = pick_bonemeal_crop_at(center, &mut random, |p| bonemeal_valid(w, p));
            // The reservoir over the level random from the same seed, in
            // `pickNextTarget`'s visiting order: the pick consumed exactly
            // those draws, at the head of the stream.
            let mut manual = super::super::world::level_random(7);
            let mut expected = None;
            for (i, p) in valids.iter().enumerate() {
                if manual.next_int_bound(i as i32 + 1).unwrap() == 0 {
                    expected = Some(*p);
                }
            }
            assert_eq!(crop, expected);
            assert_eq!(random.next_long(), manual.next_long());
            let crop = crop.expect("three valid crops");
            bonemeal_grown(&mut m, 2000, Some(crop));
            fn find_bonemeal(b: &B) -> Option<(i64, Option<[i32; 3]>)> {
                match b {
                    B::UseBonemeal {
                        next_work, crop, ..
                    } => Some((*next_work, *crop)),
                    B::Gate(g) => g.kids.iter().find_map(|k| find_bonemeal(&k.0)),
                    _ => None,
                }
            }
            let entry = brain_mut(&mut m)
                .list
                .iter()
                .find_map(|e| find_bonemeal(&e.b))
                .expect("the farmer's UseBonemeal");
            assert_eq!(entry, (2040, Some(crop)), "repicked and retimed at once");
            assert_eq!(
                mem(&mut m).walk_target.value(),
                Some(WalkTarget::block(crop, 0.5, 1)),
                "the new crop is the target without a tick"
            );
        },
    );
    assert!(ran, "vanilla data is missing");
}

#[test]
#[ignore = "daily"]
fn planting_posts_block_place_with_villager_and_crop_state() {
    let ran = super::super::world::with_built_test_world(
        &[],
        |world, reg| {
            put(
                world,
                0,
                0,
                reg.default_state("minecraft:farmland").unwrap(),
            );
        },
        |w, types| {
            let mut m = farmer(types);
            super::super::villager::ext_mut(&mut m).inventory =
                vec![ItemStack::new("minecraft:wheat_seeds", 1)];
            let mut test_level = crate::health::TestLevel::new(13);
            let mut events = Vec::new();
            harvest_tick(
                &mut m,
                &mut Bx {
                    w,
                    level: &mut test_level.level(),
                    events: &mut events,
                    now: 1000,
                    delta: 1,
                    refresh: false,
                },
                &mut 0,
                &mut Some([0, 1, 0]),
                &mut Vec::new(),
            );
            let wheat = w.registry.default_state("minecraft:wheat").unwrap();
            let posted: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    MobEvent::GameEvent {
                        event,
                        at,
                        source,
                        state,
                    } => Some((*event, *at, *source, *state)),
                    _ => None,
                })
                .collect();
            assert_eq!(
                posted,
                vec![("minecraft:block_place", [0.5, 1.5, 0.5], 1, wheat)]
            );
        },
    );
    // Without the vanilla data under .local/horizon-client the world cannot be built: the test has nothing to check.
    assert!(ran, "vanilla data is missing");
}
