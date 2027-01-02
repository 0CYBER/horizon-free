use super::*;
use crate::mobs::world::level_random;
use horizon_world::loot::{LootData, PackOverlay};

fn test_death(loot: &LootData) -> Death<'_> {
    Death {
        loot,
        damage: None,
        player: None,
        player_killed: false,
        luck: 0.0,
        vehicle: None,
        mob_drops: true,
        world_seed: 0,
        raid_at: false,
        custom_data: None,
        scores: Default::default(),
        nbt: None,
    }
}

/// Mob.getLootTable and LootTable.getRandomItems: a mob's own
/// `DeathLootTable` is rolled instead of its type's, with the level's
/// random when the table has no random sequence (as a pack's tables
/// mostly don't), and with its `DeathLootTableSeed` when set.
#[test]
fn a_mob_drops_its_own_death_loot_table() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("data").exists() {
        return;
    }
    let table = br#"{"type":"minecraft:entity","pools":[{"rolls":1,
            "entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#;
    let packs = [("loot_table/pack:boss".to_owned(), vec![table.to_vec()])];
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let loot = LootData::load(&root, &PackOverlay::new(&packs), &defaults).unwrap();
    let death = test_death(&loot);
    let items = |seed: i64, own: bool| {
        let kind = crate::mobs::sensor_scan_tests::kind();
        let mut m = Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
        if own {
            m.extra.death_loot_table = Some("pack:boss".into());
        }
        m.extra.death_table_seed = seed;
        let mut sequences = RandomSequences::default();
        let (out, _) = die(&mut m, &death, &mut sequences, &mut level_random(7));
        out.into_iter()
            .filter_map(|d| match d {
                Drop::Item(s) => Some(s.item),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(items(0, true), ["minecraft:diamond"]);
    assert_eq!(items(42, true), ["minecraft:diamond"]);
    // Without one, the type's table (a cow's beef and leather).
    assert!(items(0, false).iter().all(|i| i != "minecraft:diamond"));
}

/// The death roll carries `Entity.get(CUSTOM_DATA)` captured on the
/// death (as `mob_loot_entity` projects a live mob), so a
/// `custom_data` partial predicate gates the dying mob's own table:
/// present and matching rolls, mismatched or unprojected does not.
#[test]
fn a_death_roll_reads_custom_data_predicates() {
    let root = std::env::temp_dir().join(format!("drops-custom-data-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("data/minecraft/loot_table");
    std::fs::create_dir_all(&dir).unwrap();
    let table = r#"{"type":"minecraft:entity","pools":[{"rolls":1,
            "condition":{"type":"minecraft:entity_properties","entity":"this",
                "predicate":{"minecraft:predicates":{"minecraft:custom_data":"{h:1b}"}}},
            "entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#;
    std::fs::write(dir.join("test.json"), table).unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let loot = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let rolls_diamond = |custom_data: Option<horizon_core::nbt::Tag>| {
        let death = Death {
            custom_data,
            ..test_death(&loot)
        };
        let kind = crate::mobs::sensor_scan_tests::kind();
        let mut m = Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
        m.extra.death_loot_table = Some("minecraft:test".into());
        let mut sequences = RandomSequences::default();
        let (out, _) = die(&mut m, &death, &mut sequences, &mut level_random(7));
        out.iter()
            .any(|d| matches!(d, Drop::Item(s) if s.item == "minecraft:diamond"))
    };
    let tag = |snbt: &str| Some(horizon_core::nbt::parse_snbt(snbt).unwrap().0);
    assert!(rolls_diamond(tag("{h:1b}")));
    assert!(!rolls_diamond(tag("{h:2b}")));
    assert!(!rolls_diamond(None));
}

/// `LootTable.createStackSplitter` on a death, through `die`, with
/// `table`'s ender pearls.
fn death_pearls(name: &str, modifier: &str) -> Vec<i32> {
    let root = std::env::temp_dir().join(format!("drops-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("data/minecraft/loot_table");
    std::fs::create_dir_all(&dir).unwrap();
    let table = format!(
        r#"{{"type":"minecraft:entity","pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item",
                "name":"minecraft:ender_pearl","modifier":{modifier}}}]}}]}}"#
    );
    std::fs::write(dir.join("test.json"), table).unwrap();
    let items = r#"{"minecraft:ender_pearl":{"minecraft:max_stack_size":16}}"#;
    std::fs::write(root.join("items.json"), items).unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let loot = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let death = test_death(&loot);
    let kind = crate::mobs::sensor_scan_tests::kind();
    let mut m = Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
    m.extra.death_loot_table = Some("minecraft:test".into());
    let mut sequences = RandomSequences::default();
    let (out, _) = die(&mut m, &death, &mut sequences, &mut level_random(7));
    out.into_iter()
        .filter_map(|d| match d {
            Drop::Item(s) if s.item == "minecraft:ender_pearl" => Some(s.count),
            _ => None,
        })
        .collect()
}

