//! Saving overlays onto the loaded compound, so a legacy per-entity key
//! (one the datafixer renamed or dropped and vanilla 26.3's
//! `addAdditionalSaveData` never writes) would linger in fresh saves and
//! `/data get entity`. Each case loads a compound carrying the legacy keys
//! beside the current ones and saves it back over itself, as a chunk save
//! does, and asserts the legacy keys are gone while the canonical 26.3 keys
//! (and unowned keys) survive.
use super::*;
use crate::mobs::Species;
use horizon_core::nbt::parse_snbt;

const UUID: [i32; 4] = [1, 2, 3, 4];

fn types(id: &str, species: Species) -> HashMap<String, Arc<MobType>> {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let ty = Arc::make_mut(&mut kind);
    ty.id = id.into();
    ty.species = species;
    [(id.to_string(), kind)].into()
}

/// Loads `snbt` as a mob and saves it back over itself.
fn round_trip(snbt: &str, id: &str, species: Species) -> Tag {
    let tag = parse_snbt(snbt).unwrap().0;
    let m = mob_from_nbt(&tag, &types(id, species), 1, None).unwrap();
    mob_to_nbt(&m, UUID, Some(&tag), None, |_| None)
}

fn gone(tag: &Tag, keys: &[&str]) {
    for key in keys {
        assert!(tag.get(key).is_none(), "{key} must not survive the save");
    }
}

fn kept(tag: &Tag, keys: &[&str]) {
    for key in keys {
        assert!(tag.get(key).is_some(), "{key} must survive the save");
    }
}

#[test]
fn a_vex_save_drops_bound_and_life_ticks_legacy_keys() {
    let saved = round_trip(
        r#"{id:"minecraft:vex",Pos:[0.5d,64.0d,0.5d],BoundX:1,BoundY:2,BoundZ:3,LifeTicks:100,bound_pos:[I;4,5,6],life_ticks:50,CustomData:{keep:1b}}"#,
        "minecraft:vex",
        Species::Vex,
    );
    gone(&saved, &["BoundX", "BoundY", "BoundZ", "LifeTicks"]);
    kept(&saved, &["bound_pos", "life_ticks", "CustomData"]);
}

#[test]
fn an_unbound_vex_save_writes_no_bound_or_life_key() {
    let saved = round_trip(
        r#"{id:"minecraft:vex",Pos:[0.5d,64.0d,0.5d],BoundX:1,BoundY:2,BoundZ:3,LifeTicks:100}"#,
        "minecraft:vex",
        Species::Vex,
    );
    gone(
        &saved,
        &[
            "BoundX",
            "BoundY",
            "BoundZ",
            "LifeTicks",
            "bound_pos",
            "life_ticks",
        ],
    );
}

#[test]
fn a_phantom_save_drops_the_anchor_and_size_legacy_keys() {
    let saved = round_trip(
        r#"{id:"minecraft:phantom",Pos:[0.5d,64.0d,0.5d],AX:1,AY:2,AZ:3,Size:3,anchor_pos:[I;4,5,6],size:5}"#,
        "minecraft:phantom",
        Species::Phantom,
    );
    gone(&saved, &["AX", "AY", "AZ", "Size"]);
    kept(&saved, &["anchor_pos", "size"]);
    assert_eq!(number(saved.get("size")), Some(5));
}

#[test]
fn a_saddled_pig_save_drops_the_saddle_flag_but_keeps_the_equipment_slot() {
    let saved = round_trip(
        r#"{id:"minecraft:pig",Pos:[0.5d,64.0d,0.5d],Saddle:1b,FallDistance:1.5f,equipment:{saddle:{id:"minecraft:saddle",count:1}}}"#,
        "minecraft:pig",
        Species::Pig,
    );
    gone(&saved, &["Saddle", "saddle", "FallDistance"]);
    kept(&saved, &["fall_distance"]);
    let equipment = saved.get("equipment").unwrap();
    assert!(
        equipment.get("saddle").is_some(),
        "the saddle stays as the equipment slot"
    );
}

