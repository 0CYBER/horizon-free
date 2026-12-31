use super::*;

#[test]
fn peaceful_type_check_rejects_frostbite_but_not_passive_mobs() {
    assert!(!allowed_in_peaceful("minecraft:frostbite"));
    assert!(!allowed_in_peaceful("frostbite"));
    assert!(allowed_in_peaceful("minecraft:pig"));
    assert!(allowed_in_peaceful("chicken"));
}

/// A mod's replacement of a game sound file in the resource root is the
/// winning file, so its sounds are the entry's; the game's own files
/// still give the sounds their names derive.
#[test]
fn a_root_replacement_of_a_game_sound_file_supplies_its_sounds() {
    let root =
        std::env::temp_dir().join(format!("horizon-sound-variant-root-{}", std::process::id()));
    let cow = root.join("data/minecraft/cow_sound_variant");
    let pig = root.join("data/minecraft/pig_sound_variant");
    std::fs::create_dir_all(&cow).unwrap();
    std::fs::create_dir_all(&pig).unwrap();
    std::fs::write(
        cow.join("classic.json"),
        r#"{"ambient_sound": "test:moo", "death_sound": "test:moo_death"}"#,
    )
    .unwrap();
    std::fs::write(
        pig.join("classic.json"),
        r#"{"adult_sounds": {"ambient_sound": "minecraft:entity.pig.ambient"},
            "baby_sounds": {"ambient_sound": "minecraft:entity.baby_pig.ambient"}}"#,
    )
    .unwrap();
    let registries = SpawnRegistries::load(&root);
    std::fs::remove_dir_all(&root).ok();
    let set = |dir: &'static str, name: &str, kind: &str, baby: bool| {
        registries
            .sound_sets
            .iter()
            .find(|(d, _)| *d == dir)
            .and_then(|(_, sounds)| sounds.sets.get(name))
            .and_then(|sounds| sounds.sound(kind, baby))
            .map(str::to_owned)
    };
    assert_eq!(
        set("cow_sound_variant", "classic", "ambient", false).as_deref(),
        Some("test:moo")
    );
    assert_eq!(
        set("pig_sound_variant", "classic", "ambient", false).as_deref(),
        Some("entity.pig.ambient")
    );
    assert_eq!(
        set("pig_sound_variant", "classic", "ambient", true).as_deref(),
        Some("entity.baby_pig.ambient")
    );
}