/// `RaiderPredicate`'s `has_raid` defaults to false, so a captain-only
/// pool (the pillager's Ominous Bottle) rolls only when no active raid is
/// within 96 blocks of the dying captain. Its own raid doesn't count:
/// `Raider.die` leaves the raid before the loot is rolled.
#[test]
fn a_raid_captain_rolls_no_captain_loot_near_an_active_raid() {
    let root = std::env::temp_dir().join(format!("drops-raid-captain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("data/minecraft/loot_table");
    std::fs::create_dir_all(&dir).unwrap();
    let table = r#"{"type":"minecraft:entity","pools":[{"rolls":1,
            "condition":{"type":"minecraft:entity_properties","entity":"this",
                "predicate":{"minecraft:type_specific/raider":{"is_captain":true}}},
            "entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#;
    std::fs::write(dir.join("captain.json"), table).unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let loot = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let diamonds = |raid_at: bool, raid_id: Option<i32>| {
        let death = Death {
            raid_at,
            ..test_death(&loot)
        };
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:pillager".into();
        kind.species = Species::Pillager;
        let mut m = Mob::new(
            1,
            std::sync::Arc::new(kind),
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        );
        m.extra.raider = Some(Box::default());
        raider::state_mut(&mut m).patrol_leader = true;
        raider::state_mut(&mut m).raid_id = raid_id;
        raider::wear_banner(&mut m);
        m.extra.death_loot_table = Some("minecraft:captain".into());
        let mut sequences = RandomSequences::default();
        let (out, _) = die(&mut m, &death, &mut sequences, &mut level_random(7));
        out.iter()
            .filter(|d| matches!(d, Drop::Item(s) if s.item == "minecraft:diamond"))
            .count()
    };
    // A patrol or outpost captain, and a wave's captain far from its raid.
    assert_eq!(diamonds(false, None), 1);
    assert_eq!(diamonds(false, Some(3)), 1);
    // A wave's captain at its raid, and a patrol captain inside one's radius.
    assert_eq!(diamonds(true, Some(3)), 0);
    assert_eq!(diamonds(true, None), 0);
}

/// A death drop splits at its own `max_stack_size` patch: 12 ender pearls
/// made to stack to 5 drop as 5, 5 and 2.
#[test]
fn a_death_drop_splits_at_its_own_max_stack_size() {
    let pearls = death_pearls(
        "max-stack",
        r#"[{"type":"minecraft:set_count","count":12},
                {"type":"minecraft:set_components","components":{"minecraft:max_stack_size":5}}]"#,
    );
    assert_eq!(pearls, [5, 5, 2]);
}

/// The standard removal patch (`"!minecraft:max_stack_size": {}`) leaves a
/// stack size of 1: three pearls drop one by one.
#[test]
fn a_death_drop_without_a_max_stack_size_drops_one_by_one() {
    let pearls = death_pearls(
        "no-max-stack",
        r#"[{"type":"minecraft:set_count","count":3},
                {"type":"minecraft:set_components","components":{"!minecraft:max_stack_size":{}}}]"#,
    );
    assert_eq!(pearls, [1, 1, 1]);
}

