//! A general entity type's declared spawn category (#20595): a mod's monster is counted as a
//! monster by the natural spawning caps (`NaturalSpawner.createState`) and answered as one by
//! `entity_classification` (`EntityType.getCategory`); a `Misc` type is counted nowhere.
use super::*;
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::chunk::Chunk;
use horizon_client::mobs::spawn_selection::{Category, SpawnPlayer, SpawnState};
use mod_api::{
    GeneralEntityCategory, GeneralSavePolicy, Hooks, MobCategory, Registrar, SpawnLimits,
};
use std::sync::Arc;

/// Declares one type per category: `mymod:raider` a monster, `mymod:deer` a creature,
/// `mymod:eel` a water creature and `mymod:robot` miscellaneous.
struct Declare;

const TYPES: [(&str, GeneralEntityCategory); 4] = [
    ("raider", GeneralEntityCategory::Monster),
    ("deer", GeneralEntityCategory::Creature),
    ("eel", GeneralEntityCategory::WaterCreature),
    ("robot", GeneralEntityCategory::Misc),
];

#[mod_api::__subscriptions]
impl Hooks for Declare {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        for (path, category) in TYPES {
            r.declare_general_entity(
                path,
                category,
                0.6,
                1.8,
                GeneralSavePolicy::Save,
                true,
                8,
                3,
                1,
                &[],
            )
            .unwrap();
        }
    }
}

/// A server game with the four types declared and chunk (0, 0) loaded, as the general tick
/// tests build theirs.
fn with_types(test: impl FnOnce(&mut Game<'_>)) {
    mod_platform::__private::initialize().expect("test registration requires the mod API runtime");
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Registration);
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("mymod", Box::new(Declare))].into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(crate::game::Dim::Overworld);
            game.build_registries();
            game.reset_entity_residency();
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let _world = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
            test(game)
        })
    });
}

/// Loads `count` rows of `mymod:<path>` in chunk (0, 0) and answers their ids.
fn load(game: &mut Game<'_>, path: &str, count: i32, first_uuid: i32) -> Vec<u32> {
    let kind = format!("mymod:{path}");
    (0..count)
        .map(|n| {
            let uuid = [first_uuid, n, 7, 11];
            let record = GeneralEntityRecord {
                position: [4.5 + f64::from(n % 8), 64.0, 4.5 + f64::from(n / 8)],
                velocity: [0.0; 3],
                rotation: [0.0, 0.0],
                on_ground: false,
                uuid,
                custom_name: None,
                custom_name_visible: false,
                envelope: GeneralTypeEnvelope {
                    type_key: kind.clone(),
                    payload_version: 1,
                    payload_bytes: Vec::new(),
                },
                passengers: Vec::new(),
                base: Default::default(),
            };
            game.load_listed(&kind, None, None, record.to_tag())
                .unwrap();
            game.resident_entities
                .general
                .rows
                .iter()
                .find(|row| row.uuid == uuid)
                .unwrap()
                .id
        })
        .collect()
}

/// The spawn state and categories the level's next natural pass reads, over vanilla's 289
/// spawnable chunks, with one player in chunk (0, 0) and the level's own entities counted.
fn next_pass(game: &Game<'_>) -> (SpawnState, Vec<Category>) {
    let level = game.natural_level();
    let catalog = crate::game::general::general_type_catalog();
    let counted = game.natural_counted(&catalog);
    let player = vec![SpawnPlayer {
        position: [8.0, 64.0, 8.0],
        spectator: false,
    }];
    let state = game.natural_spawn_state(&level, 289, player, Default::default(), &counted);
    let categories = game.natural_categories(&state);
    (state, categories)
}

/// The mod's monsters fill the monster cap: each counts once under `Monster`, the creature and
/// water creature under theirs, the miscellaneous robot nowhere. With the level's monster
/// limit at the raiders' count no monster spawns on the next pass; one more lets them back.
/// A general row is no `Mob`, so, as vanilla's own non-mob entities, it adds to no player's
/// local cap.
#[test]
#[ignore = "daily"]
fn a_mod_monster_counts_against_the_natural_monster_cap() {
    with_types(|game| {
        game.world.game_time = 400;
        let before = next_pass(game).0.counts().1;
        assert_eq!(before, [0; 8], "an empty level counts nothing");
        load(game, "raider", 5, 1);
        load(game, "deer", 2, 2);
        load(game, "eel", 1, 3);
        load(game, "robot", 4, 4);
        let (mut state, categories) = next_pass(game);
        let counts = state.counts().1;
        // `counts` is in `Category::ALL`'s order.
        let at = |c: Category| Category::ALL.iter().position(|&x| x == c).unwrap();
        assert_eq!(counts[at(Category::Monster)], 5);
        assert_eq!(counts[at(Category::Creature)], 2);
        assert_eq!(counts[at(Category::WaterCreature)], 1);
        assert_eq!(counts[at(Category::Misc)], 0);
        assert_eq!(counts.iter().sum::<i32>(), 8, "{counts:?}");
        assert!(categories.contains(&Category::Monster));
        assert!(state.can_spawn_local(Category::Monster, 0, 0));

        let level = game.level(game.dim.id()).unwrap();
        let five = SpawnLimits {
            monster: 5,
            ..SpawnLimits::VANILLA
        };
        assert!(game.level_set_spawn_limits(level, five));
        let (mut state, categories) = next_pass(game);
        assert!(!categories.contains(&Category::Monster), "{categories:?}");
        // the player's own cap of 5 holds no general row.
        assert!(state.can_spawn_local(Category::Monster, 0, 0));
        assert!(categories.contains(&Category::Creature));
        let six = SpawnLimits {
            monster: 6,
            ..SpawnLimits::VANILLA
        };
        assert!(game.level_set_spawn_limits(level, six));
        assert!(next_pass(game).1.contains(&Category::Monster));
    });
}

/// `entity_classification` answers each general row its type's declared category.
#[test]
#[ignore = "daily"]
fn a_mod_monster_is_classified_as_a_monster() {
    with_types(|game| {
        let epoch = game.native_lifecycle.epoch().unwrap();
        for (uuid, (path, category)) in [
            ("raider", MobCategory::Monster),
            ("deer", MobCategory::Creature),
            ("eel", MobCategory::WaterCreature),
            ("robot", MobCategory::Misc),
        ]
        .into_iter()
        .enumerate()
        {
            let full_id = format!("mymod:{path}");
            let key = game
                .entity_type_keys()
                .into_iter()
                .find(|k| game.entity_type_key_id(*k) == full_id)
                .expect("mod general entity type key");
            assert_eq!(key.category(game), Some(category), "{full_id} via key");
            let id = load(game, path, 1, 20 + uuid as i32)[0];
            assert_eq!(
                game.entity_classification(mod_api::EntityRef::new(epoch, id)),
                Some(category),
                "{path}"
            );
        }
    });
}