/// A reload keeps the variant entries but rebuilds the biome tags: the
/// refreshed membership is what conditions then read.
#[test]
fn refreshed_biome_tags_replace_the_loaded_ones() {
    use std::collections::{HashMap, HashSet};
    let root = std::env::temp_dir().join(format!(
        "horizon-biome-tags-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let tags = |members: &[&str]| -> HashMap<String, HashSet<String>> {
        HashMap::from([(
            "mypack:test".to_owned(),
            members.iter().map(|m| (*m).to_owned()).collect(),
        )])
    };
    let registries = SpawnRegistries::load_with(
        &root,
        &horizon_world::loot::PackOverlay::NONE,
        &HashMap::new(),
        &tags(&["minecraft:plains"]),
    );
    std::fs::remove_dir_all(&root).ok();
    assert_eq!(
        registries.biome_has("mypack:test", "minecraft:plains"),
        Some(true)
    );
    registries.refresh_biome_tags(&tags(&["minecraft:desert"]));
    assert_eq!(
        registries.biome_has("mypack:test", "minecraft:plains"),
        Some(false)
    );
    assert_eq!(
        registries.biome_has("mypack:test", "minecraft:desert"),
        Some(true)
    );
    assert_eq!(
        registries.biome_has("mypack:other", "minecraft:desert"),
        None
    );
}

/// A completed sound-variant draw keeps its voice: an entry with no
/// representable index draws as the species' default, not as a deferred
/// selection a caller would draw again.
#[test]
fn picked_sound_index_falls_back_to_classic() {
    assert_eq!(picked_sound_index(Species::Wolf, "classic"), 2);
    assert_eq!(picked_sound_index(Species::Wolf, "mypack:never_added"), 2);
    assert_eq!(picked_sound_index(Species::Pig, "mypack:never_added"), 1);
}

#[test]
fn wolves_refresh_health_boost_with_default_and_stored_bases() {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:wolf".into();
    kind.species = Species::Wolf;
    kind.max_health = 8.0;
    kind.attributes = Arc::new(
        [(Attr::MaxHealth.id().to_owned(), 8.0)]
            .into_iter()
            .collect(),
    );
    let kind = Arc::new(kind);
    // A fresh wild wolf, an owner-only load, a wild load's stored 8,
    // a newly tamed wolf's 40, and a saved custom tame maximum.
    for (tame, stored, base) in [
        (false, None, 8.0),
        (true, None, 8.0),
        (false, Some(8.0), 8.0),
        (true, Some(40.0), 40.0),
        (true, Some(80.0), 80.0),
    ] {
        let mut m = Mob::new(
            1,
            Arc::clone(&kind),
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        );
        m.extra.tame = tame;
        if let Some(base) = stored {
            set_base(&mut m, Attr::MaxHealth, base);
        }
        m.health = 4.0;
        m.add_effect("minecraft:health_boost", 600, 1);
        assert_eq!(m.attrs.max_health, base as f32 + 8.0);
        assert_eq!(m.health, 4.0, "adding Health Boost must not heal");
        assert_eq!(base_value(&m, Attr::MaxHealth), base);
        m.health = m.attrs.max_health;
        assert!(m.retain_effects(|e| e.id != "minecraft:health_boost"));
        assert_eq!(m.attrs.max_health, base as f32);
        assert_eq!(
            m.health, base as f32,
            "removal clamps to the unboosted maximum"
        );
        assert_eq!(base_value(&m, Attr::MaxHealth), base);
        assert_eq!(
            m.extra
                .attributes
                .as_ref()
                .and_then(|s| s.bases.first().map(|(_, v)| *v)),
            stored,
            "effect changes must not synthesize or overwrite a saved base"
        );
    }
}

/// A mob's own attribute record sanitizes with the definitions of the
/// catalog its type loaded with, not with copies of vanilla's bounds:
/// 26.3's catalog keeps `max_health` at 1..1024 and `knockback_resistance`
/// at -2..1, and a catalog with wider bounds keeps more.
#[test]
fn a_mobs_attributes_take_the_bounds_of_the_types_catalog() {
    use horizon_world::attributes::entity::Catalog;
    let bits = |v: f64| format!("{:016x}", v.to_bits());
    let catalog = |max_health: f64| {
        Catalog::from_json(&serde_json::json!({
            "data_version": horizon_world::DATA_VERSION,
            "attributes": [
                {"id": "minecraft:max_health", "default": bits(20.0), "min": bits(1.0), "max": bits(max_health), "syncable": true},
                {"id": "minecraft:knockback_resistance", "default": bits(0.0), "min": bits(-2.0), "max": bits(1.0), "syncable": true},
            ],
            "entities": {},
        }))
        .unwrap()
    };
    let mob = |catalog: &Catalog| {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.attribute_bounds = AttrBounds::of(catalog);
        let mut m = Mob::new(1, Arc::new(kind), horizon_core::geometry::Vec3::ZERO, 0.0);
        set_base(&mut m, Attr::MaxHealth, 5000.0);
        set_base(&mut m, Attr::KnockbackResistance, -1.5);
        m
    };
    let vanilla = mob(&catalog(1024.0));
    assert_eq!(value(&vanilla, Attr::MaxHealth), 1024.0);
    assert_eq!(vanilla.attrs.max_health, 1024.0);
    assert_eq!(value(&vanilla, Attr::KnockbackResistance), -1.5);
    let mut nan = mob(&catalog(1024.0));
    set_base(&mut nan, Attr::MaxHealth, f64::NAN);
    assert_eq!(value(&nan, Attr::MaxHealth), 1.0, "NaN is the minimum");
    let wide = mob(&catalog(1e6));
    assert_eq!(value(&wide, Attr::MaxHealth), 5000.0);
    assert_eq!(wide.attrs.max_health, 5000.0);
}

/// Vanilla 26.4.1 reads 1024 for both (`effect_over_the_maximum` and
/// `effect_under_a_total_over_the_maximum` of tools/test_mob_attribute_nbt_parity.py).
#[test]
fn a_mobs_speed_is_bounded_after_every_multiplier() {
    let bits = |v: f64| format!("{:016x}", v.to_bits());
    let catalog = horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
        "data_version": horizon_world::DATA_VERSION,
        "attributes": [
            {"id": "minecraft:movement_speed", "default": bits(0.7), "min": bits(0.0), "max": bits(1024.0), "syncable": true},
        ],
        "entities": {},
    }))
    .unwrap();
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.attribute_bounds = AttrBounds::of(&catalog);
    let mut m = Mob::new(1, Arc::new(kind), horizon_core::geometry::Vec3::ZERO, 0.0);
    set_base(&mut m, Attr::MovementSpeed, 1024.0);
    m.add_effect("minecraft:speed", 600, 1);
    assert_eq!(m.movement_speed(), 1024.0);
    m.retain_effects(|_| false);
    add_modifier(
        &mut m,
        Attr::MovementSpeed,
        "test:total",
        1.0,
        Op::AddMultipliedTotal,
    );
    m.add_effect("minecraft:slowness", 600, 0);
    assert_eq!(value(&m, Attr::MovementSpeed), 1024.0);
    assert_eq!(m.movement_speed(), 1024.0);
}

