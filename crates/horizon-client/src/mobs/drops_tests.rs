//! `LivingEntity.die`'s drops of the stacks a mob keeps: `Piglin`'s
//! inventory, `AbstractHorse`'s chest, and the saddle and body equipment
//! slots, which go out as the stacks they are (name and components kept).
use super::{
    DEFAULT_DROP_CHANCE, Death, Drop, EquipmentChoice, PlainRolls, die, finish_death, roll_death,
};
use crate::items::ItemStack;
use crate::mobs::world::level_random;
use crate::mobs::{Mob, Species};
use crate::random_sequences::RandomSequences;
use horizon_core::geometry::Vec3;
use horizon_core::nbt::Tag;
use horizon_core::random::LegacyRandom;
use horizon_world::loot::{LootDamage, LootData, LootEntity, PackOverlay};
use std::sync::Arc;

fn mob(id: &str, species: Species) -> Mob {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let k = Arc::make_mut(&mut kind);
    k.id = id.into();
    k.species = species;
    Mob::new(1, kind, Vec3::ZERO, 0.0)
}

/// Loot data with no tables: only the drops `die` makes itself. `tag` keeps
/// the tests' folders apart.
fn empty_loot(tag: &str) -> LootData {
    loot_with_items(tag, "{}")
}

/// As `empty_loot`, with the given item defaults (`items.json`).
fn loot_with_items(tag: &str, items: &str) -> LootData {
    let root =
        std::env::temp_dir().join(format!("horizon-drops-tests-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
    std::fs::write(root.join("items.json"), items).unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let loot = LootData::load(&root, &PackOverlay::default(), &defaults).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    loot
}

/// The vanilla data, for the enchantment effects a curse needs; `None`
/// without prepared resources.
fn vanilla_loot() -> Option<LootData> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("data").exists() {
        return None;
    }
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    Some(LootData::load(&root, &PackOverlay::default(), &defaults).unwrap())
}

fn named(item: &str, count: u32, name: &str) -> ItemStack {
    let mut stack = ItemStack::new(item, count);
    stack.data_mut().custom_name = Some(Tag::String(name.into()));
    stack
}

fn death(loot: &LootData) -> Death<'_> {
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

/// `Mob.dropCustomDeathLoot` passes `processEquipmentDropChance` the attacker as its
/// entity: the attacker's enchantments for a victim count too, and `this` and the
/// origin are the attacker's. The husk dies at y 0, hit from y 64.
#[test]
fn equipment_drop_enchantments_read_the_attacker() {
    let root = std::env::temp_dir().join(format!("horizon-drops-attacker-{}", std::process::id()));
    std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
    std::fs::create_dir_all(root.join("data/minecraft/enchantment")).unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    std::fs::write(
        root.join("data/minecraft/enchantment/drops.json"),
        r#"{"supported_items":"minecraft:stick","max_level":1,"slots":["mainhand"],
            "effects":{"minecraft:equipment_drops":[
              {"effect":{"type":"minecraft:add","value":1.0},"enchanted":"victim"},
              {"effect":{"type":"minecraft:add","value":2.0},"enchanted":"attacker",
               "requirements":{"type":"minecraft:entity_properties","entity":"this",
                 "predicate":{"minecraft:entity_type":"minecraft:player"}}},
              {"effect":{"type":"minecraft:add","value":4.0},"enchanted":"attacker",
               "requirements":{"type":"minecraft:location_check",
                 "predicate":{"position":{"y":{"min":60.0}}}}},
              {"effect":{"type":"minecraft:add","value":8.0},"enchanted":"attacker",
               "requirements":{"type":"minecraft:entity_properties","entity":"this",
                 "predicate":{"minecraft:entity_type":"minecraft:husk"}}},
              {"effect":{"type":"minecraft:add","value":16.0},"enchanted":"attacker",
               "requirements":{"type":"minecraft:location_check",
                 "predicate":{"position":{"y":{"max":60.0}}}}}
            ]}}"#,
    )
    .unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let loot = LootData::load(&root, &PackOverlay::default(), &defaults).unwrap();
    std::fs::remove_dir_all(&root).unwrap();

    let stick = Tag::compound([("id", Tag::String("minecraft:stick".into()))]);
    let mut stick = loot.stack_from_template(&stick).unwrap();
    stick.enchantments = vec![("minecraft:drops".to_owned(), 1)];
    let mut player = LootEntity::new("minecraft:player");
    player.position = Some([0.5, 64.0, 0.5]);
    player.equipment = vec![("mainhand".to_owned(), stick)];
    let mut death = death(&loot);
    death.player_killed = true;
    death.damage = Some(LootDamage {
        kind: "minecraft:player_attack".to_owned(),
        source: Some(player.clone()),
        direct: Some(player),
        is_direct: Some(true),
    });
    let mut m = mob("minecraft:husk", Species::Husk);
    m.extra.set_slot_id(
        horizon_items::equipment::MAINHAND,
        Some("minecraft:apple".into()),
    );
    let rolled = roll_death(
        &mut m,
        &death,
        &mut PlainRolls {
            sequences: &mut RandomSequences::default(),
            level_random: &mut LegacyRandom::new(7),
        },
    );
    let mut chances = Vec::new();
    let mut ask = |choice: EquipmentChoice<'_>| {
        chances.push(choice.chance);
        choice.chance
    };
    finish_death(&mut m, &death, rolled, Some(&mut ask));
    assert_eq!(chances, [DEFAULT_DROP_CHANCE + 1.0 + 2.0 + 4.0]);
}

