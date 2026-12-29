use super::*;
use horizon_core::nbt::{Compound, parse_snbt};

fn snbt(s: &str) -> Tag {
    parse_snbt(s).unwrap().0
}

#[test]
fn current_data_is_left_alone() {
    let mut tag = snbt("{DataVersion: 5141, Status: \"minecraft:full\"}");
    let before = tag.clone();
    update_chunk(&mut tag, "minecraft:overworld", Some("minecraft:noise"));
    assert_eq!(tag, before);
}

#[test]
fn item_stacks_of_1_20_take_components() {
    let mut player = snbt(
        "{DataVersion: 3465, Inventory: [{Slot: 0b, id: \"minecraft:diamond_sword\", Count: 1b, \
         tag: {Damage: 5, display: {Name: '{\"text\":\"Blade\"}'}}}]}",
    );
    update_player(&mut player);
    let stack = &dynamic::stream(player.get("Inventory"))[0];
    assert_eq!(
        dynamic::as_str(stack.get("id")).as_deref(),
        Some("minecraft:diamond_sword")
    );
    assert_eq!(stack.get("count"), Some(&Tag::Int(1)));
    let components = stack.get("components").expect("components");
    assert_eq!(components.get("minecraft:damage"), Some(&Tag::Int(5)));
    assert_eq!(
        components.get("minecraft:custom_name"),
        Some(&Tag::compound([("text", dynamic::string("Blade"))]))
    );
}

#[test]
#[ignore = "daily"]
fn legacy_spawn_eggs_infer_the_entity_before_upgrading_its_name() {
    fn entity_data(stack: &Tag) -> &Tag {
        stack
            .get("components")
            .and_then(|c| c.get("minecraft:entity_data"))
            .expect("entity data")
    }

    set_resources(std::path::Path::new(
        &std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
    ));
    // The 1.13.2 and 1.14.4 saves carry the same id-less EntityTag. Only
    // UnflattenTextComponentFix (4290) should decode its JSON name.
    let egg = snbt(
        r#"{id:"minecraft:pig_spawn_egg",Count:1b,tag:{EntityTag:{CustomName:'"Babe"',Age:-24000}}}"#,
    );
    let before = snbt(r#"{id:"minecraft:pig",CustomName:'"Babe"',Age:-24000}"#);
    let after = snbt(r#"{id:"minecraft:pig",CustomName:"Babe",Age:-24000}"#);
    for (from, to, expected) in [
        (1631, 4289, &before),
        (1631, 4290, &after),
        (1631, CURRENT, &after),
        (1976, CURRENT, &after),
    ] {
        let mut stack = egg.clone();
        update(Ty::ItemStack, &mut stack, from, to);
        assert_eq!(entity_data(&stack), expected, "{from} to {to}");
    }

    // The cart's own id has to be inferred before reading the stacks inside it.
    // An explicit unknown id still keeps the entity's fields opaque.
    let mut cart = snbt(
        r#"{id:"minecraft:chest_minecart",Count:1b,tag:{EntityTag:{Items:[
            {id:"minecraft:pig_spawn_egg",Count:1b,tag:{EntityTag:{CustomName:'"Babe"',Age:-24000}}},
            {id:"minecraft:pig_spawn_egg",Count:1b,tag:{EntityTag:{id:"mod:pet",CustomName:'"Babe"'}}}
        ]}}}"#,
    );
    update(Ty::ItemStack, &mut cart, 1631, CURRENT);
    let items = dynamic::stream(entity_data(&cart).get("Items"));
    assert_eq!(entity_data(&items[0]), &after);
    assert_eq!(
        entity_data(&items[1]),
        &snbt(r#"{id:"mod:pet",CustomName:'"Babe"'}"#)
    );
}

#[test]
fn level_data_of_1_20_moves_to_the_new_fields() {
    let mut level = snbt(
        "{DataVersion: 3465, Difficulty: 3b, DifficultyLocked: 1b, hardcore: 0b, SpawnX: 1, SpawnY: 64, SpawnZ: -3, \
         SpawnAngle: 90.0f, GameRules: {doFireTick: \"false\", keepInventory: \"true\", randomTickSpeed: \"5\"}}",
    );
    update(Ty::Level, &mut level, 3465, CURRENT);
    let settings = level
        .get("difficulty_settings")
        .expect("difficulty settings");
    assert_eq!(
        dynamic::as_str(settings.get("difficulty")).as_deref(),
        Some("hard")
    );
    assert_eq!(settings.get("locked"), Some(&Tag::Byte(1)));
    let rules = level.get("game_rules").expect("game rules");
    assert_eq!(rules.get("minecraft:keep_inventory"), Some(&Tag::Byte(1)));
    assert_eq!(rules.get("minecraft:random_tick_speed"), Some(&Tag::Int(5)));
    assert_eq!(
        rules.get("minecraft:fire_spread_radius_around_player"),
        Some(&Tag::Int(0))
    );
    assert_eq!(
        level.get("spawn").and_then(|s| s.get("pos")),
        Some(&Tag::IntArray(vec![1, 64, -3]))
    );
}

