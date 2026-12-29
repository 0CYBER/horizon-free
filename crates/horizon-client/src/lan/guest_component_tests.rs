//! `network_stack`'s built-in components: the equipment and combat ones against the bytes the
//! vanilla 26.4.1 server sends, and which types of the pinned registry it can send at all.
use super::*;
use horizon_core::nbt::{Tag, parse_snbt};
use horizon_protocol::buf::{Codec, Reader, Writer};
use horizon_protocol::item::{Slot, component};
use horizon_protocol::registry::{Builtin, Dynamic, Ids};

/// Ids of the vanilla 26.4.1 server the bytes below come from.
const VANILLA_IDS: [(&str, &str, i32); 21] = [
    ("minecraft:item", "minecraft:diamond", 1035),
    ("minecraft:item", "minecraft:stick", 1083),
    ("minecraft:item", "minecraft:goat_horn", 1530),
    ("minecraft:sound_event", "minecraft:entity.cow.ambient", 315),
    ("minecraft:sound_event", "minecraft:item.shears.snip", 999),
    ("minecraft:sound_event", "minecraft:item.shield.break", 1007),
    ("minecraft:sound_event", "minecraft:item.spear.hit", 1046),
    ("minecraft:sound_event", "minecraft:item.spear.attack", 1047),
    ("minecraft:entity_type", "minecraft:cow", 30),
    ("minecraft:entity_type", "minecraft:creeper", 32),
    ("minecraft:entity_type", "minecraft:pig", 103),
    ("minecraft:entity_type", "minecraft:piglin", 104),
    ("minecraft:entity_type", "minecraft:piglin_brute", 105),
    ("minecraft:entity_type", "minecraft:player", 161),
    ("minecraft:mob_effect", "minecraft:regeneration", 9),
    ("minecraft:mob_effect", "minecraft:fire_resistance", 11),
    ("minecraft:mob_effect", "minecraft:poison", 18),
    ("minecraft:mob_effect", "minecraft:wither", 19),
    ("minecraft:damage_type", "minecraft:in_fire", 21),
    ("minecraft:damage_type", "minecraft:lava", 24),
    ("minecraft:damage_type", "minecraft:spear", 37),
];

fn vanilla_id(registry: &str, name: &str) -> Option<i32> {
    VANILLA_IDS
        .iter()
        .find(|(r, n, _)| (*r, *n) == (registry, name))
        .map(|(_, _, id)| *id)
}

