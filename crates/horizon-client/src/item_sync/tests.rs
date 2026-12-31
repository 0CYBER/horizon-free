use super::*;
use horizon_protocol::buf::Writer;
use horizon_protocol::item::Slot;
use horizon_protocol::registry::Ids;
use std::path::Path;

/// `Equippable.equipSound` is the stack's component's own: a replaced
/// component without one plays the generic sound, a removed one none.
#[test]
fn equippable_equip_sound_comes_from_the_stack() {
    let mut stack = ItemStack::new("minecraft:golden_helmet", 1);
    stack.data_mut().set_other(
        "minecraft:equippable",
        Some(Tag::compound([("slot", Tag::String("head".into()))])),
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("items.json").exists() {
        return;
    }
    let defaults = horizon_world::item_defaults::shared(&root).unwrap();
    let items =
        crate::items::Items::tags_only(&root, &horizon_world::loot::PackOverlay::NONE, &defaults)
            .unwrap();
    assert_eq!(equip_sound(&stack, &items), None);
    stack.data_mut().set_other(
        "minecraft:equippable",
        Some(Tag::compound([
            ("slot", Tag::String("head".into())),
            (
                "equip_sound",
                Tag::String("minecraft:item.armor.equip_gold".into()),
            ),
        ])),
    );
    assert_eq!(
        equip_sound(&stack, &items).as_deref(),
        Some("minecraft:item.armor.equip_gold")
    );
    stack.data_mut().set_other(
        "!minecraft:equippable",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert_eq!(equip_sound(&stack, &items), None);
}
/// `Equippable.damageOnHurt` is the stack's component's own: true when a
/// replaced component leaves it out, false when the component is removed.
#[test]
fn equippable_damage_on_hurt_comes_from_the_stack() {
    let mut stack = ItemStack::new("minecraft:golden_helmet", 1);
    assert!(damage_on_hurt(&stack, true));
    stack.data_mut().set_other(
        "minecraft:equippable",
        Some(Tag::compound([
            ("slot", Tag::String("head".into())),
            ("damage_on_hurt", Tag::Byte(0)),
        ])),
    );
    assert!(!damage_on_hurt(&stack, true));
    assert!(!damage_on_hurt(&stack, false));
    assert!(!damage_on_hurt(
        &ItemStack::new("minecraft:golden_helmet", 1),
        false
    ));
    stack.data_mut().set_other(
        "!minecraft:equippable",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert!(!damage_on_hurt(&stack, true));
}
/// A chestplate a server made a glider: its patch adds `glider` and an
/// `equippable` for the chest, or takes `glider` away again.
#[test]
fn a_servers_patch_makes_any_item_a_glider() {
    let with_patch = |patch: &[u8]| {
        let mut stack = ItemStack::new("minecraft:diamond_chestplate", 1);
        stack.data_mut().wire =
            crate::item_data::Wire::new(stack.clone(), Arc::from(patch.to_vec()));
        stack
    };
    // Equippable: slot 3 (chest), a present sound reference, no asset,
    // overlay or allowed entities, its five flags, a present shearing sound.
    let equippable = [3, 1, 1, 0, 0, 0, 1, 1, 1, 0, 0, 1, 1];
    let mut adds = vec![
        2,
        0,
        component::GLIDER as u8,
        0,
        component::EQUIPPABLE as u8,
    ];
    adds.push(equippable.len() as u8);
    adds.extend(equippable);
    assert_eq!(
        glider_and_slot(&with_patch(&adds), false, Some("head".into())),
        (true, Some("chest".into()))
    );
    let removes = [0, 1, component::GLIDER as u8];
    assert_eq!(
        glider_and_slot(&with_patch(&removes), true, Some("chest".into())),
        (false, Some("chest".into()))
    );
    // No data: the item's own.
    let plain = ItemStack::new("minecraft:elytra", 1);
    assert_eq!(
        glider_and_slot(&plain, true, Some("chest".into())),
        (true, Some("chest".into()))
    );
}

/// A command's chestplate (`/give @s diamond_chestplate[glider={},
/// equippable={slot:"chest"}]`) keeps both as saved components.
#[test]
fn saved_components_make_any_item_a_glider() {
    let mut stack = ItemStack::new("minecraft:diamond_chestplate", 1);
    stack.data_mut().other = vec![
        ("minecraft:glider".into(), Tag::Compound(Default::default())),
        (
            "minecraft:equippable".into(),
            Tag::compound([("slot", Tag::String("chest".into()))]),
        ),
    ];
    assert_eq!(
        glider_and_slot(&stack, false, Some("chest".into())),
        (true, Some("chest".into()))
    );
    stack.data_mut().other = vec![(
        "!minecraft:equippable".into(),
        Tag::Compound(Default::default()),
    )];
    assert_eq!(glider_and_slot(&stack, true, Some("chest".into())).1, None);
}

/// A command's stick (`/give @s stick[consumable={}]`) gains consumable behaviour.
#[test]
fn saved_components_make_any_item_consumable() {
    let items = crate::items::Items::for_tests(Default::default());
    let mut stack = ItemStack::new("minecraft:stick", 1);
    assert!(consumable(&stack, &items).is_none());

    // /give @s stick[consumable={}]
    stack.data_mut().set_other(
        "minecraft:consumable",
        Some(Tag::Compound(Default::default())),
    );
    let c = consumable(&stack, &items).expect("stick has consumable component");
    assert_eq!(c.seconds, 1.6);
    assert_eq!(c.ticks(), 32);
    assert_eq!(c.animation, UseAnimation::Eat);
    assert_eq!(c.sound, None);
    assert!(c.particles);

    // /give @s stick[consumable={consume_seconds:3.0f,animation:"drink",sound:"minecraft:entity.generic.drink"}]
    stack.data_mut().set_other(
        "minecraft:consumable",
        Some(Tag::compound([
            ("consume_seconds", Tag::Float(3.0f32.to_bits())),
            ("animation", Tag::String("drink".into())),
            (
                "sound",
                Tag::String("minecraft:entity.generic.drink".into()),
            ),
            ("has_consume_particles", Tag::Byte(0)),
        ])),
    );
    let c = consumable(&stack, &items).expect("custom drink stick");
    assert_eq!(c.seconds, 3.0);
    assert_eq!(c.ticks(), 60);
    assert_eq!(c.animation, UseAnimation::Drink);
    assert_eq!(c.sound.as_deref(), Some("minecraft:entity.generic.drink"));
    assert!(!c.particles);

    // removal !minecraft:consumable
    stack.data_mut().other = vec![(
        "!minecraft:consumable".into(),
        Tag::Compound(Default::default()),
    )];
    assert!(consumable(&stack, &items).is_none());
}

/// `ItemUseAnimation.STREAM_CODEC` is the ordinal, not eat-or-drink.
#[test]
fn every_use_animation_id_is_read_back() {
    for (id, animation) in [
        (0, UseAnimation::None),
        (8, UseAnimation::TootHorn),
        (11, UseAnimation::Spear),
    ] {
        let mut w = Writer::new();
        w.f32(1.6);
        w.varint(id);
        w.bool(true);
        w.varint(0);
        w.string("minecraft:entity.generic.eat");
        w.bool(false);
        w.bool(true);
        w.varint(0);
        assert_eq!(
            decode_consumable_bytes(&w.data).unwrap().animation,
            animation
        );
    }
}

/// `ItemUseAnimation.STREAM_CODEC` uses `ByIdMap.OutOfBoundsStrategy.ZERO`:
/// invalid wire IDs decode as none, unlike an omitted saved animation's eat.
#[test]
fn invalid_use_animation_ids_decode_as_none() {
    for id in [i32::MIN, -1, 12, i32::MAX] {
        let mut w = Writer::new();
        w.f32(1.6);
        w.varint(id);
        w.bool(true);
        w.varint(0);
        w.string("minecraft:entity.generic.eat");
        w.bool(false);
        w.bool(true);
        w.varint(0);
        assert_eq!(
            decode_consumable_bytes(&w.data).unwrap().animation,
            UseAnimation::None,
            "wire animation ID {id}"
        );
        let tag = consumable_tag(&w.data, &Builtin::default()).unwrap();
        assert_eq!(
            tag.get("animation"),
            Some(&Tag::String("none".into())),
            "saved animation for wire ID {id}"
        );
    }
}

/// A server's component patch adding or removing consumable.
#[test]
fn server_patch_makes_any_item_consumable() {
    let items = crate::items::Items::for_tests(Default::default());
    let with_patch = |patch: &[u8]| {
        let mut stack = ItemStack::new("minecraft:stick", 1);
        stack.data_mut().wire =
            crate::item_data::Wire::new(stack.clone(), Arc::from(patch.to_vec()));
        stack
    };

    let mut r = Writer::new();
    r.f32(2.0);
    r.varint(2); // Drink
    r.bool(true); // A sound (optional since 26.4)
    r.varint(0); // Direct sound
    r.string("minecraft:custom_drink");
    r.bool(false); // No fixed sound range
    r.bool(true); // particles
    r.varint(0); // 0 effects
    let consumable_bytes = r.data;

    let mut adds = vec![
        1, // 1 added
        0, // 0 removed
        component::CONSUMABLE as u8,
    ];
    adds.push(consumable_bytes.len() as u8);
    adds.extend(consumable_bytes);

    let stack = with_patch(&adds);
    let c = consumable(&stack, &items).expect("wire patch consumable");
    assert_eq!(c.seconds, 2.0);
    assert_eq!(c.animation, UseAnimation::Drink);
    assert_eq!(c.sound.as_deref(), Some("minecraft:custom_drink"));
    assert!(c.particles);

    // Removal
    let removes = [0, 1, component::CONSUMABLE as u8];
    let stack_removed = with_patch(&removes);
    assert!(consumable(&stack_removed, &items).is_none());

    // Wire patch with on_consume_effects and registered sound holder
    let mut r = Writer::new();
    r.f32(1.6);
    r.varint(2); // Drink
    r.bool(true); // a sound (26.4: optional)
    r.varint(1); // Registered sound holder (id 0 + 1)
    r.bool(true); // particles
    r.varint(2); // 2 effects
    r.varint(2); // ClearAllEffects (type 2)
    r.varint(1); // RemoveEffects (type 1)
    r.varint(2); // holder set of 1 entry
    r.varint(0); // mob effect id 0
    let consumable_bytes = r.data;

    // Not the honey bottle's own sound, so a fallback to the prototype shows.
    let sounds = Ids::from_names(vec!["minecraft:entity.generic.drink".into()]);
    let mob_effects = Ids::from_names(vec!["minecraft:poison".into()]);
    let item_ids = Ids::from_names(vec!["minecraft:honey_bottle".into()]);
    let mut comp_names = vec![String::new(); component::CONSUMABLE as usize + 1];
    comp_names[component::CONSUMABLE as usize] = "minecraft:consumable".into();
    let comp_ids = Ids::from_names(comp_names);
    let mut registries = std::collections::HashMap::new();
    registries.insert("minecraft:sound_event".into(), sounds);
    registries.insert("minecraft:mob_effect".into(), mob_effects);
    registries.insert("minecraft:item".into(), item_ids);
    registries.insert("minecraft:data_component_type".into(), comp_ids);
    let builtin = Builtin { registries };

    let decoded = decode_consumable_bytes_with(&consumable_bytes, Some(&builtin))
        .expect("decoded with builtin");
    assert_eq!(decoded.animation, UseAnimation::Drink);
    assert_eq!(
        decoded.sound.as_deref(),
        Some("minecraft:entity.generic.drink")
    );
    let effects = vec![
        ConsumeEffect::ClearAllEffects,
        ConsumeEffect::RemoveEffects(vec!["minecraft:poison".into()]),
    ];
    assert_eq!(decoded.effects, effects);

    // Creative client / network stack via from_network & components_tag
    let mut s = horizon_protocol::item::Stack::new(0, 1);
    s.added.push((
        component::CONSUMABLE,
        horizon_protocol::item::Component::Raw(consumable_bytes),
    ));
    let synced = horizon_protocol::registry::Dynamic::default();
    let net_stack = from_network(&s, &builtin, &synced);
    let net_c = consumable(&net_stack, &items).expect("network stack consumable");
    assert_eq!(net_c.animation, UseAnimation::Drink);
    assert_eq!(
        net_c.sound.as_deref(),
        Some("minecraft:entity.generic.drink")
    );
    assert_eq!(net_c.effects, effects);
}

#[test]
fn food_can_always_eat_comes_from_the_stack() {
    let mut stack = ItemStack::new("minecraft:apple", 1);
    stack.data_mut().set_other(
        "minecraft:food",
        Some(Tag::compound([("can_always_eat", Tag::Byte(1))])),
    );
    assert!(can_always_eat(&stack, false));
    assert!(!can_always_eat(
        &ItemStack::new("minecraft:apple", 1),
        false
    ));
    stack.data_mut().set_other(
        "!minecraft:food",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert!(!can_always_eat(&stack, true));
}

#[test]
fn consumable_seconds_come_from_the_stack() {
    let mut stack = ItemStack::new("minecraft:apple", 1);
    stack.data_mut().set_other(
        "minecraft:consumable",
        Some(Tag::compound([(
            "consume_seconds",
            Tag::Float(0.5f32.to_bits()),
        )])),
    );
    assert_eq!(stack.consumable(None).map(|c| c.seconds), Some(0.5));
    stack.data_mut().set_other(
        "!minecraft:consumable",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert_eq!(stack.consumable(None).map(|c| c.seconds), None);
}

#[test]
fn use_remainder_comes_from_the_stack() {
    let mut stack = ItemStack::new("minecraft:mushroom_stew", 1);
    stack.data_mut().set_other(
        "minecraft:use_remainder",
        Some(Tag::compound([
            ("id", Tag::String("minecraft:bowl".into())),
            ("count", Tag::Int(2)),
            (
                "components",
                Tag::compound([("minecraft:damage", Tag::Int(3))]),
            ),
        ])),
    );
    let left = use_remainder(&stack, None).unwrap();
    assert_eq!(
        (&*left.item, left.count, left.damage),
        ("minecraft:bowl", 2, 3)
    );
    stack.data_mut().set_other(
        "!minecraft:use_remainder",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert_eq!(
        use_remainder(&stack, Some("minecraft:glass_bottle".into())),
        None
    );
}

#[test]
fn dispensable_comes_from_the_stack() {
    let mut stack = ItemStack::new("minecraft:golden_helmet", 1);
    stack.data_mut().set_other(
        "minecraft:equippable",
        Some(Tag::compound([
            ("slot", Tag::String("head".into())),
            ("dispensable", Tag::Byte(0)),
        ])),
    );
    assert!(!dispensable(&stack, true));
    stack.data_mut().set_other(
        "!minecraft:equippable",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert!(!dispensable(&stack, true));
}

#[test]
fn food_nutrition_comes_from_the_stack() {
    let mut stack = ItemStack::new("minecraft:apple", 1);
    stack.data_mut().set_other(
        "minecraft:food",
        Some(Tag::compound([
            ("nutrition", Tag::Int(9)),
            ("saturation", Tag::Float(4.5f32.to_bits())),
        ])),
    );
    assert_eq!(food(&stack, Some((4, 2.4))), Some((9, 4.5)));
    stack.data_mut().set_other(
        "!minecraft:food",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert_eq!(food(&stack, Some((4, 2.4))), None);
}

#[test]
fn consumable_animation_comes_from_the_stack() {
    let mut stack = ItemStack::new("minecraft:apple", 1);
    stack.data_mut().set_other(
        "minecraft:consumable",
        Some(Tag::compound([("animation", Tag::String("drink".into()))])),
    );
    assert_eq!(
        stack.consumable(None).map(|c| c.animation),
        Some(UseAnimation::Drink)
    );
    for name in ["none", "unknown_animation"] {
        stack.data_mut().set_other(
            "minecraft:consumable",
            Some(Tag::compound([("animation", Tag::String(name.into()))])),
        );
        assert_eq!(
            stack.consumable(None).map(|c| c.animation),
            Some(UseAnimation::None)
        );
    }
    stack.data_mut().set_other(
        "!minecraft:consumable",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert_eq!(stack.consumable(None).map(|c| c.animation), None);
}

#[test]
fn consumable_sound_comes_from_the_stack() {
    let mut stack = ItemStack::new("minecraft:apple", 1);
    stack.data_mut().set_other(
        "minecraft:consumable",
        Some(Tag::compound([(
            "sound",
            Tag::String("minecraft:entity.generic.drink".into()),
        )])),
    );
    assert_eq!(
        stack.consumable(None).and_then(|c| c.sound.clone()),
        Some("minecraft:entity.generic.drink".to_owned())
    );
    stack.data_mut().set_other(
        "!minecraft:consumable",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert!(stack.consumable(None).is_none());
}

#[test]
fn consumable_particles_come_from_the_stack() {
    let mut stack = ItemStack::new("minecraft:apple", 1);
    stack.data_mut().set_other(
        "minecraft:consumable",
        Some(Tag::compound([("has_consume_particles", Tag::Byte(0))])),
    );
    assert_eq!(stack.consumable(None).map(|c| c.particles), Some(false));
    stack.data_mut().set_other(
        "!minecraft:consumable",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert_eq!(stack.consumable(None).map(|c| c.particles), None);
}

/// Replacing a saved consumable uses codec defaults, not previous fields or effects.
#[test]
fn a_stacks_consumable_takes_the_codecs_defaults() {
    let mut stack = ItemStack::new("minecraft:honey_bottle", 1);
    assert!(stack.consumable(None).is_none());
    stack.data_mut().set_other(
        "minecraft:consumable",
        Some(Tag::compound([
            ("consume_seconds", Tag::Float(2.0f32.to_bits())),
            ("animation", Tag::String("drink".into())),
            (
                "sound",
                Tag::String("minecraft:item.honey_bottle.drink".into()),
            ),
            ("has_consume_particles", Tag::Byte(0)),
            (
                "on_consume_effects",
                Tag::List(vec![Tag::compound([(
                    "type",
                    Tag::String("minecraft:clear_all_effects".into()),
                )])]),
            ),
        ])),
    );
    let previous = stack.consumable(None).unwrap();
    assert_eq!(previous.seconds, 2.0);
    assert_eq!(previous.animation, UseAnimation::Drink);
    assert_eq!(
        previous.sound.as_deref(),
        Some("minecraft:item.honey_bottle.drink")
    );
    assert!(!previous.particles);
    assert_eq!(previous.effects, [ConsumeEffect::ClearAllEffects]);
    stack.data_mut().set_other(
        "minecraft:consumable",
        Some(Tag::compound([(
            "sound",
            Tag::compound([(
                "sound_id",
                Tag::String("minecraft:entity.generic.drink".into()),
            )]),
        )])),
    );
    let c = stack.consumable(None).expect("saved consumable");
    assert_eq!(c.seconds, 1.6);
    assert_eq!(c.animation, UseAnimation::Eat);
    assert_eq!(c.sound.as_deref(), Some("minecraft:entity.generic.drink"));
    assert!(c.particles);
    assert!(c.effects.is_empty(), "replacement removes previous effects");
    stack.data_mut().set_other(
        "!minecraft:consumable",
        Some(Tag::Compound(Default::default())),
    );
    assert!(stack.consumable(None).is_none());
}

#[test]
fn merchant_water_cost_survives_the_offer_packet() {
    use horizon_protocol::packets::play::{NetOffer, Offers};
    let mut components = vec![String::new(); component::POTION_CONTENTS as usize + 1];
    components[component::POTION_CONTENTS as usize] = "minecraft:potion_contents".into();
    let builtin = Builtin {
        registries: [
            (
                "minecraft:item".into(),
                Ids::from_names(vec!["minecraft:potion".into(), "minecraft:emerald".into()]),
            ),
            (
                "minecraft:potion".into(),
                Ids::from_names(vec!["minecraft:water".into()]),
            ),
            (
                "minecraft:data_component_type".into(),
                Ids::from_names(components),
            ),
        ]
        .into(),
    };
    let dynamic = Dynamic::default();
    let water = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water");
    let wire = crate::lan::guest::stack_to_network(
        |name| builtin.get("minecraft:item").unwrap().id(name).unwrap(),
        |registry, name| builtin.get(registry)?.id(name),
        &Some(water.clone()),
    )
    .unwrap();
    let offers = vec![NetOffer {
        cost_a: wire.into(),
        result: Stack::new(1, 1),
        cost_b: Some(Stack::new(1, 2).into()),
        out_of_stock: false,
        uses: 0,
        max_uses: 2,
        xp: 0,
        special_price: 0,
        price_multiplier: 0.05,
        demand: 0,
    }];
    let mut w = Writer::new();
    Offers::write(&offers, &mut w);
    let mut r = Reader::new(&w.data);
    let decoded = Offers::read(&mut r).unwrap();
    assert_eq!(r.remaining(), 0);
    let cost = crate::merchant::ItemCost {
        stack: from_network(&decoded[0].cost_a.clone().into(), &builtin, &dynamic),
    };
    assert_eq!(cost.stack, water);
    assert_eq!(cost.stack.potion(), Some("minecraft:water"));
    let authoritative = crate::merchant::ItemCost {
        stack: water.clone(),
    };
    for payment in [
        water,
        ItemStack::new("minecraft:potion", 1).with_potion("minecraft:swiftness"),
        ItemStack::new("minecraft:potion", 1),
    ] {
        assert_eq!(cost.test(&payment), authoritative.test(&payment));
    }
    assert!(cost.test(&ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water")));
    assert!(!cost.test(&ItemStack::new("minecraft:potion", 1).with_potion("minecraft:swiftness")));
    let emerald = crate::merchant::ItemCost {
        stack: from_network(
            &decoded[0].cost_b.clone().unwrap().into(),
            &builtin,
            &dynamic,
        ),
    };
    assert!(emerald.test(&ItemStack::new("minecraft:emerald", 2)));
}

fn item_registries(items: &[&str], components: Vec<String>) -> Builtin {
    Builtin {
        registries: [
            (
                "minecraft:item".into(),
                Ids::from_names(items.iter().map(|s| s.to_string()).collect()),
            ),
            (
                "minecraft:data_component_type".into(),
                Ids::from_names(components),
            ),
        ]
        .into(),
    }
}

mod wire_components;
mod wire_sync;