#[test]
fn block_states_take_their_new_field_names() {
    let mut chunk = snbt(
        "{DataVersion: 4903, Status: \"minecraft:full\", sections: [{Y: 0b, block_states: \
         {palette: [{Name: \"minecraft:chain\", Properties: {axis: \"y\"}}]}}]}",
    );
    update_chunk(&mut chunk, "minecraft:the_nether", Some("minecraft:noise"));
    let section = &dynamic::stream(chunk.get("sections"))[0];
    let state = &dynamic::stream(section.get("block_states").and_then(|b| b.get("palette")))[0];
    assert_eq!(
        dynamic::as_str(state.get("id")).as_deref(),
        Some("minecraft:chain")
    );
    assert!(state.get("properties").is_some());
    assert_eq!(chunk.get("DataVersion"), Some(&Tag::Int(CURRENT)));
}

#[test]
fn block_states_from_the_flattening_on_are_not_renamed() {
    if !tables::available() {
        eprintln!("skipping: no prepared datafix tables");
        return;
    }
    let props = [("facing".to_owned(), "north".to_owned())];
    assert_eq!(
        native_upgrade_block_state("minecraft:oak_stairs", &props, FLATTENING),
        ("minecraft:oak_stairs".to_owned(), props.to_vec())
    );
    assert_eq!(
        native_upgrade_block_state("minecraft:no_such_block", &[], 1400),
        ("minecraft:no_such_block".to_owned(), Vec::new())
    );
}

#[test]
fn block_states_from_before_the_flattening_take_their_new_names() {
    if !tables::available() {
        eprintln!("skipping: no prepared datafix tables");
        return;
    }
    let granite = [("variant".to_owned(), "granite".to_owned())];
    assert_eq!(
        native_upgrade_block_state("minecraft:stone", &granite, 1400),
        ("minecraft:granite".to_owned(), Vec::new())
    );
    // The same state written after the flattening is not upgraded.
    assert_eq!(
        native_upgrade_block_state("minecraft:stone", &granite, FLATTENING),
        ("minecraft:stone".to_owned(), granite.to_vec())
    );
}

#[test]
fn move_noise_biomes_updates_chunk_status_and_retrogen() {
    let mut full = snbt(
        "{Status: \"minecraft:full\", sections: [{biomes: {palette: [\"minecraft:plains\"]}}]}",
    );
    update(Ty::Chunk, &mut full, 5023, 5136);
    assert_eq!(
        full.get("status"),
        Some(&dynamic::string("minecraft:noise_biomes"))
    );
    assert!(full.get("Status").is_none());
    assert_eq!(
        full.get("retrogen"),
        Some(&snbt(
            "{statuses_to_rerun: [\"minecraft:biomes\"], target_status: \"minecraft:full\"}",
        ))
    );
    let section = &dynamic::stream(full.get("sections"))[0];
    assert_eq!(
        section.get("noise_biomes"),
        Some(&snbt("{palette: [\"minecraft:plains\"]}")),
    );
    assert!(section.get("biomes").is_none());

    let mut empty = snbt(
        "{Status: \"minecraft:structure_starts\", sections: [{biomes: {palette: [\"minecraft:plains\"]}}]}",
    );
    update(Ty::Chunk, &mut empty, 5023, 5136);
    assert_eq!(
        empty.get("status"),
        Some(&dynamic::string("minecraft:structure_starts"))
    );
    assert!(empty.get("retrogen").is_none());

    let mut existing = snbt(
        "{Status: \"minecraft:full\", below_zero_retrogen: {target_status: \"minecraft:full\"}}",
    );
    update(Ty::Chunk, &mut existing, 5023, 5136);
    assert_eq!(
        existing.get("status"),
        Some(&dynamic::string("minecraft:noise_biomes"))
    );
    assert_eq!(
        existing.get("retrogen"),
        Some(&snbt(
            "{target_status: \"minecraft:full\", statuses_to_rerun: [\"minecraft:biomes\"], has_below_zero_retrogen: 1b}",
        )),
    );
}

/// `MoveNoiseBiomesFix.renameBiomesToNoiseBiomes`: 26.3's `biomes` stage is 26.4's
/// `noise_biomes`, which has no biomes to rerun, so no retrogen is added.
#[test]
fn a_chunk_saved_at_the_biomes_stage_moves_to_noise_biomes_without_retrogen() {
    let mut chunk = snbt("{Status: \"biomes\"}");
    update(Ty::Chunk, &mut chunk, 5023, 5136);
    assert_eq!(chunk, snbt("{status: \"minecraft:noise_biomes\"}"));
}