#[test]
fn a_horse_save_drops_saddle_item_and_armor_item_but_keeps_variant() {
    let saved = round_trip(
        r#"{id:"minecraft:horse",Pos:[0.5d,64.0d,0.5d],Tame:1b,Variant:259,Saddle:1b,SaddleItem:{id:"minecraft:saddle",Count:1b},ArmorItem:{id:"minecraft:iron_horse_armor",Count:1b},equipment:{body:{id:"minecraft:iron_horse_armor",count:1},saddle:{id:"minecraft:saddle",count:1}}}"#,
        "minecraft:horse",
        Species::Horse,
    );
    gone(&saved, &["Saddle", "SaddleItem", "saddle", "ArmorItem"]);
    kept(&saved, &["Variant"]);
    let equipment = saved.get("equipment").unwrap();
    assert!(
        equipment.get("body").is_some() && equipment.get("saddle").is_some(),
        "body armour and saddle stay as equipment slots"
    );
}

#[test]
fn a_frog_save_drops_the_int_variant_but_keeps_the_name() {
    let saved = round_trip(
        r#"{id:"minecraft:frog",Pos:[0.5d,64.0d,0.5d],Variant:1,variant:"minecraft:warm"}"#,
        "minecraft:frog",
        Species::Frog,
    );
    gone(&saved, &["Variant"]);
    kept(&saved, &["variant"]);
}

#[test]
fn a_cat_save_drops_cat_type_but_keeps_its_variant() {
    let saved = round_trip(
        r#"{id:"minecraft:cat",Pos:[0.5d,64.0d,0.5d],CatType:3,variant:"minecraft:siamese"}"#,
        "minecraft:cat",
        Species::Cat,
    );
    gone(&saved, &["CatType"]);
    kept(&saved, &["variant"]);
}

#[test]
fn an_angered_wolf_save_drops_the_legacy_anger_keys() {
    let player = player_uuid();
    let raw = format!(
        r#"{{id:"minecraft:wolf",Pos:[0.5d,64.0d,0.5d],AngerTime:200,AngryAt:[I;9,8,7,6],anger_end_time:3000L,angry_at:[I;{},{},{},{}]}}"#,
        player[0], player[1], player[2], player[3]
    );
    let saved = round_trip(&raw, "minecraft:wolf", Species::Wolf);
    gone(&saved, &["AngerTime", "AngryAt"]);
    kept(&saved, &["anger_end_time", "angry_at"]);
    assert_eq!(number(saved.get("anger_end_time")), Some(3000));
    assert_eq!(
        crate::save::uuid_from_tag(saved.get("angry_at")),
        Some(player)
    );
}

#[test]
fn a_bee_save_drops_the_legacy_anger_and_hive_keys() {
    let saved = round_trip(
        r#"{id:"minecraft:bee",Pos:[0.5d,64.0d,0.5d],AngerTime:200,AngryAt:[I;9,8,7,6],HivePos:{X:1,Y:2,Z:3},FlowerPos:{X:4,Y:5,Z:6},anger_end_time:3000L}"#,
        "minecraft:bee",
        Species::Bee,
    );
    gone(&saved, &["AngerTime", "AngryAt", "HivePos", "FlowerPos"]);
    kept(&saved, &["anger_end_time"]);
}

#[test]
fn a_turtle_save_drops_its_legacy_home_and_egg_keys() {
    let saved = round_trip(
        r#"{id:"minecraft:turtle",Pos:[0.5d,64.0d,0.5d],HasEgg:1b,HomePosX:1,HomePosY:2,HomePosZ:3,TravelPosX:4,TravelPosY:5,TravelPosZ:6,has_egg:1b,home_pos:[I;1,2,3]}"#,
        "minecraft:turtle",
        Species::Turtle,
    );
    gone(
        &saved,
        &[
            "HasEgg",
            "HomePosX",
            "HomePosY",
            "HomePosZ",
            "TravelPosX",
            "TravelPosY",
            "TravelPosZ",
        ],
    );
    kept(&saved, &["has_egg", "home_pos"]);
}

#[test]
fn an_item_frame_save_drops_the_tile_keys_but_keeps_facing() {
    let raw = parse_snbt(
        r#"{id:"minecraft:item_frame",Pos:[0.5d,64.0d,0.5d],TileX:1,TileY:2,TileZ:3,Facing:3b,block_pos:[I;0,64,0],CustomData:{keep:1b}}"#,
    )
    .unwrap()
    .0;
    let frame = item_frame_from_nbt(&raw, 1).unwrap();
    let saved = item_frame_to_nbt(&frame, UUID, Some(&raw));
    gone(&saved, &["TileX", "TileY", "TileZ"]);
    kept(&saved, &["Facing", "block_pos", "CustomData"]);
}