/// `Piglin.dropCustomDeathLoot`: `inventory.removeAllItems()` drops every
/// stack as it is, so a named stack of three ingots comes out named, thrice.
#[test]
fn a_piglins_inventory_drops_the_whole_stacks() {
    let loot = empty_loot("piglin");
    let mut m = mob("minecraft:piglin", Species::Piglin);
    m.extra
        .inventory
        .push(named("minecraft:gold_ingot", 3, "Fee"));
    let (out, _) = die(
        &mut m,
        &death(&loot),
        &mut RandomSequences::default(),
        &mut level_random(7),
    );
    let kept: Vec<&ItemStack> = out
        .iter()
        .filter_map(|d| match d {
            Drop::Stack(s) => Some(s),
            _ => None,
        })
        .collect();
    assert_eq!(kept.len(), 1, "the inventory drops as one stack: {out:?}");
    assert_eq!((&*kept[0].item, kept[0].count), ("minecraft:gold_ingot", 3));
    assert_eq!(kept[0].custom_name().as_deref(), Some("Fee"));
    assert!(m.extra.inventory.is_empty(), "the inventory is emptied");

    // `dropCustomDeathLoot` is inside `shouldDropLoot`: with `doMobLoot` off
    // the inventory stays put.
    let mut m = mob("minecraft:piglin", Species::Piglin);
    m.extra
        .inventory
        .push(named("minecraft:gold_ingot", 3, "Fee"));
    let mut no_loot = death(&loot);
    no_loot.mob_drops = false;
    let (out, _) = die(
        &mut m,
        &no_loot,
        &mut RandomSequences::default(),
        &mut level_random(7),
    );
    assert!(
        !out.iter().any(|d| match d {
            Drop::Item(s) => s.item == "minecraft:gold_ingot",
            Drop::Stack(s) => &*s.item == "minecraft:gold_ingot",
            _ => false,
        }),
        "no inventory drop with doMobLoot off: {out:?}"
    );
}

/// `AbstractHorse.dropEquipment`: each chest slot drops as the stack it
/// holds, unless the stack's enchantments prevent equipment drops.
#[test]
fn a_donkeys_chest_drops_its_stacks_but_not_a_cursed_one() {
    let Some(loot) = vanilla_loot() else {
        return;
    };
    let mut m = mob("minecraft:donkey", Species::Donkey);
    m.extra.chested = true;
    m.extra.items = vec![
        Some(named("minecraft:diamond", 4, "Keep")),
        Some({
            let mut cursed = ItemStack::new("minecraft:emerald", 2);
            cursed.enchant("minecraft:vanishing_curse", 1);
            cursed
        }),
        None,
    ];
    let (out, _) = die(
        &mut m,
        &death(&loot),
        &mut RandomSequences::default(),
        &mut level_random(7),
    );
    let kept: Vec<&ItemStack> = out
        .iter()
        .filter_map(|d| match d {
            Drop::Stack(s) => Some(s),
            _ => None,
        })
        .collect();
    assert_eq!(kept.len(), 1, "only the plain stack drops: {out:?}");
    assert_eq!((&*kept[0].item, kept[0].count), ("minecraft:diamond", 4));
    assert_eq!(kept[0].custom_name().as_deref(), Some("Keep"));
    assert!(
        !out.iter()
            .any(|d| matches!(d, Drop::Item(s) if s.item == "minecraft:emerald")),
        "the cursed stack stays with the donkey: {out:?}"
    );

    // `dropEquipment` is outside `shouldDropLoot`: the chest still empties
    // with `doMobLoot` off.
    let mut m = mob("minecraft:donkey", Species::Donkey);
    m.extra.chested = true;
    m.extra.items = vec![Some(named("minecraft:diamond", 4, "Keep"))];
    let mut no_loot = death(&loot);
    no_loot.mob_drops = false;
    let (out, _) = die(
        &mut m,
        &no_loot,
        &mut RandomSequences::default(),
        &mut level_random(7),
    );
    assert!(
        out.iter()
            .any(|d| matches!(d, Drop::Stack(s) if &*s.item == "minecraft:diamond")),
        "the chest drops with doMobLoot off: {out:?}"
    );
}