#[test]
fn blending_data_5122_uses_the_new_chunk_fields() {
    let mut chunk =
        snbt("{status: \"minecraft:features\", __context: {dimension: \"minecraft:overworld\"}}");
    update(Ty::Chunk, &mut chunk, 5116, 5136);
    assert_eq!(
        chunk.get("blending_data"),
        Some(&snbt("{min_section: -4, max_section: 20}")),
    );

    let mut retrogen = snbt(
        "{status: \"minecraft:noise_biomes\", retrogen: {target_status: \"minecraft:full\", has_below_zero_retrogen: 1b}, __context: {dimension: \"minecraft:overworld\"}}",
    );
    update(Ty::Chunk, &mut retrogen, 5116, 5136);
    assert_eq!(
        retrogen.get("blending_data"),
        Some(&snbt("{min_section: 0, max_section: 16}")),
    );
}

#[test]
fn fluid_tick_names_drop_the_flowing_variants() {
    let mut chunk = snbt(
        "{fluid_ticks: [{i: \"minecraft:flowing_water\"}, {i: \"flowing_lava\"}, {i: \"water\"}], UpgradeData: {neighbor_fluid_ticks: [{i: \"minecraft:flowing_water\"}]}}",
    );
    update(Ty::Chunk, &mut chunk, 5122, 5136);
    assert_eq!(
        chunk.get("fluid_ticks"),
        Some(&snbt(
            "[{i: \"minecraft:water\"}, {i: \"minecraft:lava\"}, {i: \"minecraft:water\"}]"
        )),
    );
    assert_eq!(
        chunk
            .get("UpgradeData")
            .and_then(|d| d.get("neighbor_fluid_ticks")),
        Some(&snbt("[{i: \"minecraft:water\"}]")),
    );
}

#[test]
fn default_component_sounds_are_added_without_overwriting_values() {
    let mut components = snbt(
        "{\"minecraft:equippable\": {equip_sound: \"custom:equip\"}, \"minecraft:consumable\": {}}",
    );
    update(Ty::DataComponents, &mut components, 5123, 5136);
    assert_eq!(
        components.get("minecraft:equippable"),
        Some(&snbt(
            "{equip_sound: \"custom:equip\", shearing_sound: \"minecraft:item.shears.snip\"}",
        )),
    );
    assert_eq!(
        components.get("minecraft:consumable"),
        Some(&snbt("{sound: \"minecraft:entity.generic.eat\"}")),
    );
}

/// V5121 types an ice ball's `Item` as an item stack, so 5125 reaches its components.
#[test]
fn an_ice_ball_s_item_gets_the_default_component_sounds() {
    let mut ice_ball = snbt(
        "{id: \"minecraft:ice_ball\", Item: {id: \"minecraft:snowball\", count: 1, components: {\"minecraft:consumable\": {}}}}",
    );
    update(Ty::Entity, &mut ice_ball, 5121, 5136);
    assert_eq!(
        ice_ball.get("Item").and_then(|i| i.get("components")),
        Some(&snbt(
            "{\"minecraft:consumable\": {sound: \"minecraft:entity.generic.eat\"}}"
        )),
    );
}

/// `add_padding` must not divide by zero (`64 / bits`) or shift by 64+
/// (`1i64 << bits`) for `bits == 0` or `bits >= 64`.
#[test]
fn add_padding_rejects_zero_and_large_bits() {
    let empty: Vec<i64> = Vec::new();
    assert_eq!(super::fixes_mid::add_padding(10, 0, &[1, 2, 3]), empty);
    assert_eq!(super::fixes_mid::add_padding(10, 64, &[1, 2, 3]), empty);
    assert_eq!(super::fixes_mid::add_padding(10, 100, &[1, 2, 3]), empty);
    // Normal case still pads.
    let padded = super::fixes_mid::add_padding(10, 4, &[1, 2, 3]);
    assert!(!padded.is_empty());
}

const SIGN: &str = "{id: \"minecraft:sign\", x: 1, y: 64, z: 2, Text1: '{\"text\":\"north\"}', Text2: '\"\"', \
                    Text3: '\"\"', Text4: '\"\"', Color: \"black\", GlowingText: 0b}";
const VILLAGER: &str = "{id: \"minecraft:villager\", Pos: [0.5d, 64.0d, 0.5d], Profession: 1, Career: 2, \
                        CareerLevel: 1, Health: 20.0f, Passengers: [{id: \"minecraft:villager\", \
                        Pos: [0.5d, 66.0d, 0.5d], Profession: 2, Career: 1, CareerLevel: 1, Health: 20.0f}]}";