/// A listener of `enchanted_entity_loot` draws from the level's random in
/// the middle of a roll on that random: the roll carries on after its
/// draw, as vanilla's one shared random does.
#[test]
fn a_draw_made_while_asked_keeps_its_place_in_the_roll() {
    struct Drawing<'a>(PlainRolls<'a>, bool);
    impl DeathRolls for Drawing<'_> {
        fn sequences(&mut self) -> &mut RandomSequences {
            self.0.sequences()
        }
        fn level_random(&mut self) -> &mut LegacyRandom {
            self.0.level_random()
        }
        fn asks_enchanted_level(&self) -> bool {
            true
        }
        fn enchanted_level(&mut self, _: &str, level: i32) -> i32 {
            if self.1 {
                self.0.level_random.next_int();
            }
            level
        }
    }
    let root = std::env::temp_dir().join(format!("loot-drops-{}", std::process::id()));
    let dir = root.join("data/minecraft/loot_table");
    std::fs::create_dir_all(&dir).unwrap();
    let table = r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item",
            "name":"minecraft:stone","modifier":[
            {"type":"minecraft:enchanted_count_increase","enchantment":"minecraft:looting",
             "count":0.0},
            {"type":"minecraft:set_count",
             "count":{"type":"minecraft:uniform","min":1.0,"max":60.0}}]}]}]}"#;
    std::fs::write(dir.join("test.json"), table).unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let loot = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let death = test_death(&loot);
    let run = |mut level_random: LegacyRandom, draws: bool| {
        let mut sequences = RandomSequences::default();
        let mut rolls = Drawing(
            PlainRolls {
                sequences: &mut sequences,
                level_random: &mut level_random,
            },
            draws,
        );
        let params = EntityLootParams::default();
        let items = roll(&death, "minecraft:test", &params, &mut rolls, 0);
        (items[0].count, level_random.next_long())
    };
    // The draw comes before the roll's only one, as if made just before it.
    let mut ahead = LegacyRandom::new(7);
    ahead.next_int();
    assert_eq!(run(LegacyRandom::new(7), true), run(ahead, false));
}

/// `GetEquipmentDropChanceEvent`: a slot is asked at its own point of
/// `Mob.dropCustomDeathLoot` (with the stack, the original chance and the
/// preserved flag), the chance a mod chooses replaces vanilla's, and the
/// roll is drawn from the mob's random either way.
#[test]
fn a_chosen_equipment_drop_chance_replaces_the_roll_only() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("data").exists() {
        return;
    }
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let loot = LootData::load(&root, &PackOverlay::new(&[]), &defaults).unwrap();
    let death = Death {
        player: Some(LootEntity::new("minecraft:player")),
        player_killed: true,
        ..test_death(&loot)
    };
    let run = |chosen: Option<f32>| {
        let kind = crate::mobs::sensor_scan_tests::kind();
        let mut m = Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
        m.extra.set_slot_id(
            horizon_items::equipment::MAINHAND,
            Some("minecraft:stick".into()),
        );
        m.extra.set_slot_id(
            horizon_items::equipment::FEET,
            Some("minecraft:apple".into()),
        );
        let mut sequences = RandomSequences::default();
        let rolled = roll_death(
            &mut m,
            &death,
            &mut PlainRolls {
                sequences: &mut sequences,
                level_random: &mut LegacyRandom::new(7),
            },
        );
        let mut asked = Vec::new();
        let mut ask = |c: EquipmentChoice<'_>| {
            let stack = match c.stack {
                Drop::Item(s) => s.item.to_string(),
                other => format!("{other:?}"),
            };
            asked.push((c.slot, stack, c.original, c.preserved, c.chance));
            chosen.unwrap_or(c.chance)
        };
        let (out, _) = finish_death(&mut m, &death, rolled, Some(&mut ask));
        let dropped = |item: &str| {
            out.iter()
                .any(|d| matches!(d, Drop::Item(s) if s.item == item))
        };
        (dropped("minecraft:stick"), asked, m.random.next_float())
    };
    let (always, asked, after_always) = run(Some(1.0));
    let (never, _, after_never) = run(Some(0.0));
    let (_, _, after_default) = run(None);
    // Asked per item-holding slot, in order, before its roll.
    assert_eq!(
        asked
            .iter()
            .map(|a| (a.0, a.1.as_str(), a.2, a.3, a.4))
            .collect::<Vec<_>>(),
        [
            (
                0,
                "minecraft:stick",
                DEFAULT_DROP_CHANCE,
                false,
                DEFAULT_DROP_CHANCE
            ),
            (
                2,
                "minecraft:apple",
                DEFAULT_DROP_CHANCE,
                false,
                DEFAULT_DROP_CHANCE
            ),
        ]
    );
    assert!(always && !never);
    // The mob's random is where vanilla's roll leaves it, whatever is chosen.
    assert_eq!(after_always, after_never);
    assert_eq!(after_never, after_default);
}
