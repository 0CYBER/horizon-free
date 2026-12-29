use crate::entity_nbt::{armor_stand_from_nbt, armor_stand_to_nbt, mob_from_nbt, mob_to_nbt};
use crate::mobs::Species;
use crate::save::{LevelShape, SaveDir};
use horizon_core::{
    nbt::{JavaString, Limits, Tag},
    position::ChunkPos,
    version::DATA_VERSION,
};
use horizon_world::region::RegionFile;

// Key streams from 26.4.1 CompoundTag.write, with fields put by Entity,
// LivingEntity and each subclass. Inspect the decompressed bytes in the file before
// reading into a map, which would itself reorder the fields.
const STAND: &str = "Brain Invulnerable FallFlying ShowArms PortalCooldown AbsorptionAmount \
    DisabledSlots DeathTime Pose id Invisible UUID Motion Small Health fall_distance Air OnGround \
    Rotation current_impulse_context_reset_grace_time Pos Fire NoBasePlate attributes HurtTime";
const COW: &str = "AgeLocked Brain Invulnerable FallFlying ForcedAge sound_variant PortalCooldown \
    AbsorptionAmount InLove DeathTime variant PersistenceRequired id UUID Age Motion Health \
    LeftHanded fall_distance Air OnGround Rotation current_impulse_context_reset_grace_time Pos \
    Fire CanPickUpLoot attributes HurtTime";
const ZOMBIE: &str = "Brain IsBaby Invulnerable FallFlying FreezingTime PortalCooldown \
    AbsorptionAmount InWaterTime DeathTime PersistenceRequired id UUID Motion Health LeftHanded \
    fall_distance Air OnGround Rotation current_impulse_context_reset_grace_time Pos CanBreakDoors \
    Fire FrostbiteConversionTime CanPickUpLoot attributes HurtTime DrownedConversionTime";