fn compound(tag: Tag) -> Compound {
    match tag {
        Tag::Compound(c) => c,
        other => panic!("expected a compound, got {other:?}"),
    }
}

fn text(tag: Option<&Tag>) -> Option<String> {
    dynamic::as_str(tag)
}

#[test]
fn a_1_20_sign_takes_its_front_text_as_the_chunk_loader_gives_it() {
    // DataVersion 3400 (1.20): the four lines move into `front_text.messages` (3439, the sign text fix).
    let old = 3400;
    let sign = snbt(SIGN);
    let alone = Tag::Compound(upgrade_block_entity(old, compound(sign.clone())).unwrap());
    let front = alone.get("front_text").expect("front_text");
    let messages = dynamic::stream(front.get("messages"));
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[0], snbt("{text: \"north\"}"));
    assert_eq!(text(front.get("color")).as_deref(), Some("black"));
    assert!(alone.get("Text1").is_none());

    let mut chunk = Tag::compound([
        ("DataVersion", Tag::Int(old)),
        ("Status", dynamic::string("minecraft:full")),
        ("block_entities", Tag::List(vec![sign])),
    ]);
    update_chunk(&mut chunk, "minecraft:overworld", None);
    assert_eq!(dynamic::stream(chunk.get("block_entities"))[0], alone);
}

#[test]
fn a_1_14_villager_and_its_passenger_take_their_professions() {
    // DataVersion 1900: Profession 1 with Career 2 is a cartographer, Profession 2 with Career 1 a cleric.
    let old = 1900;
    let villager = snbt(VILLAGER);
    let alone = Tag::Compound(upgrade_entity(old, compound(villager.clone())).unwrap());
    let profession = |v: &Tag| text(v.get("VillagerData").and_then(|d| d.get("profession")));
    assert_eq!(
        profession(&alone).as_deref(),
        Some("minecraft:cartographer")
    );
    assert!(alone.get("Profession").is_none());
    let rider = &dynamic::stream(alone.get("Passengers"))[0];
    assert_eq!(profession(rider).as_deref(), Some("minecraft:cleric"));

    let mut record = Tag::compound([
        ("DataVersion", Tag::Int(old)),
        ("Entities", Tag::List(vec![villager])),
    ]);
    update_region_tag(Ty::EntityChunk, &mut record);
    assert_eq!(dynamic::stream(record.get("Entities"))[0], alone);
}

#[test]
fn a_mob_on_a_mods_entity_is_upgraded_like_any_passenger() {
    let villager = snbt(VILLAGER);
    let alone = Tag::Compound(upgrade_entity(1900, compound(villager.clone())).unwrap());
    let ridden = |id: &str| {
        let vehicle = Tag::compound([
            ("id", dynamic::string(id)),
            ("HorizonMobPassengers", Tag::List(vec![villager.clone()])),
        ]);
        upgrade_entity(1900, compound(vehicle)).unwrap()
    };
    let rider = |id: &str| {
        let list = Tag::Compound(ridden(id));
        dynamic::stream(list.get("HorizonMobPassengers"))[0].clone()
    };
    assert_eq!(rider("mymod:robot"), alone);
    // On a vanilla entity it is no list of riders.
    assert_eq!(rider("minecraft:pig"), villager);
}

#[test]
fn versions_below_zero_or_past_the_games_are_refused_by_name() {
    let sign = compound(snbt(SIGN));
    assert_eq!(
        upgrade_block_entity(-1, sign.clone()),
        Err(UpgradeError::NegativeVersion(-1))
    );
    assert_eq!(
        upgrade_entity(CURRENT + 1, sign.clone()),
        Err(UpgradeError::FutureVersion(CURRENT + 1))
    );
    // The game's own version is no upgrade: the data comes back as it is.
    assert_eq!(
        upgrade_block_entity(CURRENT, sign.clone()),
        Ok(sign.clone())
    );
    let villager = compound(snbt(VILLAGER));
    assert_eq!(upgrade_entity(CURRENT, villager.clone()), Ok(villager));
    // Zero, the oldest version there is, is a valid source, not a refusal: a version-0 chunk knew no
    // `minecraft:sign` (its signs were `Sign`), so this one is kept as such a chunk keeps it.
    assert_eq!(upgrade_block_entity(0, sign.clone()), Ok(sign));
}