/// `Mob.dropCustomDeathLoot` spawns `getItemBySlot`'s stack: a named saddle
/// and a named wolf's armor drop with their names.
#[test]
fn a_named_saddle_and_wolfs_armor_drop_with_their_names() {
    let loot = empty_loot("equipment");
    let mut horse = mob("minecraft:horse", Species::Horse);
    horse.set_saddle(Some(named("minecraft:saddle", 1, "Seat")));
    let mut wolf = mob("minecraft:wolf", Species::Wolf);
    wolf.extra
        .set_body_stack(Some(named("minecraft:wolf_armor", 1, "Fang")));
    let mut names = Vec::new();
    for m in [&mut horse, &mut wolf] {
        let (out, _) = die(
            m,
            &death(&loot),
            &mut RandomSequences::default(),
            &mut level_random(7),
        );
        names.extend(out.iter().filter_map(|d| match d {
            Drop::Stack(s) => s.custom_name(),
            _ => None,
        }));
    }
    assert_eq!(names, ["Seat", "Fang"]);
}

/// `Mob.dropCustomDeathLoot`: the damage roll follows
/// `ItemStack.isDamageableItem` (a `minecraft:max_damage` and a
/// `minecraft:damage`, no `minecraft:unbreakable`), as the worn stack's
/// component patch leaves those, not the item's defaults alone. A plain
/// helmet (default max damage 165) drops damaged; an unbreakable one, one
/// whose patch removes `minecraft:damage` or `minecraft:max_damage`, drops
/// as it was; one patched to max damage 1 rolls to its cap and does not drop.
#[test]
fn equipment_damage_roll_follows_the_worn_stacks_components() {
    let loot = loot_with_items(
        "damageable",
        r#"{"minecraft:iron_helmet":{"minecraft:max_damage":165,"minecraft:damage":0,"minecraft:max_stack_size":1}}"#,
    );
    let dropped_damage = |patch: Option<(&str, Tag)>| {
        let mut m = mob("minecraft:zombie", Species::Zombie);
        let mut stack = ItemStack::new("minecraft:iron_helmet", 1);
        if let Some((id, value)) = patch {
            stack.data_mut().set_other(id, Some(value));
        }
        m.extra
            .set_slot_stack(horizon_items::equipment::HEAD, Some(stack));
        // Chance 1.0: always drops, never preserved, so the roll applies.
        m.extra.drop_chances = Some(Box::new([1.0; 8]));
        let death = Death {
            player_killed: true,
            ..death(&loot)
        };
        let (out, _) = die(
            &mut m,
            &death,
            &mut RandomSequences::default(),
            &mut level_random(7),
        );
        out.iter().find_map(|d| match d {
            Drop::Stack(s) if &*s.item == "minecraft:iron_helmet" => Some(s.damage as i32),
            Drop::Item(s) if s.item == "minecraft:iron_helmet" => Some(s.damage),
            _ => None,
        })
    };
    let plain = dropped_damage(None).expect("the plain helmet drops");
    assert!(
        (1..=165).contains(&plain),
        "a plain helmet drops damaged: {plain}"
    );
    let removal = || Tag::Compound(Default::default());
    for (patch, what) in [
        (
            Some(("minecraft:unbreakable", removal())),
            "an unbreakable helmet is not rolled",
        ),
        (
            Some(("!minecraft:damage", removal())),
            "a helmet without minecraft:damage is not rolled",
        ),
        (
            Some(("!minecraft:max_damage", removal())),
            "a helmet without minecraft:max_damage is not rolled",
        ),
    ] {
        assert_eq!(
            dropped_damage(patch).expect("the helmet drops"),
            0,
            "{what}"
        );
    }
    assert_eq!(
        dropped_damage(Some(("minecraft:max_damage", Tag::Int(1)))),
        None,
        "the helmet that rolls to its patched maximum is broken"
    );
}

#[test]
fn equipment_breakage_follows_the_worn_stack_components() {
    let loot = loot_with_items(
        "broken",
        r#"{"minecraft:iron_sword":{"minecraft:max_damage":250,"minecraft:damage":0}}"#,
    );
    for item in ["minecraft:iron_sword", "minecraft:stick"] {
        let mut full = ItemStack::new(item, 1);
        full.data_mut()
            .set_other("minecraft:max_damage", Some(Tag::Int(10)));
        full.data_mut()
            .set_other("minecraft:damage", Some(Tag::Int(0)));
        let mut rolled = super::loot_stack(item, 1);
        rolled.damage = 9;
        assert!(!super::stack_is_broken(&loot, &rolled, Some(&full)));
        rolled.damage = 10;
        assert!(super::stack_is_broken(&loot, &rolled, Some(&full)));
        assert!(!super::stack_is_broken(&loot, &rolled, None));

        for removed in ["!minecraft:max_damage", "!minecraft:damage"] {
            let mut without = full.clone();
            without
                .data_mut()
                .set_other(removed, Some(Tag::Compound(Default::default())));
            assert!(!super::stack_is_broken(&loot, &rolled, Some(&without)));
        }
    }
}