#[test]
fn panda_genes_follow_the_vanilla_table() {
    assert_eq!(panda_gene(0), 1);
    assert_eq!(panda_gene(3), 5);
    assert_eq!(panda_gene(4), 6);
    assert_eq!(panda_gene(9), 4);
    assert_eq!(panda_gene(15), 0);
    assert_eq!(panda_variant(4, 0), 0);
    assert_eq!(panda_variant(4, 4), 4);
    assert_eq!(panda_variant(6, 0), 6);
}
/// `MushroomCow.get(DataComponentGetter)`: a mooshroom reports its colour
/// as the variant component, and the name maps back to the index.
#[test]
fn a_mooshroom_reports_its_variant_component() {
    for (index, name) in [(0, "minecraft:red"), (1, "minecraft:brown")] {
        assert_eq!(
            species_variant_component(Species::Mooshroom, index),
            Some(("minecraft:mooshroom/variant", name.to_owned()))
        );
        assert_eq!(variant_index(Species::Mooshroom, name), index);
        assert_eq!(
            format!("minecraft:{}", variant_name(Species::Mooshroom, index)),
            name
        );
    }
    // Variant.DEFAULT is red: an unknown name, or an index past brown.
    assert_eq!(variant_index(Species::Mooshroom, "minecraft:temperate"), 0);
    assert_eq!(variant_name(Species::Mooshroom, 2), "red");
}
/// `Parrot.get`, `Rabbit.get`, `Fox.get`, `Axolotl.get` and `Salmon.get`:
/// the enum variant each reports as its component, by the id the game
/// keeps, with the names of the 26.3 enums (a rabbit's `evil` is id 99).
#[test]
fn parrots_rabbits_foxes_axolotls_and_salmon_report_their_variant_component() {
    let cases: [(Species, &str, &[(u8, &str)]); 5] = [
        (
            Species::Parrot,
            "minecraft:parrot/variant",
            &[
                (0, "red_blue"),
                (1, "blue"),
                (2, "green"),
                (3, "yellow_blue"),
                (4, "gray"),
            ],
        ),
        (
            Species::Rabbit,
            "minecraft:rabbit/variant",
            &[
                (0, "brown"),
                (1, "white"),
                (2, "black"),
                (3, "white_splotched"),
                (4, "gold"),
                (5, "salt"),
                (99, "evil"),
            ],
        ),
        (
            Species::Fox,
            "minecraft:fox/variant",
            &[(0, "red"), (1, "snow")],
        ),
        (
            Species::Axolotl,
            "minecraft:axolotl/variant",
            &[
                (0, "lucy"),
                (1, "wild"),
                (2, "gold"),
                (3, "cyan"),
                (4, "blue"),
            ],
        ),
        (
            Species::Salmon,
            "minecraft:salmon/size",
            &[(0, "small"), (1, "medium"), (2, "large")],
        ),
    ];
    for (species, component, variants) in cases {
        for &(index, name) in variants {
            let name = format!("minecraft:{name}");
            assert_eq!(
                species_variant_component(species, index),
                Some((component, name.clone())),
                "{species:?} {index}"
            );
            assert_eq!(variant_index(species, &name), index, "{name}");
        }
    }
    // Salmon.Variant.DEFAULT: an unknown size is medium.
    assert_eq!(variant_index(Species::Salmon, "minecraft:huge"), 1);
}
/// `Horse.get(DataComponents.HORSE_VARIANT)` and
/// `Llama.get(DataComponents.LLAMA_VARIANT)`: the coat colour a horse or a
/// llama reports, and the names a `.../variant` component carries.
#[test]
fn a_horse_and_a_llama_report_their_variant_component() {
    for (species, component, names) in [
        (
            Species::Horse,
            "minecraft:horse/variant",
            &crate::mobs::equine::VARIANT_NAMES[..],
        ),
        (
            Species::Llama,
            "minecraft:llama/variant",
            &crate::mobs::llama::VARIANTS[..],
        ),
        (
            Species::TraderLlama,
            "minecraft:llama/variant",
            &crate::mobs::llama::VARIANTS[..],
        ),
    ] {
        for (index, name) in names.iter().enumerate() {
            let index = index as u8;
            let name = format!("minecraft:{name}");
            assert_eq!(
                species_variant_component(species, index),
                Some((component, name.clone())),
                "{species:?} {index}"
            );
            assert_eq!(variant_index(species, &name), index, "{name}");
            assert_eq!(format!("minecraft:{}", variant_name(species, index)), name);
        }
    }
    // Horse.Variant.WHITE and Llama.Variant.CREAMY are the defaults.
    assert_eq!(variant_index(Species::Horse, "minecraft:temperate"), 0);
    assert_eq!(variant_index(Species::Llama, "minecraft:temperate"), 0);
    assert_eq!(variant_name(Species::Horse, 7), "white");
    assert_eq!(variant_name(Species::TraderLlama, 4), "creamy");
    assert_eq!(variant_name(Species::Cat, 20), "black");
    // Only `VariantUtils.writeVariant` species save the name; a horse and
    // a llama save a packed `Variant` int, a fox and a mooshroom `Type`.
    for species in [Species::Wolf, Species::Cat, Species::Chicken, Species::Pig] {
        assert!(saves_variant_name(species), "{species:?}");
    }
    for species in [
        Species::Horse,
        Species::Llama,
        Species::TraderLlama,
        Species::Fox,
        Species::Mooshroom,
    ] {
        assert!(!saves_variant_name(species), "{species:?}");
    }
}
/// #2269: the offspring of a spawn egg used on a mob is a baby of that
/// kind (`SpawnEggItem.spawnOffspringFromSpawnEgg`), and only the mob's
/// own kind takes the egg.
#[test]
fn a_spawn_egg_offspring_is_a_baby() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("items.json").exists() {
        return;
    }
    let data = crate::mobs::MobTypes::load(&root).unwrap();
    let kind = std::sync::Arc::new(data.types.get("minecraft:cow").unwrap().clone());
    let mut child = crate::mobs::Mob::new(
        2,
        kind,
        horizon_core::geometry::Vec3::new(0.0, 4.0, 0.0),
        0.0,
    );
    assert!(!child.is_baby());
    spawn_egg_offspring(&mut child, Species::Cow, 3, 0, None);
    // The offspring is a baby of the mob's kind.
    assert!(child.is_baby());
    // It keeps the parent's variant.
    assert_eq!(child.extra.variant, 3);
    // The egg is for the mob's own kind.
    let stack = |item: &str| crate::items::ItemStack::new(item, 1);
    assert!(spawn_egg_is_for(
        &stack("minecraft:cow_spawn_egg"),
        "minecraft:cow"
    ));
    assert!(!spawn_egg_is_for(
        &stack("minecraft:pig_spawn_egg"),
        "minecraft:cow"
    ));
    assert!(!spawn_egg_is_for(
        &stack("minecraft:stick"),
        "minecraft:cow"
    ));
}
/// `SpawnEggItem.spawnOffspringFromSpawnEgg` breeds the parent with
/// itself (`Villager.getBreedOffspring`): a custom villager type rides
/// the variant index into the egg's offspring and back out of its save;
/// a built-in parent's offspring stays built-in.
#[test]
fn an_egg_offspring_inherits_a_custom_villager_type() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("items.json").exists() {
        return;
    }
    let data = crate::mobs::MobTypes::load(&root).unwrap();
    let kind = std::sync::Arc::new(data.types.get("minecraft:villager").unwrap().clone());
    let offspring = |custom: Option<Arc<str>>| {
        let mut child = crate::mobs::Mob::new(
            2,
            kind.clone(),
            horizon_core::geometry::Vec3::new(0.0, 4.0, 0.0),
            0.0,
        );
        spawn_egg_offspring(&mut child, Species::Villager, 0, 0, custom);
        child
    };
    let types: std::collections::HashMap<String, std::sync::Arc<crate::mobs::MobType>> = data
        .types
        .iter()
        .map(|(name, kind)| (name.clone(), std::sync::Arc::new(kind.clone())))
        .collect();
    let round_trip = |child: &crate::mobs::Mob| {
        let saved = crate::entity_nbt::mob_to_nbt(child, [0; 4], None, None, |_| None);
        let reloaded = crate::entity_nbt::mob_from_nbt(&saved, &types, 3, None).unwrap();
        (saved, reloaded.extra.villager_type.clone())
    };

    let custom_type = |tag: &horizon_core::nbt::Tag| {
        tag.get("VillagerData")
            .and_then(|data| data.get("type"))
            .cloned()
    };
    let child = offspring(Some("example:mars".into()));
    assert_eq!(child.extra.villager_type.as_deref(), Some("example:mars"));
    let (saved, reloaded) = round_trip(&child);
    assert_eq!(reloaded.as_deref(), Some("example:mars"));
    assert_eq!(
        custom_type(&saved),
        Some(horizon_core::nbt::Tag::String("example:mars".into()))
    );

    let child = offspring(None);
    assert_eq!(child.extra.villager_type, None);
    let (saved, reloaded) = round_trip(&child);
    assert_eq!(reloaded, None);
    assert_eq!(
        custom_type(&saved),
        Some(horizon_core::nbt::Tag::String("minecraft:plains".into()))
    );

    // A zombie villager's egg offspring is fresh-created in vanilla
    // (no `AgeableMob.getBreedOffspring`): the parent's custom id is
    // not copied, whatever the variant slot does.
    let zombie_kind =
        std::sync::Arc::new(data.types.get("minecraft:zombie_villager").unwrap().clone());
    let mut zombie_child = crate::mobs::Mob::new(
        4,
        zombie_kind,
        horizon_core::geometry::Vec3::new(0.0, 4.0, 0.0),
        0.0,
    );
    spawn_egg_offspring(
        &mut zombie_child,
        Species::ZombieVillager,
        0,
        0,
        Some("example:mars".into()),
    );
    assert_eq!(zombie_child.extra.villager_type, None);
}
/// #7877: `/attribute <mob> <attr> modifier add` hands `add_modifier` an
/// id typed at run time; it lands in the value, reads back, and goes.
#[test]
fn a_command_modifier_with_a_runtime_id_changes_the_value() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("items.json").exists() {
        return;
    }
    let data = crate::mobs::MobTypes::load(&root).unwrap();
    let kind = std::sync::Arc::new(data.types.get("minecraft:zombie").unwrap().clone());
    let mut m = crate::mobs::Mob::new(
        2,
        kind,
        horizon_core::geometry::Vec3::new(0.0, 4.0, 0.0),
        0.0,
    );
    set_base(&mut m, Attr::AttackDamage, 4.0);
    let id = String::from("test:typed");
    add_modifier(&mut m, Attr::AttackDamage, id.clone(), 3.0, Op::AddValue);
    assert!(has_modifier(&m, Attr::AttackDamage, &id));
    assert_eq!(modifier_amount(&m, Attr::AttackDamage, &id), Some(3.0));
    assert_eq!(m.attrs.attack_damage, 7.0);
    assert_eq!(value(&m, Attr::AttackDamage), 7.0);
    remove_modifier(&mut m, Attr::AttackDamage, &id);
    assert!(!has_modifier(&m, Attr::AttackDamage, &id));
    assert_eq!(m.attrs.attack_damage, 4.0);
}
/// #7877: every attribute `/attribute` can name on a mob is edited in the
/// store the mob reads: base, modifier and removal reach the cached field
/// gameplay uses, for each attribute the mob types hold.
#[test]
fn every_command_attribute_reaches_the_store_the_mob_reads() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("items.json").exists() {
        return;
    }
    let data = crate::mobs::MobTypes::load(&root).unwrap();
    let mut covered = 0;
    for a in Attr::ALL {
        let short = a.name();
        assert_eq!(command_attr(short), (a != Attr::Armor).then_some(a));
        if a == Attr::Armor {
            continue;
        }
        // Any type holding the attribute, in a stable order.
        let mut names: Vec<_> = data.types.keys().collect();
        names.sort();
        let Some(kind) = names
            .into_iter()
            .map(|n| &data.types[n])
            .find(|k| k.attributes.contains_key(a.id()))
        else {
            continue;
        };
        let mut m = crate::mobs::Mob::new(
            2,
            std::sync::Arc::new(kind.clone()),
            horizon_core::geometry::Vec3::new(0.0, 4.0, 0.0),
            0.0,
        );
        let cached = |m: &crate::mobs::Mob| match a {
            Attr::MaxHealth => Some(f64::from(m.attrs.max_health)),
            Attr::MovementSpeed => Some(m.attrs.speed),
            Attr::FollowRange => Some(m.attrs.follow_range),
            Attr::AttackDamage => Some(f64::from(m.attrs.attack_damage)),
            Attr::KnockbackResistance => Some(m.attrs.knockback_resistance),
            Attr::SpawnReinforcements => Some(m.attrs.spawn_reinforcements),
            Attr::JumpStrength => Some(m.attrs.jump_strength),
            _ => None,
        };
        // Max health clamps below 1.
        let base = if a == Attr::MaxHealth { 2.0 } else { 0.5 };
        set_base(&mut m, a, base);
        assert_eq!(base_value(&m, a), base, "{short} base");
        add_modifier(&mut m, a, format!("test:{short}"), 0.25, Op::AddValue);
        assert_eq!(modifier_amount(&m, a, &format!("test:{short}")), Some(0.25));
        assert_eq!(value(&m, a), base + 0.25, "{short} value");
        if let Some(c) = cached(&m) {
            assert_eq!(c, base + 0.25, "{short} cached field");
        }
        remove_modifier(&mut m, a, &format!("test:{short}"));
        assert!(!has_modifier(&m, a, &format!("test:{short}")));
        if let Some(c) = cached(&m) {
            assert_eq!(c, base, "{short} cached field after removal");
        }
        covered += 1;
    }
    assert!(covered >= 7, "only {covered} attributes had a mob type");
}
/// #7877: `/attribute <mob> movement_speed|attack_damage base set` goes
/// through `AttributeInstance.setBaseValue`, so the value survives the
/// next refresh (an effect's modifier) instead of snapping back.
#[test]
fn a_set_base_survives_a_later_modifier_refresh() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("items.json").exists() {
        return;
    }
    let data = crate::mobs::MobTypes::load(&root).unwrap();
    let kind = std::sync::Arc::new(data.types.get("minecraft:zombie").unwrap().clone());
    let mut m = crate::mobs::Mob::new(
        2,
        kind,
        horizon_core::geometry::Vec3::new(0.0, 4.0, 0.0),
        0.0,
    );
    set_base(&mut m, Attr::MovementSpeed, 0.5);
    set_base(&mut m, Attr::AttackDamage, 7.0);
    // Refresh through another attribute's change and a modifier.
    set_base(&mut m, Attr::MaxHealth, 30.0);
    add_modifier(
        &mut m,
        Attr::MovementSpeed,
        "test:x",
        0.5,
        Op::AddMultipliedTotal,
    );
    assert_eq!(base_value(&m, Attr::MovementSpeed), 0.5);
    assert_eq!(m.attrs.speed, 0.75);
    remove_modifier(&mut m, Attr::MovementSpeed, "test:x");
    assert_eq!(m.attrs.speed, 0.5);
    assert_eq!(base_value(&m, Attr::AttackDamage), 7.0);
    assert_eq!(m.attrs.attack_damage, 7.0);
}
/// #3887: Weakness and Slowness (and Health Boost) carry attribute
/// modifiers in vanilla (`MobEffects`), and every effect's amount is
/// scaled by the amplifier plus one (`MobEffect.addAttributeModifier`);
/// before this only strength and speed were mapped.
#[test]
fn weakness_slowness_and_health_boost_carry_attribute_modifiers() {
    let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
    let effect_modifier = |effect: &str, amplifier: i32, attr: Attr| {
        effect_modifiers(effect, amplifier)
            .find(|(a, ..)| *a == attr)
            .map(|(_, _, amount, op)| (amount, op))
    };
    let modifier = |effect: &str, amplifier: i32, attr: Attr| {
        effect_modifier(effect, amplifier, attr).expect("the effect should carry a modifier")
    };
    // MobEffects.WEAKNESS: attack damage -4 per level, ADD_VALUE.
    let (amount, op) = modifier("minecraft:weakness", 0, Attr::AttackDamage);
    assert!(close(amount, -4.0));
    assert_eq!(op, Op::AddValue);
    let (amount, _) = modifier("weakness", 1, Attr::AttackDamage);
    assert!(close(amount, -8.0));
    // MobEffects.SLOWNESS: movement speed -0.15F per level, ADD_MULTIPLIED_TOTAL.
    let (amount, op) = modifier("minecraft:slowness", 0, Attr::MovementSpeed);
    assert!(close(amount, f64::from(-0.15f32)));
    assert_eq!(op, Op::AddMultipliedTotal);
    let (amount, _) = modifier("slowness", 1, Attr::MovementSpeed);
    assert!(close(amount, f64::from(-0.15f32) * 2.0));
    // MobEffects.HEALTH_BOOST: max health +4 per level, ADD_VALUE.
    let (amount, op) = modifier("minecraft:health_boost", 0, Attr::MaxHealth);
    assert!(close(amount, 4.0));
    assert_eq!(op, Op::AddValue);
    // The effects that already worked keep their vanilla amounts.
    let (amount, _) = modifier("strength", 0, Attr::AttackDamage);
    assert!(close(amount, 3.0));
    let (amount, _) = modifier("speed", 0, Attr::MovementSpeed);
    assert!(close(amount, f64::from(0.2f32)));
    // An effect does not touch attributes it does not modify.
    assert!(effect_modifier("weakness", 0, Attr::MovementSpeed).is_none());
    assert!(effect_modifier("poison", 0, Attr::AttackDamage).is_none());
}
/// A content-mod effect declaring a movement-speed modifier scales a mob's
/// and a player's speed by `amount * (amplifier + 1)` while active, and
/// removes it on expiry.
#[test]
fn mod_effect_attribute_modifiers_scale_mob_and_player_speed_until_expiry() {
    let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
    crate::entity_nbt::sheep_nbt_tests::register_test_mod_effects();
    let bind_id = crate::brewing::effect("testfx:slow_bind").unwrap().id;

    // Mob attribute path (`finalize::value`).
    let kind = crate::mobs::sensor_scan_tests::kind();
    let mut mob = crate::mobs::Mob::new(
        1,
        kind,
        horizon_core::geometry::Vec3::new(0.0, 4.0, 0.0),
        0.0,
    );
    set_base(&mut mob, Attr::MovementSpeed, 0.5);
    assert!(close(value(&mob, Attr::MovementSpeed), 0.5));

    mob.add_effect(bind_id, 20, 0);
    assert!(close(value(&mob, Attr::MovementSpeed), 0.5 * (1.0 - 0.2)));

    mob.add_effect(bind_id, 20, 1);
    assert!(close(value(&mob, Attr::MovementSpeed), 0.5 * (1.0 - 0.4)));

    mob.retain_effects(|_| false);
    assert!(close(value(&mob, Attr::MovementSpeed), 0.5));

    // Player attribute path (`PlayerEffects::modifiers` + `living_attributes::set_modifier`).
    let bits = |v: f64| format!("{:016x}", v.to_bits());
    let catalog = std::sync::Arc::new(
        horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
            "data_version": horizon_world::DATA_VERSION,
            "attributes": [
                { "id": "minecraft:movement_speed", "default": bits(0.7), "min": bits(0.0), "max": bits(1024.0), "syncable": true }
            ],
            "entities": {
                "minecraft:player": { "minecraft:movement_speed": bits(0.1) }
            }
        }))
        .unwrap(),
    );
    let mut map = crate::living_attributes::new_live(&catalog, "minecraft:player").unwrap();
    let mut fx = crate::effects::PlayerEffects::default();
    let mut applied: Vec<(&'static str, &'static str, f64, &'static str)> = Vec::new();
    let sync_player = |fx: &crate::effects::PlayerEffects,
                       applied: &mut Vec<(&'static str, &'static str, f64, &'static str)>,
                       map: &mut crate::living_attributes::Live| {
        if !fx.modifiers_match(applied) {
            let next = fx.modifiers();
            for (attr, id, _, op) in applied.iter() {
                crate::living_attributes::set_modifier(map, attr, id, 0.0, op, false).unwrap();
            }
            for (attr, id, amount, op) in &next {
                crate::living_attributes::set_modifier(map, attr, id, *amount, op, true).unwrap();
            }
            *applied = next;
        }
    };
    let speed = |map: &crate::living_attributes::Live| {
        map.value_of(
            "minecraft:movement_speed",
            horizon_world::attribute_map::ValueKind::Computed,
        )
        .unwrap()
    };

    assert!(close(speed(&map), 0.1));
    fx.add(crate::effects::EffectInstance::new(bind_id, 2, 0));
    sync_player(&fx, &mut applied, &mut map);
    assert!(close(speed(&map), 0.1 * (1.0 - 0.2)));

    fx.add(crate::effects::EffectInstance::new(bind_id, 1, 1));
    sync_player(&fx, &mut applied, &mut map);
    assert!(close(speed(&map), 0.1 * (1.0 - 0.4)));

    // After 1 tick, level II expires and falls back to hidden level I (1 tick left).
    fx.tick();
    sync_player(&fx, &mut applied, &mut map);
    assert!(close(speed(&map), 0.1 * (1.0 - 0.2)));

    // After 1 more tick, the effect expires completely and speed returns to base.
    fx.tick();
    sync_player(&fx, &mut applied, &mut map);
    assert!(close(speed(&map), 0.1));
}
#[test]
fn villager_types_by_biome() {
    assert_eq!(villager_type("minecraft:badlands"), 1);
    assert_eq!(villager_type("minecraft:grove"), 4);
    assert_eq!(villager_type("minecraft:plains"), 0);
}
/// A worn piece that wears (Thorns' `ChangeItemDamage`) keeps its
/// enchantments and trim, and the next wear adds to the last.
#[test]
fn a_worn_piece_keeps_its_enchantments_and_trim_as_it_wears() {
    let kind = crate::mobs::sensor_scan_tests::kind();
    let mut m = crate::mobs::Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
    set_item(&mut m, CHEST, "minecraft:iron_chestplate");
    set_slot_enchantments(&mut m, CHEST, vec![(Arc::from("minecraft:thorns"), 3)]);
    let trim: gear::Trim = ("minecraft:gold".into(), "minecraft:coast".into());
    gear::set_trim(&mut m, gear::CHEST, Some(trim.clone()));
    set_slot_damage(&mut m, CHEST, 2);
    set_slot_damage(&mut m, CHEST, 5);
    let worn = item_stack(&m, CHEST).unwrap();
    assert_eq!(worn.damage, 5);
    assert_eq!(worn.enchantment_level("minecraft:thorns"), 3);
    assert_eq!(worn.data().and_then(|d| d.trim.clone()), Some(trim));
}
#[test]
fn october_31_is_halloween() {
    assert!(halloween_date(10, 31));
    assert!(!halloween_date(10, 30));
    assert!(!halloween_date(11, 1));
    assert!(!halloween_date(1, 1));
}