#[test]
fn unknown_and_unreadable_data_comes_back_unchanged() {
    // A block entity type a 3400 chunk doesn't know is kept as the chunk keeps it.
    let unknown = compound(snbt(
        "{id: \"minecraft:no_such_block_entity\", Text1: '\"x\"', x: 0, y: 0, z: 0}",
    ));
    assert_eq!(upgrade_block_entity(3400, unknown.clone()), Ok(unknown));
    // An entity with no id is no type any fix reads.
    let nameless = compound(snbt("{Profession: 1, Career: 2, Health: 20.0f}"));
    assert_eq!(upgrade_entity(1900, nameless.clone()), Ok(nameless));
}

#[test]
fn too_deep_data_is_refused_before_any_fix() {
    // Passengers 512 levels deep: the innermost compound sits at depth 1024, past the cap.
    let mut deep = compound(snbt("{id: \"minecraft:pig\"}"));
    for _ in 0..MAX_DEPTH {
        let mut outer = compound(snbt("{id: \"minecraft:pig\"}"));
        outer.insert("Passengers".into(), Tag::List(vec![Tag::Compound(deep)]));
        deep = outer;
    }
    assert_eq!(upgrade_entity(1900, deep), Err(UpgradeError::TooDeep));
    // Just within the cap: 255 riders put the innermost compound at depth 510.
    let mut within = compound(snbt("{id: \"minecraft:pig\"}"));
    for _ in 0..255 {
        let mut outer = compound(snbt("{id: \"minecraft:pig\"}"));
        outer.insert("Passengers".into(), Tag::List(vec![Tag::Compound(within)]));
        within = outer;
    }
    assert!(upgrade_entity(CURRENT, within).is_ok());
}

/// A pre-1.9 entity riding a chain of `riders` mounts, each mount nested in its rider's `Riding`.
fn riding_chain(riders: usize) -> Compound {
    let mut chain = compound(snbt("{id: \"Pig\"}"));
    for _ in 0..riders {
        let mut rider = compound(snbt("{id: \"Pig\"}"));
        rider.insert("Riding".into(), Tag::Compound(chain));
        chain = rider;
    }
    chain
}

#[test]
#[ignore = "daily"]
fn a_riding_chain_the_fix_makes_too_deep_is_refused_after_it() {
    // Data from before 1.13 is upgraded with the data fixers' tables of the prepared resources.
    set_resources(std::path::Path::new(
        &std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
    ));
    // DataVersion 100, before `EntityRidingToPassengersFix` (135): each mount is one level below its rider, and
    // after the fix each rider is two below its mount (a `Passengers` list, then the compound).
    let old = 100;
    // A small positive control verifies that the Riding fix actually runs.
    let upgraded = Tag::Compound(upgrade_entity(old, riding_chain(2)).unwrap());
    assert!(upgraded.get("Riding").is_none());
    assert_eq!(dynamic::stream(upgraded.get("Passengers")).len(), 1);
    // One rider with a deep opaque payload is enough: the input's deepest
    // compound is at 510, and moving the rider below Passengers adds two levels.
    // Avoid hundreds of riders: legacy fixes preserve additional nested data,
    // and repeatedly walking and cloning that chain is needlessly expensive.
    let mut rider = riding_chain(1);
    let mut payload = Tag::Compound(Compound::new());
    for _ in 0..509 {
        payload = Tag::compound([("x", payload)]);
    }
    rider.insert("payload".into(), payload);
    assert!(upgrade_entity(CURRENT, rider.clone()).is_ok());
    assert_eq!(
        upgrade_entity(old, rider),
        Err(UpgradeError::UpgradedTooDeep)
    );
}

/// A tree whose deepest list or compound, as encoded, is at depth `levels - 1` (`levels` levels counting the root),
/// reached through mixed lists: `x` holds one compound or none, then lists of a byte and the next list, each
/// next list two levels down (its wrapper compound, then itself), the last one a byte and an int, wrapped too.
fn mixed_lists(levels: usize) -> Compound {
    let (lists, compounds) = ((levels - 3) / 2, (levels - 3) % 2);
    let mut value = Tag::List(vec![Tag::Byte(1), Tag::Int(2)]);
    for _ in 0..lists {
        value = Tag::List(vec![Tag::Byte(0), value]);
    }
    for _ in 0..compounds {
        value = Tag::compound([("x", value)]);
    }
    let mut root = Compound::new();
    root.insert("x".into(), value);
    root
}