/// What the vanilla 26.4.1 server put in the slot packet for
/// `give <player> stick[<component>=<value>]`: count, item, added, removed, the component.
const VANILLA_STACKS: [(&str, &str, &str); 43] = [
    (
        "equippable",
        r#"{slot:"chest",asset_id:"minecraft:diamond"}"#,
        "01bb08010020030001116d696e6563726166743a6469616d6f6e640000010101000000",
    ),
    (
        "equippable",
        r#"{slot:"head",equip_sound:"minecraft:entity.cow.ambient",asset_id:"a:b",camera_overlay:"a:c",allowed_entities:["minecraft:cow","minecraft:pig"],dispensable:0b,shearing_sound:{sound_id:"a:d"}}"#,
        "01bb080100200401bc020103613a620103613a6301031e670001010000010003613a6400",
    ),
    (
        "equippable",
        r##"{slot:"body",equip_sound:{sound_id:"a:e",range:4.0f},allowed_entities:"#minecraft:can_equip_harness",swappable:0b,damage_on_hurt:0b,equip_on_interact:1b,can_be_sheared:1b,shearing_sound:"minecraft:item.shears.snip"}"##,
        "01bb0801002006010003613a650140800000000001001b6d696e6563726166743a63616e5f65717569705f6861726e657373010000010101e807",
    ),
    (
        "equippable",
        r#"{slot:"mainhand",allowed_entities:"minecraft:player"}"#,
        "01bb08010020000000000102a101010101000000",
    ),
    (
        "equippable",
        r#"{slot:"offhand"}"#,
        "01bb080100200500000000010101000000",
    ),
    (
        "equippable",
        r#"{slot:"feet"}"#,
        "01bb080100200100000000010101000000",
    ),
    (
        "equippable",
        r#"{slot:"legs"}"#,
        "01bb080100200200000000010101000000",
    ),
    (
        "equippable",
        r#"{slot:"saddle",allowed_entities:[]}"#,
        "01bb08010020070000000101010101000000",
    ),
    ("enchantable", "{value:1}", "01bb0801001f01"),
    ("enchantable", "{value:300}", "01bb0801001fac02"),
    (
        "repairable",
        r#"{items:"minecraft:diamond"}"#,
        "01bb08010021028b08",
    ),
    (
        "repairable",
        r##"{items:"#minecraft:planks"}"##,
        "01bb0801002100106d696e6563726166743a706c616e6b73",
    ),
    (
        "repairable",
        r#"{items:["minecraft:diamond","minecraft:stick"]}"#,
        "01bb08010021038b08bb08",
    ),
    ("repairable", "{items:[]}", "01bb0801002101"),
    ("weapon", "{}", "01bb0801001d0100000000"),
    (
        "weapon",
        "{item_damage_per_attack:0,disable_blocking_for_seconds:5.0f}",
        "01bb0801001d0040a00000",
    ),
    (
        "weapon",
        "{item_damage_per_attack:200,disable_blocking_for_seconds:0.25d}",
        "01bb0801001dc8013e800000",
    ),
    (
        "attack_range",
        "{}",
        "01bb0801001e00000000404000000000000040a000003e99999a3f800000",
    ),
    (
        "attack_range",
        "{min_reach:2.0f,max_reach:4.5f,min_creative_reach:1.0f,max_creative_reach:6.5f,hitbox_margin:0.125f,mob_factor:0.5f}",
        "01bb0801001e40000000409000003f80000040d000003e0000003f000000",
    ),
    ("piercing_weapon", "{}", "01bb0801002601000000"),
    (
        "piercing_weapon",
        r#"{deals_knockback:0b,dismounts:1b,hit_sound:"minecraft:item.spear.hit"}"#,
        "01bb08010026000100019708",
    ),
    (
        "piercing_weapon",
        r#"{sound:"minecraft:item.spear.attack",hit_sound:{sound_id:"a:hit",range:3.0f}}"#,
        "01bb080100260100019808010005613a6869740140400000",
    ),
    (
        "blocks_attacks",
        "{}",
        "01bb08010025000000003f8000000142b4000000000000003f8000003f800000000000003f800000000000",
    ),
    (
        "blocks_attacks",
        r##"{block_delay_seconds:1.0f,damage_reductions:[{type:"minecraft:lava",base:1.0f,factor:0.5f}],bypassed_by:"#minecraft:is_fire",block_sound:"minecraft:entity.cow.ambient"}"##,
        "01bb080100253f8000003f8000000142b400000102183f8000003f0000003f800000000000003f8000000100116d696e6563726166743a69735f6669726501bc0200",
    ),
    (
        "blocks_attacks",
        r##"{block_delay_seconds:0.25f,disable_cooldown_scale:0.5f,damage_reductions:[{horizontal_blocking_angle:45.0f,base:2.0f,factor:0.0f},{type:"#minecraft:is_fire",base:0.0f,factor:1.0f},{type:["minecraft:lava","minecraft:in_fire"],base:0.0f,factor:1.0f}],item_damage:{threshold:3.0f,base:1.0f,factor:2.0f},bypassed_by:["minecraft:lava","minecraft:in_fire"],disabled_sound:"minecraft:item.shield.break"}"##,
        "01bb080100253e8000003f000000034234000000400000000000000042b400000100116d696e6563726166743a69735f66697265000000003f80000042b4000001031815000000003f800000404000003f80000040000000010318150001f007",
    ),
    (
        "blocks_attacks",
        r#"{damage_reductions:[],block_sound:{sound_id:"a:block"},disabled_sound:{sound_id:"a:broken",range:2.0f}}"#,
        "01bb08010025000000003f800000003f800000000000003f80000000010007613a626c6f636b00010008613a62726f6b656e0140000000",
    ),
    (
        "damage_resistant",
        r##"{types:"#minecraft:is_fire"}"##,
        "01bb0801001b00116d696e6563726166743a69735f66697265",
    ),
    (
        "damage_resistant",
        r#"{types:["minecraft:lava","minecraft:in_fire"]}"#,
        "01bb0801001b031815",
    ),
    (
        "damage_resistant",
        r#"{types:"minecraft:lava"}"#,
        "01bb0801001b0218",
    ),
    ("damage_type", r#""minecraft:spear""#, "01bb0801000825"),
    ("damage_type", r#""minecraft:lava""#, "01bb0801000818"),
    ("minimum_attack_charge", "1.0f", "01bb080100073f800000"),
    ("minimum_attack_charge", "0.5f", "01bb080100073f000000"),
    ("minimum_attack_charge", "0.0f", "01bb0801000700000000"),
    (
        "attack_animation",
        r#"{type:"none",duration:3}"#,
        "01bb080100280003",
    ),
    (
        "attack_animation",
        r#"{type:"whack",duration:200}"#,
        "01bb0801002801c801",
    ),
    (
        "attack_animation",
        r#"{type:"stab",duration:17}"#,
        "01bb080100280211",
    ),
    ("death_protection", "{}", "01bb0801002400"),
    (
        "death_protection",
        r#"{death_effects:[{type:"minecraft:clear_all_effects"},{type:"minecraft:apply_effects",effects:[{id:"minecraft:regeneration",amplifier:1b,duration:900,show_icon:1b},{id:"minecraft:fire_resistance",duration:800,ambient:1b,show_particles:0b}],probability:0.5f},{type:"minecraft:remove_effects",effects:["minecraft:poison","minecraft:wither"]},{type:"minecraft:teleport_randomly",diameter:8.0f},{type:"minecraft:play_sound",sound:"minecraft:entity.cow.ambient"}]}"#,
        "01bb080100240502000209018407000101000b00a006010000003f0000000103121303410000000104bc02",
    ),
    (
        "mob_visibility",
        r#"{targeting_entity_types:"minecraft:creeper",visibility:0.5f}"#,
        "01bb0801005802203f000000",
    ),
    (
        "mob_visibility",
        r#"{targeting_entity_types:["minecraft:piglin","minecraft:piglin_brute"],visibility:0.0f}"#,
        "01bb0801005803686900000000",
    ),
    (
        "mob_visibility",
        r##"{targeting_entity_types:"#minecraft:skeletons",visibility:10.0f}"##,
        "01bb0801005800136d696e6563726166743a736b656c65746f6e7341200000",
    ),
    ("intangible_projectile", "{}", "01bb080100160a00"),
];

fn parse(snbt: &str) -> Tag {
    parse_snbt(snbt).unwrap().0
}

fn stick_with(name: &str, snbt: &str) -> ItemStack {
    let mut stack = ItemStack::new("minecraft:stick", 1);
    stack.data_mut().set_other(name, Some(parse(snbt)));
    stack
}

#[test]
fn equipment_and_combat_components_go_out_as_vanillas_bytes() {
    for (name, snbt, expected) in VANILLA_STACKS {
        let stack = stick_with(&format!("minecraft:{name}"), snbt);
        let sent = stack_to_network(
            |item| vanilla_id("minecraft:item", item).unwrap(),
            vanilla_id,
            &Some(stack),
        );
        let mut w = Writer::new();
        Slot::write(&sent, &mut w);
        let hex: String = w.data.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, expected, "{name}={snbt}");
        // A client reads the component to its end.
        let mut r = Reader::new(&w.data);
        Slot::read(&mut r).unwrap().unwrap();
        assert_eq!(r.remaining(), 0, "{name}={snbt}");
    }
}

/// Values the vanilla server's `give` refuses as malformed: none is sent.
#[test]
fn malformed_equipment_and_combat_components_are_left_out_whole() {
    for (name, snbt) in [
        ("equippable", "{}"),
        ("equippable", r#"{slot:"tail"}"#),
        ("equippable", r#"{slot:"chest",allowed_entities:"a:none"}"#),
        (
            "instrument",
            r#"{sound_event:"minecraft:entity.cow.ambient",use_duration:0.75f,range:0f,description:"Moo"}"#,
        ),
        (
            "instrument",
            r#"{sound_event:"minecraft:entity.cow.ambient",use_duration:0.75f,range:48f,description:{}}"#,
        ),
        ("enchantable", "{}"),
        ("enchantable", "{value:0}"),
        ("repairable", "{}"),
        ("weapon", "{item_damage_per_attack:-1}"),
        ("attack_range", "{max_reach:65.0f}"),
        ("piercing_weapon", r#"{deals_knockback:"x"}"#),
        ("blocks_attacks", "{damage_reductions:[{base:1.0f}]}"),
        ("blocks_attacks", "{damage_reductions:[{factor:1.0f}]}"),
        (
            "blocks_attacks",
            "{damage_reductions:[{base:1.0f,factor:1.0f,horizontal_blocking_angle:0.0f}]}",
        ),
        ("blocks_attacks", "{item_damage:{threshold:1.0f,base:1.0f}}"),
        (
            "blocks_attacks",
            "{item_damage:{threshold:-1.0f,base:1.0f,factor:1.0f}}",
        ),
        ("blocks_attacks", "{block_delay_seconds:-1.0f}"),
        ("blocks_attacks", "{disable_cooldown_scale:-1.0f}"),
        ("damage_resistant", "{}"),
        ("damage_type", r#""a:none""#),
        ("minimum_attack_charge", "1.5f"),
        ("potion_duration_scale", "-0.1f"),
        ("use_effects", "{speed_multiplier:1.1f}"),
        ("use_cooldown", "{seconds:0f}"),
        ("food", "{nutrition:-1,saturation:1f}"),
        ("villager_food", "{nutrition:0}"),
        ("weapon", "{disable_blocking_for_seconds:-1f}"),
        ("interact_animation", "{duration:-1}"),
        ("attack_animation", r#"{type:"spin"}"#),
        ("death_protection", r#"{death_effects:[{type:"a:none"}]}"#),
        (
            "mob_visibility",
            r#"{targeting_entity_types:"minecraft:creeper"}"#,
        ),
        (
            "mob_visibility",
            r#"{targeting_entity_types:"minecraft:creeper",visibility:11.0f}"#,
        ),
        ("intangible_projectile", "1"),
    ] {
        let name = format!("minecraft:{name}");
        let sent = stack_to_network(|_| 1, vanilla_id, &Some(stick_with(&name, snbt))).unwrap();
        assert!(
            sent.added.is_empty() && sent.removed.is_empty(),
            "{name}={snbt}"
        );
    }
}

/// A saved id a client could not read would disconnect it.
#[test]
fn an_equippable_with_an_unreadable_id_is_left_out() {
    let long = "a".repeat(32_767);
    for field in [
        r#"asset_id:"Not An Id""#.to_owned(),
        r#"camera_overlay:"a:b:c""#.to_owned(),
        format!(r#"asset_id:"{long}""#),
        r#"equip_sound:"A:b""#.to_owned(),
        r#"shearing_sound:{sound_id:"a b"}"#.to_owned(),
        r##"allowed_entities:"#a b""##.to_owned(),
    ] {
        let value = parse(&format!("{{slot:\"head\",{field}}}"));
        let sent = builtin_component("minecraft:equippable", &value, &vanilla_id);
        assert!(sent.is_none(), "{field:.60}");
    }
}

fn vanilla_registries() -> Builtin {
    let mut registries: std::collections::HashMap<String, Vec<String>> = Default::default();
    for (registry, name, id) in VANILLA_IDS {
        let names = registries.entry(registry.into()).or_default();
        let id = id as usize;
        if names.len() <= id {
            names.resize(id + 1, String::new());
        }
        names[id] = name.into();
    }
    registries.insert(
        "minecraft:data_component_type".into(),
        component::NAMES.iter().map(|n| (*n).to_owned()).collect(),
    );
    let mut builtin = Builtin::default();
    for (registry, names) in registries {
        builtin.registries.insert(registry, Ids::from_names(names));
    }
    builtin
}

/// ItemStack.OPTIONAL_STREAM_CODEC bytes from the 26.4.1 VanillaItemWireOracle.
/// A horn may inline the instrument whether the sound itself is inline or registered.
#[test]
fn a_goat_horn_keeps_its_inline_instrument_across_the_wire() {
    let builtin = vanilla_registries();
    let items = crate::items::Items::empty();
    let key = "minecraft:instrument";
    for (snbt, expected, sound, ticks, range, damage) in [
        (
            r#"{sound_event:{sound_id:"example:signal",range:9.5f},use_duration:1.75f,range:32f,durability_damage:3,description:"Signal"}"#,
            "01fa0b01004000000e6578616d706c653a7369676e616c01411800003fe0000042000000030800065369676e616c",
            "example:signal",
            35,
            32.0,
            3,
        ),
        (
            r#"{sound_event:"minecraft:entity.cow.ambient",use_duration:0.75f,range:48f,description:"Moo"}"#,
            "01fa0b01004000bc023f40000042400000000800034d6f6f",
            "minecraft:entity.cow.ambient",
            15,
            48.0,
            0,
        ),
    ] {
        let mut horn = ItemStack::new("minecraft:goat_horn", 1);
        horn.data_mut().set_other(key, Some(parse(snbt)));
        let sent = stack_to_network(
            |item| vanilla_id("minecraft:item", item).unwrap(),
            vanilla_id,
            &Some(horn),
        );
        let mut w = Writer::new();
        Slot::write(&sent, &mut w);
        let hex: String = w.data.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, expected);
        let mut r = Reader::new(&w.data);
        let wire = Slot::read(&mut r).unwrap().unwrap();
        assert_eq!(r.remaining(), 0);
        let read = crate::item_sync::from_network(&wire, &builtin, &Dynamic::default());
        let instrument = items.instrument(&read).unwrap();
        assert_eq!(instrument.sound, sound);
        assert_eq!(instrument.use_ticks(), ticks);
        assert_eq!(instrument.range, range);
        assert_eq!(instrument.durability_damage, damage);
        assert_eq!(read.data().unwrap().other(key), Some(&parse(snbt)));
    }
}

#[test]
fn creative_keeps_an_inline_trim_material() {
    let name = "minecraft:provides_trim_material";
    let material = r#"{palette_id:"example:amber",description:"Amber"}"#;
    let sent = stack_to_network(|_| 1083, vanilla_id, &Some(stick_with(name, material)));
    let mut w = Writer::new();
    Slot::write(&sent, &mut w);
    let wire = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
    let saved =
        crate::item_sync::creative_stack(&wire, &vanilla_registries(), &Dynamic::default(), None)
            .unwrap();
    assert_eq!(saved.data().unwrap().other(name), Some(&parse(material)));
}

#[test]
fn creative_keeps_removed_fuel_components() {
    let mut builtin = vanilla_registries();
    builtin.registries.insert(
        "minecraft:item".into(),
        Ids::from_names(vec![
            "minecraft:air".into(),
            "minecraft:blaze_powder".into(),
        ]),
    );
    for key in ["!minecraft:brewing_fuel", "!minecraft:cooking_fuel"] {
        let mut stack = ItemStack::new("minecraft:blaze_powder", 1);
        stack.data_mut().set_other(key, Some(parse("{}")));
        let sent = stack_to_network(|_| 1, vanilla_id, &Some(stack));
        let mut w = Writer::new();
        Slot::write(&sent, &mut w);
        let wire = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
        let saved =
            crate::item_sync::creative_stack(&wire, &builtin, &Dynamic::default(), None).unwrap();
        assert_eq!(saved.data().unwrap().other(key), Some(&parse("{}")));
    }
}

#[test]
fn creative_rejects_the_whole_stack_for_invalid_numeric_components() {
    use horizon_protocol::item::Component;
    let builtin = vanilla_registries();
    let accepts = |kind, bytes: Vec<u8>| {
        let mut wire = Stack::new(1083, 1);
        wire.added.push((kind, Component::Raw(bytes)));
        crate::item_sync::creative_stack(&wire, &builtin, &Dynamic::default(), None).is_some()
    };
    for charge in [-0.1_f32, -0.0, 1.5, f32::NAN, f32::INFINITY] {
        assert!(!accepts(
            component::MINIMUM_ATTACK_CHARGE,
            charge.to_be_bytes().to_vec()
        ));
    }
    for charge in [0_f32, 1.0] {
        assert!(accepts(
            component::MINIMUM_ATTACK_CHARGE,
            charge.to_be_bytes().to_vec()
        ));
    }
    assert!(accepts(
        component::POTION_DURATION_SCALE,
        2_f32.to_be_bytes().to_vec()
    ));
    assert!(!accepts(
        component::POTION_DURATION_SCALE,
        (-1_f32).to_be_bytes().to_vec()
    ));
    assert!(!accepts(component::ENCHANTABLE, vec![0]));
    assert!(!accepts(component::USE_COOLDOWN, vec![0; 5]));

    let mut inner = Stack::new(1083, 1);
    inner
        .added
        .push((component::ENCHANTABLE, Component::Raw(vec![0])));
    let mut outer = Stack::new(1083, 1);
    outer
        .added
        .push((component::BUNDLE_CONTENTS, Component::Stacks(vec![inner])));
    assert!(
        crate::item_sync::creative_stack(&outer, &builtin, &Dynamic::default(), None).is_none()
    );
}

fn blocks() -> horizon_world::registry::BlockRegistry {
    horizon_world::registry::BlockRegistry::from_facts_json(
        br#"{"defaults":{"minecraft:furnace":0},"states":[["furnace",false,false,"",
            {"id":"minecraft:furnace","properties":{"lit":"false"}}]]}"#
            .as_slice(),
    )
    .unwrap()
}

#[test]
fn debug_stick_selections_must_belong_to_the_named_block() {
    let blocks = blocks();
    let sends = |value| {
        let stack = stick_with("minecraft:debug_stick_state", value);
        stack_with_blocks(|_| 1, vanilla_id, &Some(stack), Some(&blocks))
            .unwrap()
            .component(component::DEBUG_STICK_STATE)
            .is_some()
    };
    assert!(sends(r#"{"minecraft:furnace":"lit"}"#));
    assert!(!sends(r#"{"minecraft:furnace":"axis"}"#));
    assert!(!sends(
        r#"{"minecraft:furnace":"lit","example:missing":"lit"}"#
    ));
    assert!(!sends(r#"{"minecraft:furnace":1}"#));
    assert!(!sends("1"));
}

/// The client's side of vanilla's `equippable`: with and without the optional sounds.
#[test]
fn a_client_reads_vanillas_equippable_back() {
    let builtin = vanilla_registries();
    let flags = |snbt: &str| {
        let Tag::Compound(mut value) = parse(snbt) else {
            panic!("{snbt}")
        };
        for (key, default) in [
            ("dispensable", 1),
            ("swappable", 1),
            ("damage_on_hurt", 1),
            ("equip_on_interact", 0),
            ("can_be_sheared", 0),
        ] {
            value.entry(key.into()).or_insert(Tag::Byte(default));
        }
        Tag::Compound(value)
    };
    for (name, snbt, hex) in VANILLA_STACKS {
        if name != "equippable" {
            continue;
        }
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .collect();
        let sent = Slot::read(&mut Reader::new(&bytes)).unwrap().unwrap();
        let read = crate::item_sync::from_network(&sent, &builtin, &Dynamic::default());
        assert_eq!(
            read.data().unwrap().other("minecraft:equippable"),
            Some(&flags(snbt)),
            "{snbt}"
        );
    }
}

/// A saved value of every component type `network_stack` sends, but `map_post_processing`,
/// which no save holds.
const SENT: [(&str, &str); 120] = [
    ("custom_data", "{a:1}"),
    ("max_stack_size", "16"),
    ("max_damage", "900"),
    ("damage", "5"),
    ("unbreakable", "{}"),
    ("custom_name", r#""Blade""#),
    ("minimum_attack_charge", "0.5f"),
    ("damage_type", r#""minecraft:spear""#),
    ("item_name", r#""Thing""#),
    ("item_model", r#""minecraft:emerald""#),
    ("lore", r#"["old"]"#),
    ("rarity", r#""epic""#),
    ("enchantments", r#"{"minecraft:sharpness":3}"#),
    ("can_place_on", r#"{blocks:"minecraft:stone"}"#),
    ("can_break", r#"{blocks:"minecraft:stone"}"#),
    (
        "attribute_modifiers",
        r#"[{type:"minecraft:armor",id:"a:c",amount:1.0d,operation:"add_value"}]"#,
    ),
    ("custom_model_data", "{floats:[1.0f]}"),
    ("tooltip_display", "{hide_tooltip:1b}"),
    ("repair_cost", "5"),
    ("enchantment_glint_override", "1b"),
    ("intangible_projectile", "{}"),
    ("consumable", "{}"),
    ("damage_resistant", r##"{types:"#minecraft:is_fire"}"##),
    ("tool", "{rules:[]}"),
    ("weapon", "{}"),
    ("attack_range", "{}"),
    ("enchantable", "{value:15}"),
    ("equippable", r#"{slot:"chest"}"#),
    ("repairable", r#"{items:"minecraft:diamond"}"#),
    ("glider", "{}"),
    ("tooltip_style", r#""minecraft:a""#),
    ("death_protection", "{}"),
    ("blocks_attacks", "{}"),
    ("piercing_weapon", "{}"),
    ("kinetic_weapon", "{}"),
    ("attack_animation", r#"{type:"stab",duration:17}"#),
    ("stored_enchantments", r#"{"minecraft:sharpness":3}"#),
    ("dyed_color", "255"),
    ("map_id", "3"),
    ("charged_projectiles", r#"[{id:"minecraft:arrow"}]"#),
    ("bundle_contents", r#"[{id:"minecraft:stone",count:3}]"#),
    ("potion_contents", r#"{potion:"minecraft:swiftness"}"#),
    (
        "suspicious_stew_effects",
        r#"[{id:"minecraft:speed",duration:5}]"#,
    ),
    ("writable_book_content", r#"{pages:["one"]}"#),
    (
        "written_book_content",
        r#"{title:"Guide",author:"Steve",pages:["one"]}"#,
    ),
    (
        "trim",
        r#"{material:"minecraft:iron",pattern:"minecraft:wild"}"#,
    ),
    ("instrument", r#""minecraft:ponder_goat_horn""#),
    ("provides_trim_material", r#""minecraft:amethyst""#),
    ("ominous_bottle_amplifier", "2"),
    (
        "provides_banner_patterns",
        r##""#minecraft:pattern_item/creeper""##,
    ),
    ("lodestone_tracker", "{tracked:1b}"),
    ("firework_explosion", r#"{shape:"star"}"#),
    ("fireworks", "{flight_duration:2b}"),
    ("profile", r#"{name:"Steve"}"#),
    (
        "banner_patterns",
        r#"[{pattern:"minecraft:creeper",color:"red"}]"#,
    ),
    ("base_color", r#""red""#),
    (
        "container",
        r#"[{slot:0,item:{id:"minecraft:stone",count:3}}]"#,
    ),
    ("block_state", r#"{honey_level:"5"}"#),
    (
        "bees",
        r#"[{entity_data:{id:"minecraft:bee"},ticks_in_hive:1,min_ticks_in_hive:2}]"#,
    ),
    (
        "mob_visibility",
        r#"{targeting_entity_types:"minecraft:creeper",visibility:0.5f}"#,
    ),
    ("painting/variant", r#""minecraft:kebab""#),
    ("sign_text_front", r#"{messages:["a","","",""]}"#),
    ("sign_text_back", r#"{messages:["a","","",""]}"#),
    ("use_effects", "{can_sprint:1b}"),
    ("food", "{nutrition:4,saturation:2.4f}"),
    ("use_remainder", r#"{id:"minecraft:bowl"}"#),
    ("use_cooldown", "{seconds:2.0f}"),
    ("interact_animation", r#"{type:"stab",duration:17}"#),
    ("block_transformer", r#""minecraft:axe""#),
    ("villager_food", "{nutrition:1}"),
    ("dispense_behavior", r#""minecraft:default""#),
    ("dye", r#""red""#),
    (
        "map_decorations",
        r#"{a:{type:"minecraft:player",x:1.0d,z:1.0d,rotation:0.0f}}"#,
    ),
    ("potion_duration_scale", "0.25f"),
    ("debug_stick_state", r#"{"minecraft:furnace":"lit"}"#),
    ("entity_data", r#"{id:"minecraft:cow",NoAI:1b}"#),
    ("bucket_entity_data", "{NoAI:1b}"),
    (
        "block_entity_data",
        r#"{id:"minecraft:furnace",lit_time_remaining:1s}"#,
    ),
    ("jukebox_playable", r#""minecraft:11""#),
    ("recipes", r#"["minecraft:stick"]"#),
    ("note_block_sound", r#""minecraft:entity.cow.ambient""#),
    (
        "pot_decorations",
        r#"{back:{id:"minecraft:arms_up_pottery_sherd"}}"#,
    ),
    ("sulfur_cube_content", r#"{id:"minecraft:stone"}"#),
    ("lock", r#"{items:"minecraft:stone"}"#),
    (
        "container_loot",
        r#"{loot_table:"minecraft:chests/simple_dungeon"}"#,
    ),
    ("break_sound", r#""minecraft:entity.cow.ambient""#),
    ("compostable", "{layers:1}"),
    ("cooking_fuel", "{burn_time:200,speed_multiplier:1.0f}"),
    ("brewing_fuel", "{uses:20,speed_multiplier:1.0f}"),
    ("villager/variant", r#""minecraft:desert""#),
    ("wolf/variant", r#""minecraft:ashen""#),
    ("wolf/sound_variant", r#""minecraft:classic""#),
    ("wolf/collar", r#""red""#),
    ("fox/variant", r#""snow""#),
    ("salmon/size", r#""large""#),
    ("parrot/variant", r#""blue""#),
    ("tropical_fish/pattern", r#""kob""#),
    ("tropical_fish/base_color", r#""red""#),
    ("tropical_fish/pattern_color", r#""red""#),
    ("mooshroom/variant", r#""brown""#),
    ("rabbit/variant", r#""white""#),
    ("pig/variant", r#""minecraft:cold""#),
    ("pig/sound_variant", r#""minecraft:classic""#),
    ("cow/variant", r#""minecraft:cold""#),
    ("cow/sound_variant", r#""minecraft:classic""#),
    ("chicken/variant", r#""minecraft:cold""#),
    ("chicken/sound_variant", r#""minecraft:classic""#),
    ("zombie_nautilus/variant", r#""minecraft:temperate""#),
    ("frog/variant", r#""minecraft:cold""#),
    ("horse/variant", r#""white""#),
    ("llama/variant", r#""white""#),
    ("axolotl/variant", r#""wild""#),
    ("cat/variant", r#""minecraft:red""#),
    ("cat/sound_variant", r#""minecraft:classic""#),
    ("cat/collar", r#""red""#),
    ("sheep/color", r#""red""#),
    ("shulker/color", r#""red""#),
    ("provides_pottery_pattern", r#""minecraft:angler""#),
    ("waxed", "{}"),
    ("cushion/color", r#""red""#),
];

/// The component types `network_stack` cannot send yet, each with a saved value (#27689).
/// The list only shrinks: whoever writes an encoder moves its line to `SENT`.
const KNOWN_GAPS: [(&str, &str); 2] =
    [("creative_slot_lock", "{}"), ("additional_trade_cost", "3")];

/// Every type of the pinned `minecraft:data_component_type` registry is either sent or a known
/// gap, so a type a new Minecraft version adds can't go missing unnoticed.
#[test]
fn every_component_type_is_sent_or_a_known_gap() {
    let blocks = blocks();
    let sends = |stack: ItemStack, id: i32| {
        let ids = |registry: &str, name: &str| match registry {
            "minecraft:data_component_type" => component::NAMES
                .iter()
                .position(|known| *known == name)
                .map(|id| id as i32),
            _ => Some(1),
        };
        let sent = stack_with_blocks(|_| 1, ids, &Some(stack), Some(&blocks)).unwrap();
        sent.component(id).is_some()
    };
    let sample = |samples: &[(&str, &'static str)], name: &str| {
        samples
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, snbt)| *snbt)
    };
    for (id, full) in component::NAMES.iter().enumerate() {
        let id = id as i32;
        let name = full.strip_prefix("minecraft:").unwrap();
        let sent = match (sample(&SENT, name), sample(&KNOWN_GAPS, name)) {
            (Some(snbt), None) => {
                let saved = Tag::compound([
                    ("id", Tag::String("minecraft:stick".into())),
                    ("count", Tag::Int(1)),
                    ("components", Tag::compound([(*full, parse(snbt))])),
                ]);
                let stack = horizon_items::item_nbt::item_from_nbt(&saved).unwrap();
                assert!(sends(stack, id), "{full} is not sent");
                true
            }
            (None, Some(snbt)) => {
                assert!(
                    !sends(stick_with(full, snbt), id),
                    "{full} is sent now: take it off KNOWN_GAPS"
                );
                false
            }
            (None, None) if id == component::MAP_POST_PROCESSING => {
                let mut stack = ItemStack::new("minecraft:filled_map", 1);
                stack.data_mut().map_post_processing = Some(1);
                assert!(sends(stack, id), "{full} is not sent");
                true
            }
            (None, None) => panic!("{full} has neither an encoder nor an entry in KNOWN_GAPS"),
            (Some(_), Some(_)) => panic!("{full} is in both lists"),
        };
        // The warning goes by the same list.
        assert_eq!(has_encoder(full), sent, "has_encoder({full})");
    }
    for (name, _) in SENT.iter().chain(&KNOWN_GAPS) {
        let full = format!("minecraft:{name}");
        assert!(component::NAMES.contains(&&*full), "{full} is no component");
    }
}

#[test]
fn a_component_without_an_encoder_is_reported_once() {
    let reported = Default::default();
    assert!(first_report(&reported, "minecraft:food"));
    assert!(!first_report(&reported, "minecraft:food"));
    assert!(first_report(&reported, "minecraft:lock"));
    assert!(!first_report(&reported, "minecraft:food"));
}

/// Persistent values from the 26.3 DataComponents codecs. SENT supplies the
/// ordinary values. Each row adds an optional empty value, a boundary and a
/// rejected value. Named holders exercise the last registered id and a missing
/// key. A second send catches values the server can read but cannot write.
#[test]
fn creative_component_round_trips() {
    let mut builtin = vanilla_registries();
    let blocks = blocks();
    let dynamic = Dynamic::default();
    let mut registry = |kind: &str, names: &[&str]| {
        builtin.registries.insert(
            format!("minecraft:{kind}"),
            Ids::from_names(
                names
                    .iter()
                    .map(|name| format!("minecraft:{name}"))
                    .collect(),
            ),
        );
    };
    registry(
        "item",
        &[
            "air",
            "stick",
            "bowl",
            "stone",
            "diamond",
            "arms_up_pottery_sherd",
        ],
    );
    registry("map_decoration_type", &["player"]);
    registry("block_entity_type", &["furnace"]);
    registry("trim_material", &["amethyst"]);
    registry("banner_pattern", &["creeper"]);
    let holders = [
        ("damage_type", "damage_type", "spear", "lava"),
        ("block_transformer", "block_transformer", "axe", "axe"),
        (
            "dispense_behavior",
            "dispense_behavior",
            "default",
            "default",
        ),
        ("jukebox_playable", "jukebox_song", "11", "13"),
        (
            "provides_pottery_pattern",
            "decorated_pot_pattern",
            "angler",
            "archer",
        ),
        ("villager/variant", "villager_type", "desert", "plains"),
        ("wolf/variant", "wolf_variant", "ashen", "pale"),
        (
            "wolf/sound_variant",
            "wolf_sound_variant",
            "classic",
            "classic",
        ),
        ("pig/variant", "pig_variant", "cold", "warm"),
        (
            "pig/sound_variant",
            "pig_sound_variant",
            "classic",
            "classic",
        ),
        ("cow/variant", "cow_variant", "cold", "warm"),
        (
            "cow/sound_variant",
            "cow_sound_variant",
            "classic",
            "classic",
        ),
        ("chicken/variant", "chicken_variant", "cold", "warm"),
        (
            "chicken/sound_variant",
            "chicken_sound_variant",
            "classic",
            "classic",
        ),
        (
            "zombie_nautilus/variant",
            "zombie_nautilus_variant",
            "temperate",
            "warm",
        ),
        ("frog/variant", "frog_variant", "cold", "warm"),
        ("cat/variant", "cat_variant", "red", "black"),
        (
            "cat/sound_variant",
            "cat_sound_variant",
            "classic",
            "classic",
        ),
    ];
    for (_, kind, first, last) in holders {
        if first == last {
            registry(kind, &[first]);
        } else {
            registry(kind, &[first, last]);
        }
    }
    let id = |kind: &str, name: &str| builtin.get(kind)?.id(name);
    let send = |stack| {
        stack_with_blocks(
            |item| id("minecraft:item", item).unwrap_or(0),
            id,
            &Some(stack),
            Some(&blocks),
        )
    };
    let check = |name: &str, value: &str, expected: &str| {
        let key = format!("minecraft:{name}");
        let mut stack = horizon_items::item_nbt::item_from_nbt(&Tag::compound([
            ("id", Tag::String("minecraft:stick".into())),
            ("components", Tag::compound([(key.as_str(), parse(value))])),
        ]))
        .unwrap();
        for _ in 0..2 {
            let mut w = Writer::new();
            Slot::write(&send(stack), &mut w);
            let mut reader = Reader::new(&w.data);
            let wire = Slot::read(&mut reader)
                .unwrap_or_else(|e| panic!("{name}={value}: {e:?}"))
                .unwrap();
            assert_eq!(reader.remaining(), 0, "{name}={value}");
            stack = crate::item_sync::creative_stack(&wire, &builtin, &dynamic, Some(&blocks))
                .unwrap_or_else(|| panic!("{name}={value}"));
            let saved = horizon_items::item_data::components_tag(stack.damage, stack.data());
            assert_eq!(
                saved.as_ref().and_then(|c| c.get(&key)),
                Some(&parse(expected)),
                "{name}={value}"
            );
        }
    };
    let cases = |name: &str, empty: &str, edge: &str, bad: &str| {
        let normal = SENT.iter().find(|(key, _)| *key == name).unwrap().1;
        check(name, normal, normal);
        if !empty.is_empty() {
            check(name, empty, empty);
        }
        check(name, edge, edge);
        let key = format!("minecraft:{name}");
        let invalid = stick_with(&key, bad);
        assert!(send(invalid).unwrap().added.is_empty(), "{name}={bad}");
    };
    for (name, _, _, last) in holders {
        cases(
            name,
            "",
            &format!(r#""minecraft:{last}""#),
            r#""unknown:missing""#,
        );
    }
    for name in [
        "dye",
        "wolf/collar",
        "cat/collar",
        "sheep/color",
        "shulker/color",
        "tropical_fish/base_color",
        "tropical_fish/pattern_color",
        "cushion/color",
    ] {
        cases(name, "", "black", "missing");
    }
    for (name, last) in [
        ("tropical_fish/pattern", "clayfish"),
        ("fox/variant", "red"),
        ("salmon/size", "small"),
        ("parrot/variant", "gray"),
        ("mooshroom/variant", "red"),
        ("rabbit/variant", "evil"),
        ("horse/variant", "dark_brown"),
        ("llama/variant", "gray"),
        ("axolotl/variant", "blue"),
    ] {
        cases(name, "", last, "missing");
    }
    for (name, empty, edge, bad) in [
        (
            "use_effects",
            "{}",
            "{speed_multiplier:0f}",
            "{speed_multiplier:-1f}",
        ),
        (
            "food",
            "",
            "{nutrition:0,saturation:0f}",
            "{nutrition:-1,saturation:0f}",
        ),
        (
            "use_remainder",
            "",
            r#"{id:"minecraft:bowl",count:99}"#,
            r#"{id:"minecraft:bowl",count:100}"#,
        ),
        (
            "sulfur_cube_content",
            "",
            r#"{id:"minecraft:stone",count:99}"#,
            r#"{id:"minecraft:stone",count:0}"#,
        ),
        ("use_cooldown", "", "{seconds:0.001f}", "{seconds:0f}"),
        (
            "weapon",
            "{}",
            "{item_damage_per_attack:0}",
            "{item_damage_per_attack:-1}",
        ),
        ("enchantable", "", "{value:1}", "{value:0}"),
        (
            "repairable",
            "{items:[]}",
            r##"{items:"#minecraft:logs"}"##,
            "{items:1}",
        ),
        (
            "piercing_weapon",
            "{}",
            "{deals_knockback:0b}",
            "{hit_sound:1}",
        ),
        (
            "blocks_attacks",
            "{}",
            "{damage_reductions:[]}",
            "{block_delay_seconds:-1f}",
        ),
        (
            "damage_resistant",
            "{types:[]}",
            r#"{types:"minecraft:lava"}"#,
            "{types:1}",
        ),
        ("minimum_attack_charge", "", "0f", "1.1f"),
        ("potion_duration_scale", "", "0f", "-1f"),
        ("attack_animation", "{}", "{duration:0}", "{duration:-1}"),
        ("interact_animation", "{}", "{duration:0}", "{duration:-1}"),
        (
            "villager_food",
            "",
            "{nutrition:2147483647}",
            "{nutrition:0}",
        ),
        ("compostable", "", "{layers:0}", "{layers:{}}"),
        (
            "cooking_fuel",
            "",
            "{burn_time:0,speed_multiplier:0f}",
            "{burn_time:1}",
        ),
        (
            "brewing_fuel",
            "",
            "{uses:0,speed_multiplier:0f}",
            "{uses:1}",
        ),
        (
            "mob_visibility",
            "",
            "{targeting_entity_types:[],visibility:10f}",
            "{targeting_entity_types:[],visibility:11f}",
        ),
        (
            "provides_banner_patterns",
            "[]",
            r#""minecraft:creeper""#,
            "1",
        ),
        (
            "pot_decorations",
            "{}",
            r#"{front:{id:"minecraft:stone",count:99}}"#,
            r#"{front:{id:"minecraft:stone",count:100}}"#,
        ),
        ("entity_data", "", r#"{id:"minecraft:cow"}"#, "{}"),
        ("block_entity_data", "", r#"{id:"minecraft:furnace"}"#, "{}"),
        ("bucket_entity_data", "{}", "{x:0}", "1"),
        ("intangible_projectile", "{}", "{x:0}", "1"),
        (
            "debug_stick_state",
            "{}",
            r#"{"minecraft:furnace":"lit"}"#,
            r#"{"minecraft:furnace":"bogus"}"#,
        ),
        (
            "recipes",
            "[]",
            r#"["example:a","example:b"]"#,
            r#"["bad id"]"#,
        ),
        (
            "container_loot",
            "",
            r#"{loot_table:"example:a",seed:9223372036854775807L}"#,
            "{}",
        ),
        (
            "map_decorations",
            "{}",
            r#"{a:{type:"minecraft:player",x:0d,z:0d,rotation:0f}}"#,
            "{a:{}}",
        ),
        ("lock", "{}", "{count:0}", "{count:bad}"),
        (
            "provides_trim_material",
            "",
            r#"{palette_id:"example:amber",description:{text:"Amber",color:"gold"}}"#,
            r#"{palette_id:"example:a",description:[]}"#,
        ),
        ("glider", "{}", "{}", "1"),
        ("waxed", "{}", "{}", "1"),
        ("note_block_sound", "", r#""a:b""#, r#""bad id""#),
        (
            "break_sound",
            "",
            r#"{sound_id:"example:bell",range:0f}"#,
            r#"{sound_id:"bad id"}"#,
        ),
        (
            "profile",
            "{}",
            r#"{name:"Steve",texture:"example:amber",model:"slim"}"#,
            r#"{name:"invalid name"}"#,
        ),
    ] {
        cases(name, empty, edge, bad);
    }
    check(
        "written_book_content",
        r#"{title:"Guide",author:"Steve",pages:["one"]}"#,
        r#"{title:{raw:"Guide"},author:"Steve",pages:[{raw:"one"}]}"#,
    );
    check(
        "written_book_content",
        r#"{title:"",author:"",generation:3,resolved:1b,pages:[]}"#,
        r#"{title:{raw:""},author:"",generation:3,resolved:1b}"#,
    );
    let filtered = r#"{title:{raw:"Guide",filtered:"G"},author:"Steve",pages:[{raw:"one"},{raw:"two",filtered:"2"}]}"#;
    check("written_book_content", filtered, filtered);
    let mut bad_book = Stack::new(1, 1);
    bad_book.added.push((
        component::WRITTEN_BOOK_CONTENT,
        horizon_protocol::item::Component::WrittenBook(horizon_protocol::item::WrittenBook {
            generation: 4,
            ..Default::default()
        }),
    ));
    assert!(
        crate::item_sync::creative_stack(&bad_book, &builtin, &dynamic, Some(&blocks)).is_none()
    );
}

#[test]
fn nested_template_count_is_checked_before_creative_adoption() {
    use horizon_protocol::item::Component;
    let builtin = vanilla_registries();
    for count in [0, 1, 99, 100] {
        // A modded outer stack may have a larger limit. Its children still
        // have to survive the persistent ItemStackTemplate decoder.
        let mut wire = Stack::new(1083, 150);
        wire.added.push((
            component::BUNDLE_CONTENTS,
            Component::Stacks(vec![Stack::new(1083, count)]),
        ));
        let saved = crate::item_sync::creative_stack(&wire, &builtin, &Dynamic::default(), None);
        if count == 0 || count == 100 {
            assert!(saved.is_none());
        } else {
            let outer = saved.unwrap();
            assert_eq!(outer.count, 150);
            assert_eq!(outer.data().unwrap().bundle_contents[0].count, count as u32);
        }
    }
}

#[test]
fn malformed_persistent_nbt_cannot_be_adopted_by_a_creative_edit() {
    let builtin = vanilla_registries();
    let blocks = blocks();
    for (kind, snbt) in [
        (component::RECIPES, "{}"),
        (component::RECIPES, r#"["example:a","bad id"]"#),
        (component::CONTAINER_LOOT, "{}"),
        (component::CONTAINER_LOOT, r#"{loot_table:"a:b",seed:"1"}"#),
        (component::CONTAINER_LOOT, r#"{loot_table:"bad id"}"#),
        (
            component::DEBUG_STICK_STATE,
            r#"{"minecraft:furnace":"axis"}"#,
        ),
        (component::DISPENSE_BEHAVIOR, r#""example:missing""#),
        (component::MAP_DECORATIONS, "{a:{}}"),
        (component::LOCK, "{items:1}"),
        (component::LOCK, r#"{components:{"bad:id":{}}}"#),
        (component::LOCK, r#"{predicates:{"bad:id":{}}}"#),
    ] {
        let mut wire = Stack::new(1083, 1);
        let mut bytes = Writer::new();
        bytes.nbt(&parse(snbt));
        wire.added
            .push((kind, horizon_protocol::item::Component::Raw(bytes.data)));
        assert!(
            crate::item_sync::creative_stack(&wire, &builtin, &Dynamic::default(), Some(&blocks))
                .is_none(),
            "{kind}={snbt}"
        );
    }
}
