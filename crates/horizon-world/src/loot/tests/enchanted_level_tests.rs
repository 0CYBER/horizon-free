use super::*;
use horizon_core::random::LegacyRandom;

fn table(name: &str, modifier: &str, condition: &str) -> LootData {
    let json = format!(
        r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:stone",
            "condition":{condition},"modifier":{modifier}}}]}}]}}"#
    );
    let root = std::env::temp_dir().join(format!("loot-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("data/minecraft/loot_table");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("test.json"), json).unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let data = load_test_loot(&root);
    let _ = std::fs::remove_dir_all(&root);
    data
}

const INCREASE: &str = r#"[{"type":"minecraft:enchanted_count_increase",
    "enchantment":"minecraft:looting","count":2.0}]"#;
const BONUS: &str = r#"{"type":"minecraft:random_chance_with_enchanted_bonus",
    "enchantment":"minecraft:looting","unenchanted_chance":0.0,"enchanted_chance":1.0}"#;

fn count(data: &LootData, level: i32) -> i32 {
    let mut heard = Vec::new();
    let items = data.roll_death_entity(
        "minecraft:test",
        &mut LegacyRandom::new(1),
        &EntityLootParams::default(),
        &mut |_, enchantment: &str, was| {
            heard.push((enchantment.to_owned(), was));
            level
        },
    );
    assert_eq!(heard, [("minecraft:looting".to_owned(), 0)]);
    items.iter().map(LootStack::get_count).sum()
}

/// `EnchantedEntityLootEvent`: both readers use the level the game
/// answers, and one raised from 0 counts with no attacker at all.
#[test]
fn the_answered_level_drives_the_count_and_the_chance() {
    let increase = table("enchanted-increase", INCREASE, "null");
    assert_eq!(count(&increase, 0), 1);
    assert_eq!(count(&increase, 3), 7);
    let bonus = table("enchanted-bonus", "null", BONUS);
    assert_eq!(count(&bonus, 0), 0);
    assert_eq!(count(&bonus, 1), 1);
}

/// `LevelBasedValue`: an exponent, a fraction over 0 and a clamp whose
/// bounds are the wrong way round (which used to stop the game).
#[test]
fn level_values_cover_exponents_and_bad_bounds() {
    let value = |json: &str| level_value(&serde_json::from_str(json).unwrap(), 3);
    assert_eq!(
        value(
            r#"{"type":"minecraft:exponent","base":2.0,
            "power":{"type":"minecraft:linear","base":1.0,"per_level_above_first":1.0}}"#
        ),
        8.0
    );
    assert_eq!(
        value(r#"{"type":"minecraft:fraction","numerator":1.0,"denominator":0.0}"#),
        0.0
    );
    assert_eq!(
        value(r#"{"type":"minecraft:clamped","value":3.0,"min":5.0,"max":1.0}"#),
        5.0
    );
    let root = r#"{"type":"minecraft:exponent","base":-1.0,"power":0.5}"#;
    let clamped = format!(r#"{{"type":"minecraft:clamped","value":{root},"min":0.0,"max":1.0}}"#);
    assert!(value(&clamped).is_nan(), "a NaN is not clamped");
}

/// A mod may answer any level, and it counts as [`MAX_LOOT_LEVEL`]: the
/// stack, which splits one stack at a time, stays small, and the square
/// doesn't overflow. Below that, the level counts in full.
#[test]
fn a_huge_level_counts_as_the_most_a_table_reads() {
    let increase = table("enchanted-huge-increase", INCREASE, "null");
    assert_eq!(count(&increase, 1000), 2001);
    assert_eq!(count(&increase, i32::MAX), 1 + 2 * MAX_LOOT_LEVEL);
    let limited = r#"[{"type":"minecraft:enchanted_count_increase",
        "enchantment":"minecraft:looting","count":2.0,"limit":5}]"#;
    let limited = table("enchanted-huge-limited", limited, "null");
    assert_eq!(count(&limited, i32::MAX), 5);
    let squared = r#"{"type":"minecraft:random_chance_with_enchanted_bonus",
        "enchantment":"minecraft:looting","unenchanted_chance":0.0,
        "enchanted_chance":{"type":"minecraft:levels_squared","added":0.0}}"#;
    assert_eq!(
        count(&table("enchanted-huge-bonus", "null", squared), i32::MAX),
        1
    );
}

/// An answer of the level asked changes nothing about the roll, the
/// random's state included.
#[test]
fn asking_leaves_the_roll_as_it_was() {
    let modifier = r#"[{"type":"minecraft:enchanted_count_increase",
        "enchantment":"minecraft:looting",
        "count":{"type":"minecraft:uniform","min":0.0,"max":1.0}},
        {"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":1.0,"max":9.0}}]"#;
    let condition = r#"{"type":"minecraft:random_chance_with_enchanted_bonus",
        "enchantment":"minecraft:looting","unenchanted_chance":1.0,"enchanted_chance":1.0}"#;
    let data = table("enchanted-same", modifier, condition);
    let params = EntityLootParams::default();
    let mut plain = LegacyRandom::new(5);
    let mut asked = LegacyRandom::new(5);
    let expected = data.roll_entity("minecraft:test", &mut plain, &params);
    let items =
        data.roll_death_entity("minecraft:test", &mut asked, &params, &mut |_, _, level| {
            level
        });
    assert_eq!(
        items.iter().map(|s| s.count).collect::<Vec<_>>(),
        expected.iter().map(|s| s.count).collect::<Vec<_>>()
    );
    assert_eq!(asked.next_long(), plain.next_long());
}