#[test]
fn mixed_list_wrappers_count_as_levels_as_the_writer_encodes_them() {
    use horizon_core::nbt::{JavaString, Limits, NamedTag, write_named};
    let written = |root: &Compound| {
        let named = NamedTag {
            name: JavaString::default(),
            tag: Tag::Compound(root.clone()),
        };
        write_named(&named, Limits::saved()).is_ok()
    };
    // 512 levels: the deepest wrapper at 511, which the writer takes and so does the upgrade.
    let at_cap = mixed_lists(MAX_DEPTH);
    assert!(written(&at_cap));
    assert_eq!(upgrade_entity(CURRENT, at_cap.clone()), Ok(at_cap));
    // 513 levels: the deepest wrapper at 512, which the writer refuses, and the upgrade refuses by name.
    let past = mixed_lists(MAX_DEPTH + 1);
    assert!(!written(&past));
    assert_eq!(upgrade_entity(CURRENT, past), Err(UpgradeError::TooDeep));
    // Counted without wrappers, a root with `x: [1b, 2]` is 2 levels deep; encoded, it is 3.
    assert_eq!(mixed_lists(3).get(&"x".into()), Some(&snbt("[1b, 2]")));
}

#[test]
fn large_data_is_not_refused() {
    // Past the 1 GiB this upgrade used to refuse, at the game's own version: zeroed and never read, so the pages
    // are not touched.
    let mut large = Compound::new();
    large.insert("data".into(), Tag::ByteArray(vec![0; (1 << 30) + 1]));
    let upgraded = upgrade_entity(CURRENT, large).unwrap();
    assert!(
        matches!(upgraded.get(&"data".into()), Some(Tag::ByteArray(v)) if v.len() == (1 << 30) + 1)
    );
    // An upgrade that runs: a villager with a wide, shallow list of 200,000 entries comes back fixed, its list kept.
    let mut villager = compound(snbt(VILLAGER));
    villager.insert("Tags".into(), Tag::List(vec![Tag::Int(7); 200_000]));
    let upgraded = Tag::Compound(upgrade_entity(1900, villager).unwrap());
    assert!(upgraded.get("VillagerData").is_some());
    assert_eq!(dynamic::stream(upgraded.get("Tags")).len(), 200_000);
}

#[test]
fn older_structure_template_upgrades_palettes_block_entities_and_entities() {
    let mut template = snbt(
        "{DataVersion: 2500, size: [1, 1, 1], \
          palette: [{Name: \"minecraft:grass\"}], \
          palettes: [[{Name: \"minecraft:chain\", Properties: {axis: \"y\"}}]], \
          blocks: [{pos: [0, 0, 0], state: 0, nbt: {id: \"minecraft:chest\", \
            Items: [{Slot: 0b, id: \"minecraft:grass\", Count: 1b, \
              tag: {display: {Name: '{\"text\":\"Old\"}'}}}]}}], \
          entities: [{pos: [0.5d, 0.0d, 0.5d], blockPos: [0, 0, 0], \
            nbt: {id: \"minecraft:zombie_pigman\"}}]}",
    );
    update_structure(&mut template);

    assert_eq!(template.get("DataVersion"), Some(&Tag::Int(CURRENT)));
    let palette = dynamic::stream(template.get("palette"));
    assert_eq!(
        dynamic::as_str(palette[0].get("id")).as_deref(),
        Some("minecraft:short_grass")
    );
    let palettes = dynamic::stream(template.get("palettes"));
    let alt = dynamic::stream(palettes.first());
    assert_eq!(
        dynamic::as_str(alt[0].get("id")).as_deref(),
        Some("minecraft:iron_chain")
    );
    assert!(alt[0].get("properties").is_some());

    let blocks = dynamic::stream(template.get("blocks"));
    let chest = blocks[0].get("nbt").expect("chest nbt");
    let item = &dynamic::stream(chest.get("Items"))[0];
    assert_eq!(
        dynamic::as_str(item.get("id")).as_deref(),
        Some("minecraft:short_grass")
    );
    assert_eq!(item.get("count"), Some(&Tag::Int(1)));
    assert_eq!(
        item.get("components")
            .and_then(|c| c.get("minecraft:custom_name")),
        Some(&Tag::compound([("text", dynamic::string("Old"))]))
    );

    let entities = dynamic::stream(template.get("entities"));
    let entity = entities[0].get("nbt").expect("entity nbt");
    assert_eq!(
        dynamic::as_str(entity.get("id")).as_deref(),
        Some("minecraft:zombified_piglin")
    );

    // Current-version template is left untouched.
    let mut current = snbt(&format!(
        "{{DataVersion: {CURRENT}, palette: [{{Name: \"minecraft:grass\"}}]}}"
    ));
    let before = current.clone();
    update_structure(&mut current);
    assert_eq!(current, before);
}