// Payloads from NbtIo.write after Entity.saveAsPassenger on a detached
// 26.4.1 ServerLevel. Spell out the nonzero data and nested field order so
// neither the compound constructor nor the codec under test builds the oracle.
fn vanilla_record(entity: &str, keys: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    for key in keys.split_ascii_whitespace() {
        let (kind, payload): (u8, &[u8]) = match key {
            "Brain" => (10, b"\x0a\0\x08memories\0\0"),
            "Pose" => (10, &[0]),
            "PortalCooldown" | "DisabledSlots" | "current_impulse_context_reset_grace_time"
            | "ForcedAge" | "InLove" | "Age" => (3, &[0; 4]),
            "FreezingTime" | "InWaterTime" | "FrostbiteConversionTime" | "DrownedConversionTime" => (3, &[255; 4]),
            "AbsorptionAmount" => (5, &[0; 4]),
            "Health" if entity == "minecraft:cow" => (5, &[0x41, 0x20, 0, 0]),
            "Health" => (5, &[0x41, 0xa0, 0, 0]),
            "Fire" | "DeathTime" | "HurtTime" => (2, &[0; 2]),
            "Air" => (2, &[1, 44]),
            "fall_distance" => (6, &[0; 8]),
            "UUID" => (11, &[0, 0, 0, 4, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1]),
            "id" => (8, entity.as_bytes()),
            "sound_variant" => (8, b"minecraft:classic"),
            "variant" => (8, b"minecraft:temperate"),
            "Pos" => (9, &[6, 0, 0, 0, 3, 0x3f, 0xf8, 0, 0, 0, 0, 0, 0, 0x40, 0x50, 0, 0, 0, 0, 0, 0, 0x40, 4, 0, 0, 0, 0, 0, 0]),
            "Motion" => (9, &[6, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            "Rotation" => (9, &[5, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0]),
            "attributes" if entity == "minecraft:zombie" => (9, b"\x0a\0\0\0\x01\x08\0\x02id\0\x18minecraft:movement_speed\x06\0\x04base\x3f\xcd\x70\xa3\xe0\0\0\0\0"),
            "attributes" => (9, &[0; 5]),
            _ => (1, &[0]),
        };
        bytes.extend([kind, 0, key.len() as u8]);
        bytes.extend(key.bytes());
        if kind == 8 {
            bytes.extend([0, payload.len() as u8]);
        }
        bytes.extend(payload);
    }
    bytes.push(0);
    bytes
}

// EntityStorage.storeEntities writes Position, DataVersion and Entities in
// this iteration order. Horizon also stores its effect-migration marker.
fn chunk_bytes(payload: &[u8]) -> Vec<u8> {
    let mut bytes = b"\x0a\0\0\x0b\0\x08Position\0\0\0\x02".to_vec();
    bytes.extend([0; 8]);
    bytes.extend(b"\x03\0\x0bDataVersion");
    bytes.extend(DATA_VERSION.to_be_bytes());
    bytes.extend(b"\x01\0\x1ehorizon:effect_modifiers_saved\x01");
    bytes.extend(b"\x09\0\x08Entities\x0a\0\0\0\x01");
    bytes.extend(payload);
    bytes.push(0);
    bytes
}

/// Drop the writer and its pending-write cache, inspect the compressed
/// Anvil record and read the same entity from a new SaveDir.
fn save_and_reopen(tag: Tag, reference: &[u8]) -> Tag {
    let dir = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
    open()
        .save_entities(vec![((0, 0), vec![tag.clone()])])
        .unwrap();
    let record = RegionFile::open(dir.path().join("entities/r.0.0.mca"))
        .unwrap()
        .read(ChunkPos::new(0, 0))
        .unwrap()
        .unwrap();
    let raw = record
        .compression
        .decode(&record.compressed, Limits::saved().max_bytes)
        .unwrap();
    assert_eq!(raw, chunk_bytes(reference), "{tag:?}");
    let mut list = open().try_load_entities(0, 0).unwrap();
    assert_eq!(list, [tag]);
    list.pop().unwrap()
}

#[test]
fn fresh_and_loaded_entities_write_the_same_vanilla_record_order() {
    for (id, species, expected) in [
        ("minecraft:armor_stand", None, STAND),
        ("minecraft:cow", Some(Species::Cow), COW),
        ("minecraft:zombie", Some(Species::Zombie), ZOMBIE),
    ] {
        let seed = Tag::compound([
            ("id", Tag::String(id.into())),
            ("Pos", crate::save::doubles(&[1.5, 64.0, 2.5])),
        ]);
        let save = |raw: Option<&Tag>| {
            let data = raw.unwrap_or(&seed);
            if let Some(species) = species {
                let mut kind = crate::mobs::sensor_scan_tests::kind();
                let ty = std::sync::Arc::make_mut(&mut kind);
                ty.id = id.into();
                ty.species = species;
                if species == Species::Zombie {
                    ty.flags.animal = false;
                    ty.max_health = 20.0;
                    ty.speed = f64::from(0.23f32);
                    std::sync::Arc::make_mut(&mut ty.attributes)
                        .insert("minecraft:movement_speed".into(), ty.speed);
                }
                let types = [(id.into(), kind)].into();
                let mob = mob_from_nbt(data, &types, 1, None).unwrap();
                mob_to_nbt(&mob, [1; 4], raw, None, |_| None)
            } else {
                let stand = armor_stand_from_nbt(data, 1).unwrap();
                armor_stand_to_nbt(&stand, [1; 4], raw)
            }
        };
        let reference = vanilla_record(id, expected);
        let loaded = save_and_reopen(save(None), &reference);
        save_and_reopen(save(Some(&loaded)), &reference);
    }
}

#[test]
fn passengers_start_fresh_maps_and_extensions_keep_their_utf16() {
    // At capacity 16 "data" and "Passengers" share a bucket. The base
    // writer emits data first. Inside the passenger, id precedes Rotation.
    let passenger = Tag::compound([
        ("id", Tag::String("minecraft:pig".into())),
        ("Rotation", Tag::List(vec![])),
    ]);
    let parent = Tag::compound([
        ("id", Tag::String("minecraft:marker".into())),
        ("Passengers", Tag::List(vec![passenger])),
        (
            "data",
            Tag::compound([(JavaString(vec![0xd800]), Tag::Byte(4))]),
        ),
    ]);
    let reference = b"\x0a\0\x04data\x01\0\x03\xed\xa0\x80\x04\0\
        \x09\0\x0aPassengers\x0a\0\0\0\x01\
        \x08\0\x02id\0\x0dminecraft:pig\
        \x09\0\x08Rotation\0\0\0\0\0\0\
        \x08\0\x02id\0\x10minecraft:marker\0";
    save_and_reopen(parent, reference);
}

#[test]
fn nested_entity_codecs_keep_their_own_table_order() {
    // CompoundTag.write key streams from a pig, villager, allay and item
    // display. Use short payloads to isolate the colliding field names.
    for (id, field, keys) in [
        (
            "minecraft:pig",
            "item_based_steering",
            "boost_time_total boost_time boosting",
        ),
        (
            "minecraft:villager",
            "VillagerData",
            "profession level type",
        ),
        ("minecraft:allay", "listener", "selector event_delay"),
        (
            "minecraft:item_display",
            "transformation",
            "left_rotation translation right_rotation scale",
        ),
    ] {
        let nested = Tag::compound(
            keys.split_ascii_whitespace()
                .map(|name| (name, Tag::Byte(1))),
        );
        let entity = Tag::compound([("id", Tag::String(id.into())), (field, nested)]);
        let mut id_bytes = vec![8, 0, 2, b'i', b'd', 0, id.len() as u8];
        id_bytes.extend(id.bytes());
        let mut field_bytes = vec![10, 0, field.len() as u8];
        field_bytes.extend(field.bytes());
        for key in keys.split_ascii_whitespace() {
            field_bytes.extend([1, 0, key.len() as u8]);
            field_bytes.extend(key.bytes());
            field_bytes.push(1);
        }
        field_bytes.push(0);
        let mut reference = if field == "transformation" {
            [id_bytes, field_bytes].concat()
        } else {
            [field_bytes, id_bytes].concat()
        };
        reference.push(0);
        save_and_reopen(entity, &reference);
    }
}