#[test]
fn a_painting_save_drops_motive_facing_and_tile_keys() {
    let raw = parse_snbt(
        r#"{id:"minecraft:painting",Pos:[0.5d,64.0d,0.5d],TileX:1,TileY:2,TileZ:3,Motive:"minecraft:kebab",Facing:2b,facing:2b,variant:"minecraft:kebab",block_pos:[I;0,64,0]}"#,
    )
    .unwrap()
    .0;
    let (pos, facing, variant) = painting_from_nbt(&raw).unwrap();
    let painting = Painting {
        size_answer: None,
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id: 1,
        pos,
        facing,
        variant: variant.unwrap().into(),
        width: 1,
        height: 1,
        check_interval: 0,
    };
    let saved = painting_to_nbt(&painting, UUID, Some(&raw));
    gone(&saved, &["TileX", "TileY", "TileZ", "Motive", "Facing"]);
    kept(&saved, &["facing", "variant", "block_pos"]);
}

/// Keys another kind writes in 26.3 are not stripped from that kind: a
/// slime's `Size` and an axolotl's packed `Variant` int stay.
#[test]
fn canonical_keys_are_not_stripped_from_their_own_kinds() {
    let slime = round_trip(
        r#"{id:"minecraft:slime",Pos:[0.5d,64.0d,0.5d],Size:2}"#,
        "minecraft:slime",
        Species::Slime,
    );
    kept(&slime, &["Size"]);

    let axolotl = round_trip(
        r#"{id:"minecraft:axolotl",Pos:[0.5d,64.0d,0.5d],Variant:3}"#,
        "minecraft:axolotl",
        Species::Axolotl,
    );
    kept(&axolotl, &["Variant"]);
}

/// Fields vanilla's entity classes never save, on the entities a pre-1.16 world carries them on.
#[test]
fn old_world_leftovers_are_not_saved_again() {
    let strip = |snbt: &str| {
        let mut tag = parse_snbt(snbt).unwrap().0;
        strip_legacy_entity_keys(&mut tag);
        tag
    };
    for (snbt, keys) in [
        (
            r#"{id:"minecraft:armor_stand",Dimension:0}"#,
            &["Dimension"][..],
        ),
        (
            r#"{id:"minecraft:villager",Riches:1,Willing:1b}"#,
            &["Riches", "Willing"],
        ),
        (
            r#"{id:"minecraft:hopper_minecart",TransferCooldown:4}"#,
            &["TransferCooldown"],
        ),
        (
            r#"{id:"minecraft:minecart",DisplayTile:1,CustomDisplayTile:1b}"#,
            &["DisplayTile", "CustomDisplayTile"],
        ),
        (
            r#"{id:"minecraft:llama",body_armor_item:{id:"a"},equipment:{body:{id:"a"}}}"#,
            &["body_armor_item"],
        ),
        (r#"{id:"minecraft:oak_chest_boat",Type:"oak"}"#, &["Type"]),
        (
            r#"{id:"minecraft:sheep",AttackTime:0s,Equipment:[{},{},{},{},{}]}"#,
            &["AttackTime", "Equipment"],
        ),
        (
            r#"{id:"minecraft:pig",Equipment:[{},{id:301s},{},{},{}],equipment:{feet:{id:"a"}}}"#,
            &["Equipment"],
        ),
    ] {
        gone(&strip(snbt), keys);
    }
    // Never the only copy of the armor, and never a mod's entity.
    kept(
        &strip(
            r#"{id:"minecraft:sheep",Equipment:[{id:"a"},{id:"b"},{},{},{}],equipment:{mainhand:{id:"a"}}}"#,
        ),
        &["Equipment"],
    );
    for held in ["{}", r#"{id:"minecraft:air",count:1}"#] {
        kept(
            &strip(&format!(
                r#"{{id:"minecraft:pig",Equipment:[{{}},{{id:9999s}},{{}},{{}},{{}}],equipment:{{feet:{held}}}}}"#
            )),
            &["Equipment"],
        );
        kept(
            &strip(&format!(
                r#"{{id:"minecraft:horse",body_armor_item:{{id:"a"}},equipment:{{body:{held}}}}}"#
            )),
            &["body_armor_item"],
        );
    }
    kept(
        &strip(r#"{id:"minecraft:horse",body_armor_item:{id:"a"}}"#),
        &["body_armor_item"],
    );
    kept(
        &strip(r#"{id:"mod:ship_boat",Type:"oak",Dimension:0}"#),
        &["Type", "Dimension"],
    );
    kept(&strip(r#"{id:"minecraft:fox",Type:"snow"}"#), &["Type"]);
}