#[test]
fn ancestor_snapshot_does_not_retain_passenger_payloads() {
    // Bottom-up as the walker visits a `Passengers` chain: the passenger
    // remembers its own fields, but the ancestor's snapshot must not retain
    // a copy of the passenger subtree (that would retain the deepest
    // payload once per ancestor).
    let passenger = Tag::compound([
        ("id", dynamic::string("minecraft:zombie")),
        ("data", Tag::ByteArray(vec![7; 64])),
    ]);
    let mut root = Tag::compound([
        ("id", dynamic::string("minecraft:boat")),
        ("Passengers", Tag::List(vec![passenger])),
    ]);
    let passengers = root.get_mut("Passengers").unwrap();
    let Tag::List(passengers) = passengers else {
        panic!("palette list");
    };
    mark_read(&mut passengers[0]);
    mark_read(&mut root);

    let snapshot = root.get(LAST_READ).expect("root snapshot");
    assert_eq!(
        snapshot.get("Passengers"),
        Some(&Tag::List(Vec::new())),
        "ancestor snapshot drops the passenger subtree"
    );
    let live = &dynamic::stream(root.get("Passengers"))[0];
    assert_eq!(
        live.get("data"),
        Some(&Tag::ByteArray(vec![7; 64])),
        "live passenger payload is untouched"
    );
    let passenger_snapshot = live.get(LAST_READ).expect("passenger snapshot");
    assert_eq!(
        passenger_snapshot.get("data"),
        Some(&Tag::ByteArray(vec![7; 64])),
        "passenger keeps its own snapshot"
    );
}

#[test]
fn uuid_strings_follow_java_from_string_on_both_datafix_paths() {
    // `UUID.fromString` parses each group with `Long.parseLong(group, 16)`: a
    // leading `+` and non-ASCII BMP hex digits are accepted, each group must fit
    // a signed long, the whole string is at most 36 UTF-16 units, and each group
    // is masked to its field width. A `-` sign can never sit inside a group: it
    // is the separator, so a signed group reads as an empty group or as a fifth
    // separator and is rejected. Both the 2514 `AbstractUUIDFix` path (to an int
    // array) and the 108 `EntityStringUuidFix` path (to UUIDMost/UUIDLeast) must
    // agree on every row.
    let cases: &[(&str, Option<(i64, i64)>)] = &[
        (
            "123e4567-e89b-12d3-a456-426614174000",
            Some((
                0x123e_4567_e89b_12d3_u64 as i64,
                0xa456_4266_1417_4000_u64 as i64,
            )),
        ),
        (
            "1-2-3-4-5",
            Some((0x0000_0001_0002_0003, 0x0004_0000_0000_0005)),
        ),
        (
            "0001-0002-0003-0004-0005",
            Some((0x0000_0001_0002_0003, 0x0004_0000_0000_0005)),
        ),
        (
            "+1-+2-+3-+4-+5",
            Some((0x0000_0001_0002_0003, 0x0004_0000_0000_0005)),
        ),
        // Arabic-Indic 1, fullwidth 2/A/f: BMP hex digits count as their values.
        (
            "\u{0661}-\u{ff12}-\u{ff21}-4-\u{ff46}",
            Some((0x0000_0001_0002_000a, 0x0004_0000_0000_000f)),
        ),
        ("ffffffff-ffff-ffff-ffff-ffffffffffff", Some((-1, -1))),
        // Above the first field's width: masked, not rejected, while it fits a long.
        (
            "1ffffffff-1-1-1-1",
            Some((0xffff_ffff_0001_0001_u64 as i64, 0x0001_0000_0000_0001)),
        ),
        (
            "7fffffffffffffff-0-0-0-0",
            Some((0xffff_ffff_0000_0000_u64 as i64, 0)),
        ),
        // Past `Long.MAX_VALUE` a group is rejected even though masking would fit.
        ("ffffffffffffffff-0-0-0-0", None),
        ("8000000000000000-0-0-0-0", None),
        // 37 UTF-16 units: rejected however the groups would parse.
        ("0123e4567-e89b-12d3-a456-426614174000", None),
        ("-1-1-1-1-1", None),
        ("1-1-1-1--1", None),
        ("+-1-1-1-1", None),
        // A supplementary digit is two UTF-16 units, neither a hex digit.
        ("\u{1d7cf}-1-1-1-1", None),
        ("1-2-3-4", None),
        ("1-2-3-4-5-6", None),
    ];
    let check = |input: &str, expected: Option<(i64, i64)>| {
        assert_eq!(uuid_from_string(input), expected, "helper: {input}");
        let mut mid = Tag::compound([("OwnerUUID", dynamic::string(input))]);
        let replaced = fixes_mid::replace_uuid_string(&mut mid, "OwnerUUID", "Owner");
        assert_eq!(replaced, expected.is_some(), "mid: {input}");
        let mut legacy = Tag::compound([("UUID", dynamic::string(input))]);
        fixes_legacy::entity_string_uuid_tag(&mut legacy);
        if let Some((most, least)) = expected {
            assert_eq!(
                mid.get("Owner"),
                Some(&Tag::IntArray(vec![
                    (most >> 32) as i32,
                    most as i32,
                    (least >> 32) as i32,
                    least as i32,
                ])),
                "mid: {input}"
            );
            assert_eq!(mid.get("OwnerUUID"), None, "mid: {input}");
            assert_eq!(
                legacy.get("UUIDMost"),
                Some(&Tag::Long(most)),
                "legacy: {input}"
            );
            assert_eq!(
                legacy.get("UUIDLeast"),
                Some(&Tag::Long(least)),
                "legacy: {input}"
            );
            assert_eq!(legacy.get("UUID"), None, "legacy: {input}");
        } else {
            assert_eq!(
                mid.get("OwnerUUID"),
                Some(&dynamic::string(input)),
                "mid: {input}"
            );
            assert_eq!(
                legacy.get("UUID"),
                Some(&dynamic::string(input)),
                "legacy: {input}"
            );
        }
    };
    for (input, expected) in cases {
        check(input, *expected);
    }
    // 20 Arabic-Indic zeroes pad the first group: 29 UTF-16 units but 49 UTF-8
    // bytes, so the 36 limit is on UTF-16 units, not bytes.
    check(
        &format!("{}1-1-1-1-1", "\u{0660}".repeat(20)),
        Some((0x0000_0001_0001_0001, 0x0001_0000_0000_0001)),
    );
}

#[test]
#[ignore = "daily"]
fn legacy_entities_follow_the_26_4_fixers() {
    // Data from before 1.13 is upgraded with the data fixers' tables of the prepared resources.
    set_resources(std::path::Path::new(
        &std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
    ));
    // Expected values read from vanilla 26.4's EntityCatSplitFix, EntityZombieVillagerTypeFix and
    // ParticleUnflatteningFix (the 26.3 versions dropped Trusting, started zombie types at the profession
    // and kept an upper-case particle id without its namespace).
    let upgrade = |old, s: &str| Tag::Compound(upgrade_entity(old, compound(snbt(s))).unwrap());
    let ocelot = upgrade(
        1343,
        "{id: \"minecraft:ocelot\", CatType: 0, OwnerUUID: \"x\"}",
    );
    assert_eq!(ocelot.get("Trusting"), Some(&Tag::Byte(1)));
    let wild = upgrade(1343, "{id: \"minecraft:ocelot\", CatType: 0}");
    assert!(wild.get("Trusting").is_none());

    let zombie = upgrade(
        184,
        "{id: \"Zombie\", IsVillager: 1b, VillagerProfession: 2}",
    );
    assert_eq!(
        zombie.get("id"),
        Some(&snbt("\"minecraft:zombie_villager\""))
    );
    assert_eq!(
        text(zombie.get("VillagerData").and_then(|d| d.get("profession"))).as_deref(),
        Some("minecraft:cleric")
    );
    let invalid = upgrade(
        184,
        "{id: \"Zombie\", IsVillager: 1b, VillagerProfession: 9}",
    );
    assert_eq!(invalid.get("id"), Some(&snbt("\"minecraft:zombie\"")));

    let cloud = upgrade(
        1343,
        "{id: \"minecraft:area_effect_cloud\", Particle: \"mobSpell\"}",
    );
    assert_eq!(
        text(cloud.get("custom_particle").and_then(|p| p.get("type"))).as_deref(),
        Some("minecraft:mobSpell")
    );
}

/// `ClearLevelChunkHeightmapsFix` (5138) drops the four stored heightmaps and keeps the worldgen ones.
#[test]
fn chunk_heightmaps_saved_before_5138_are_cleared() {
    let mut chunk = snbt(
        "{Heightmaps: {WORLD_SURFACE: [L; 1L], OCEAN_FLOOR: [L; 2L], MOTION_BLOCKING: [L; 3L], MOTION_BLOCKING_NO_LEAVES: [L; 4L], WORLD_SURFACE_WG: [L; 5L], OCEAN_FLOOR_WG: [L; 6L]}}",
    );
    update(Ty::Chunk, &mut chunk, 5136, 5141);
    assert_eq!(
        chunk,
        snbt("{Heightmaps: {WORLD_SURFACE_WG: [L; 5L], OCEAN_FLOOR_WG: [L; 6L]}}"),
    );

    let mut newer = snbt("{Heightmaps: {WORLD_SURFACE: [L; 1L]}}");
    update(Ty::Chunk, &mut newer, 5138, 5141);
    assert_eq!(newer, snbt("{Heightmaps: {WORLD_SURFACE: [L; 1L]}}"));

    let mut none = snbt("{status: \"minecraft:full\"}");
    update(Ty::Chunk, &mut none, 5136, 5141);
    assert_eq!(none, snbt("{status: \"minecraft:full\"}"));
}
