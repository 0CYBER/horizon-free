//! Vanilla 26.3 entity NBT (`Entity.saveWithoutId` and the subclasses'
//! `addAdditionalSaveData`) for the entities Horizon simulates: mobs, item
//! entities, experience orbs, arrows and falling blocks. Encoding starts from
//! the compound the entity was loaded with, when there is one, so fields
//! Horizon does not model (variants, attributes, equipment, custom names)
//! survive a Horizon save.
use crate::{
    arrows::Pickup,
    entities::{ArmorStand, Cushion, ExperienceOrb, ItemEntity, ItemFrame, Painting},
    mobs::villager::professions::save::villager_data,
    mobs::{Mob, MobType, Who},
    nbt_path::{byte_value, int_value, short_value},
    projectiles::{Projectile, ProjectileKind},
    save::{
        doubles, float, floats, item_from_nbt, item_to_nbt, number, put, read_doubles, text,
        uuid_from_tag, uuid_tag,
    },
};
use horizon_core::{geometry::Vec3, random::LegacyRandom};
use std::{collections::HashMap, sync::Arc};
mod boat_load;
pub use boat_load::boat_from_nbt;
mod projectile_fields;
use projectile_fields::{load_projectile_entity_fields, put_projectile_entity_fields};
mod ai_pause;
pub use ai_pause::write_ai_paused;
mod mannequin;
mod mob_attributes;
mod mob_death;
mod mob_fields;
mod mob_species;
mod record;
mod refs;
mod saved_attributes;
pub use horizon_client_core::entity_data::{CUSTOM_DATA_NAME, EntityData};
pub use record::{
    TemplateOrder, command_entity_tag, write_entity_chunk_into, write_entity_chunk_with_data,
};
pub use refs::who_by_uuid;
pub(crate) use saved_attributes::mark_legacy_absorption;
pub use saved_attributes::{
    EFFECTS_WITHOUT_MODIFIERS, mark_effects_without_modifiers, name_attribute_ids,
    with_attribute_ids,
};

use {
    horizon_core::nbt::{Compound, JavaString, Tag},
    horizon_world::registry::{BlockRegistry, BlockStateId},
};

/// Saved data carried by `ConversionType.convertCommon` outside the modelled
/// mob fields. The converted entity has its own identity and type-specific data;
/// only its command tags are inherited from the old entity's raw compound.
pub fn conversion_tags(raw: Option<&Tag>) -> Option<Tag> {
    let Tag::List(tags) = raw?.get("Tags")? else {
        return None;
    };
    (!tags.is_empty()).then(|| Tag::compound([("Tags", Tag::List(tags.clone()))]))
}

fn string(s: &str) -> Tag {
    Tag::String(s.into())
}

/// `key` in UTF-16 in a buffer kept per thread (the same trick as
/// `horizon_core::nbt::with_key`), so overwriting or removing a key of a
/// compound being built does not allocate a `JavaString` only to drop it.
/// The buffer is borrowed only for the call: never nest these helpers.
fn with_key_scratch<R>(key: &str, f: impl FnOnce(&JavaString) -> R) -> R {
    thread_local! {
        static KEY_SCRATCH: std::cell::RefCell<JavaString> = const {
            std::cell::RefCell::new(JavaString(Vec::new()))
        };
    }
    KEY_SCRATCH.with_borrow_mut(|units| {
        units.0.clear();
        if key.is_ascii() {
            units.0.extend(key.bytes().map(u16::from));
        } else {
            units.0.extend(key.encode_utf16());
        }
        f(units)
    })
}

/// [`put`](crate::save::put) without allocating the key when it already exists.
fn put_map(map: &mut Compound, key: &str, value: Tag) {
    with_key_scratch(key, |k| match map.get_mut(k) {
        Some(slot) => *slot = value,
        None => {
            map.insert(k.clone(), value);
        }
    });
}
fn put_tag(tag: &mut Tag, key: &str, value: Tag) {
    if let Tag::Compound(map) = tag {
        put_map(map, key, value);
    }
}
fn or_insert_map(map: &mut Compound, key: &str, value: Tag) {
    with_key_scratch(key, |k| {
        if !map.contains_key(k) {
            map.insert(k.clone(), value);
        }
    });
}
fn remove_map(map: &mut Compound, key: &str) {
    with_key_scratch(key, |k| {
        map.remove(k);
    });
}
fn get_map<'a>(map: &'a Compound, key: &str) -> Option<&'a Tag> {
    with_key_scratch(key, |k| map.get(k))
}

mod bucket_and_components;
mod decor_and_vehicles;
mod effects;
mod hanging;
mod legacy;
mod mob_load;
mod mob_save;
mod names;
mod objects;
mod projectiles;
mod trident;
mod villager_and_memories;

pub(crate) use bucket_and_components::SALMON_SIZES;
pub use bucket_and_components::{
    AXOLOTL_VARIANTS, TROPICAL_PATTERNS, apply_item_components, bucket_components, bucket_data,
};
pub use decor_and_vehicles::{
    armor_stand_from_nbt, armor_stand_to_nbt, boat_to_nbt, cushion_from_nbt, cushion_to_nbt,
    falling_block_flags, falling_block_from_nbt, falling_block_to_nbt, falling_state_from_nbt,
    frame_rotation, ground_from_nbt, item_frame_from_nbt, item_frame_to_nbt, vehicle_to_nbt,
};
use effects::{effects_nbt, read_stored_effect, saved_amplifier};
pub use hanging::*;
pub use horizon_client_core::component::name_text;
pub use legacy::strip_legacy_entity_keys;
pub use mob_load::{
    mob_from_nbt, mob_from_nbt_remote, mob_from_nbt_with_random, reload_mob_from_nbt,
    spawned_mob_from_nbt,
};
pub use mob_save::home_block_pos;
pub(crate) use mob_save::profile_from_nbt;
use mob_save::{
    MOB_ONLY_KEYS, MODEL_PARTS, conversion_time, custom_name, freezing_conversion_time,
    freezing_time, mob_from_nbt_at, put_attributes, put_sulfur_attributes,
    remove_zombie_tracker_tags, warden_anger_from_nbt, warden_anger_to_nbt,
};
pub use mob_save::{
    attribute_entries, mob_to_nbt, profile_nbt, put_live_attributes, read_mob_home, was_cured,
};
pub use objects::{
    entity_base_tag, evoker_fangs_to_nbt, item_entity_from_nbt, item_entity_to_nbt,
    item_entity_to_nbt_with_items, ominous_item_spawner_from_nbt, ominous_item_spawner_to_nbt,
    orb_to_nbt, orbs_from_nbt, tnt_owner, tnt_power, tnt_to_nbt,
};
pub use projectiles::{
    RocketNbt, RocketSave, arrow_from_nbt, arrow_to_nbt, bullet_target, fireball_from_nbt,
    fireball_to_nbt, firework_rocket_from_nbt, firework_rocket_to_nbt, owner_uuid,
    saved_with_chunk, spit_or_bullet_from_nbt, spit_or_bullet_to_nbt, throwable_from_nbt,
    throwable_kind, throwable_to_nbt,
};
pub use trident::{TRIDENT_HIT_GROUND, TridentNbt, TridentSave, trident_from_nbt, trident_to_nbt};
pub use villager_and_memories::{offers_from_nbt, offers_to_nbt};
use villager_and_memories::{
    put_memories, put_offers, read_variant, read_villager, restore_axolotl_memories,
    restore_warden_owned_memories, write_axolotl_memories, write_warden_owned_memories,
};

/// Entity type ID (`id`).
pub fn kind(tag: &Tag) -> Option<String> {
    horizon_client_core::identifier::normalize_id(&text(tag.get("id"))?)
}
/// Where a mod's entity keeps the mobs that ride it. It stands beside `Passengers`, which holds its other riders.
pub const MOB_PASSENGERS: &str = horizon_world::datafix::MOB_PASSENGERS;
/// The keys of `tag`, a saved entity, under which the entities that ride it are saved. Whoever looks for an entity in
/// a record, or takes one out of it, goes through all of them. Only a mod's entity has [`MOB_PASSENGERS`]: on any other
/// the key is data no load reads.
pub fn rider_keys(tag: &Tag) -> &'static [&'static str] {
    const KEYS: [&str; 2] = ["Passengers", MOB_PASSENGERS];
    let mobs = matches!(tag.get(MOB_PASSENGERS), Some(Tag::List(_)))
        && kind(tag).is_some_and(|kind| !kind.starts_with("minecraft:"));
    &KEYS[..1 + usize::from(mobs)]
}
/// The entities that ride `tag`, a saved entity, itself: those of all its [`rider_keys`].
pub fn riders(tag: &Tag) -> impl Iterator<Item = &Tag> {
    let lists = rider_keys(tag).iter().filter_map(|key| tag.get(key));
    lists.flat_map(|list| match list {
        Tag::List(riders) => riders.as_slice(),
        _ => &[],
    })
}
/// Runs `run` for each of [`riders`].
pub fn for_each_rider(tag: &mut Tag, mut run: impl FnMut(&mut Tag)) {
    for key in rider_keys(tag) {
        if let Some(Tag::List(riders)) = tag.get_mut(key) {
            riders.iter_mut().for_each(&mut run);
        }
    }
}
/// The clamp `Entity.load` applies to every saved position: ±3.0000512E7 on x
/// and z, ±2.0E7 on y.
pub fn clamp_loaded_position(p: [f64; 3]) -> [f64; 3] {
    [
        p[0].clamp(-30_000_512.0, 30_000_512.0),
        p[1].clamp(-20_000_000.0, 20_000_000.0),
        p[2].clamp(-30_000_512.0, 30_000_512.0),
    ]
}
/// `Entity.load`'s `Pos`: the saved coordinates, clamped to the world's limits.
pub fn position(tag: &Tag) -> Option<Vec3> {
    read_doubles::<3>(tag.get("Pos")).map(|p| {
        let p = clamp_loaded_position(p);
        Vec3::new(p[0], p[1], p[2])
    })
}
pub fn uuid(tag: &Tag) -> Option<[i32; 4]> {
    uuid_from_tag(tag.get("UUID"))
}
pub fn motion(tag: &Tag) -> Vec3 {
    read_doubles::<3>(tag.get("Motion")).map_or(Vec3::ZERO, |m| Vec3::new(m[0], m[1], m[2]))
}
/// A saved Motion as `Entity.load` takes it: a component faster than 10 blocks
/// a tick loads as 0.
pub fn loaded_motion(tag: &Tag) -> Vec3 {
    let m = motion(tag);
    let clamp = |v: f64| if v.abs() > 10.0 { 0.0 } else { v };
    Vec3::new(clamp(m.x), clamp(m.y), clamp(m.z))
}
pub fn rotation(tag: &Tag) -> [f32; 2] {
    read_doubles::<2>(tag.get("Rotation")).map_or([0.0; 2], |r| [r[0] as f32, r[1] as f32])
}
/// `Entity.baseTick` for a burning entity Horizon keeps as its loaded compound:
/// one tick off a positive `Fire`, which an unset or spent `Fire` leaves alone.
pub fn count_down_fire(tag: &mut Tag) {
    let Tag::Compound(c) = tag else { return };
    if let Some(ticks) = number(get_map(c, "Fire")).map(|v| v as i16)
        && ticks > 0
    {
        put_map(c, "Fire", Tag::Short(ticks - 1));
    }
}
/// `Entity.processPortalCooldown` for an entity Horizon keeps as its loaded
/// compound, outside the portal pass: one tick off a positive `PortalCooldown`.
pub fn count_down_portal_cooldown(tag: &mut Tag) {
    let cooldown = tag.get("PortalCooldown").and_then(int_value).unwrap_or(0);
    if cooldown > 0 {
        put(tag, "PortalCooldown", Tag::Int(cooldown - 1));
    }
}
/// `Entity.baseTick` of a fire-immune entity (an `AreaEffectCloud`): a positive
/// `Fire` is cleared on its tick, while a loaded 0 or negative value stays.
pub fn clear_positive_fire(tag: &mut Tag) {
    let Tag::Compound(c) = tag else { return };
    if let Some(ticks) = number(get_map(c, "Fire")).map(|v| v as i16)
        && ticks > 0
    {
        put_map(c, "Fire", Tag::Short(0));
    }
}
/// `Entity.load`'s angles on a fresh entity: `setYRot` and `setXRot` discard a
/// non-finite angle (0 stays) and clamp `xRot % 360` to +-90, then `setRot`
/// takes both `% 360` again.
pub fn loaded_rotation(tag: &Tag) -> [f32; 2] {
    loaded_rotation_over(tag, [0.0, 0.0])
}
/// [`loaded_rotation`] on an entity that already has `previous` angles
/// (`/data merge` runs `Entity.load` on the live entity): a non-finite angle
/// keeps the previous one.
pub fn loaded_rotation_over(tag: &Tag, previous: [f32; 2]) -> [f32; 2] {
    let [yaw, pitch] = rotation(tag);
    let yaw = if yaw.is_finite() { yaw } else { previous[0] };
    let pitch = if pitch.is_finite() {
        (pitch % 360.0).clamp(-90.0, 90.0)
    } else {
        previous[1]
    };
    [yaw % 360.0, pitch % 360.0]
}
/// `TagValueInput.getBooleanOr`: a numeric tag's byteValue is nonzero, with a false default.
pub fn flag(tag: &Tag, key: &str) -> bool {
    flag_or(tag, key, false)
}
/// `getBooleanOr(key, default)`: any numeric tag's nonzero test, else `default`.
pub fn flag_or(tag: &Tag, key: &str, default: bool) -> bool {
    // NumericTag.byteValue (26.4): floats floor and saturate into the byte
    // range; integral tags keep their low byte.
    tag.get(key)
        .and_then(byte_value)
        .map_or(default, |value| value != 0)
}

/// `Entity.saveWithoutId`: write the movement flags and the flags retained
/// from `Entity.load` as booleans. Only OnGround and Invulnerable write false.
pub fn write_saved_flags(tag: &mut Tag, on_ground: bool, no_gravity: bool) {
    let invulnerable = flag(tag, "Invulnerable");
    let Tag::Compound(map) = tag else {
        return;
    };
    put_map(map, "OnGround", Tag::Byte(i8::from(on_ground)));
    put_map(map, "Invulnerable", Tag::Byte(i8::from(invulnerable)));
    if no_gravity {
        put_map(map, "NoGravity", Tag::Byte(1));
    } else {
        remove_map(map, "NoGravity");
    }
    for name in ["CustomNameVisible", "Silent", "Glowing", "HasVisualFire"] {
        with_key_scratch(name, |key| {
            let Some(value) = map.get_mut(key) else {
                return;
            };
            if byte_value(value).is_some_and(|n| n != 0) {
                *value = Tag::Byte(1);
            } else {
                map.remove(key);
            }
        });
    }
}

/// `Entity.saveWithoutId` fields every entity has, over the loaded compound.
struct Base<'a> {
    id: &'a str,
    uuid: [i32; 4],
    position: Vec3,
    motion: Vec3,
    rotation: [f32; 2],
    on_ground: bool,
    fall_distance: f64,
}

impl Base<'_> {
    fn tag(&self, raw: Option<&Tag>) -> Tag {
        let fields = [
            ("id", string(self.id)),
            ("UUID", Tag::IntArray(self.uuid.to_vec())),
            (
                "Pos",
                doubles(&[self.position.x, self.position.y, self.position.z]),
            ),
            (
                "Motion",
                doubles(&[self.motion.x, self.motion.y, self.motion.z]),
            ),
            ("Rotation", floats(&self.rotation)),
            ("fall_distance", Tag::Double(self.fall_distance.to_bits())),
        ];
        let defaults = [
            ("Fire", Tag::Short(0)),
            ("Air", Tag::Short(300)),
            ("PortalCooldown", Tag::Int(0)),
        ];
        let mut map = match raw {
            Some(Tag::Compound(map)) if !map.is_empty() => map.clone(),
            // A fresh Entity.saveWithoutId has no optional flags or old keys to clean up.
            _ => {
                return Tag::compound(fields.into_iter().chain(defaults).chain([
                    ("OnGround", Tag::Byte(i8::from(self.on_ground))),
                    ("Invulnerable", Tag::Byte(0)),
                ]));
            }
        };
        for (key, value) in fields {
            put_map(&mut map, key, value);
        }
        // Entity.saveWithoutId writes Tags only for a nonempty live set.
        if matches!(get_map(&map, "Tags"), Some(Tag::List(tags)) if tags.is_empty()) {
            remove_map(&mut map, "Tags");
        }
        // Entity.load reads typed fields. Leave already-typed and nonnumeric
        // tags alone. int_value floors floats before the narrowing cast.
        for (name, default) in defaults {
            with_key_scratch(name, |key| {
                let Some(value) = map.get_mut(key) else {
                    map.insert(key.clone(), default);
                    return;
                };
                if value.id() != default.id()
                    && let Some(n) = int_value(value)
                {
                    *value = if matches!(default, Tag::Short(_)) {
                        Tag::Short(n as i16)
                    } else {
                        Tag::Int(n)
                    };
                }
            });
        }
        let mut tag = Tag::Compound(map);
        let no_gravity = flag(&tag, "NoGravity");
        write_saved_flags(&mut tag, self.on_ground, no_gravity);
        strip_legacy_entity_keys(&mut tag);
        strip_raw_mob_flags(&mut tag);
        tag
    }
}

/// `Mob.addAdditionalSaveData` owns these flags. `mob_to_nbt` writes them
/// from live state after the base tag. The dragon has its own writer and
/// still relies on its loaded values. Mod-owned compounds stay opaque.
pub fn strip_raw_mob_flags(tag: &mut Tag) {
    if (tag.get("NoAI").is_some() || tag.get("PersistenceRequired").is_some())
        && let Some(id) = kind(tag)
        && id.starts_with("minecraft:")
        && id != "minecraft:ender_dragon"
        && let Tag::Compound(map) = tag
    {
        remove_map(map, "NoAI");
        remove_map(map, "PersistenceRequired");
    }
}

/// `Entity.saveWithoutId`'s common fields for entities Horizon keeps as raw
/// compounds: each one is inserted only when the loaded compound has no value
/// for it, so explicit values survive.
pub fn fill_common_defaults(tag: &mut Tag) {
    let Tag::Compound(map) = tag else {
        return;
    };
    for (key, value) in [
        ("Motion", doubles(&[0.0, 0.0, 0.0])),
        ("OnGround", Tag::Byte(0)),
        ("fall_distance", Tag::Double(0.0f64.to_bits())),
        ("Air", Tag::Short(300)),
        ("Invulnerable", Tag::Byte(0)),
        ("PortalCooldown", Tag::Int(0)),
    ] {
        or_insert_map(map, key, value);
    }
}

/// The mobs that save `Age` and `AgeLocked`.
fn saves_age(s: crate::mobs::Species) -> bool {
    use crate::mobs::{Species, finalize::ageable, species::can_be_a_baby};
    s == Species::Tadpole || (ageable(s) && can_be_a_baby(s))
}
/// `LivingEntity` + `Mob` (+ `AgeableMob`, creeper and skeleton specifics).
/// The mobs whose class extends vanilla's `Animal` (and so save `InLove`):
/// not allays, villagers, golems, dolphins or fish.
fn is_animal(id: &str) -> bool {
    matches!(
        id.strip_prefix("minecraft:").unwrap_or(id),
        "pig"
            | "cow"
            | "mooshroom"
            | "sheep"
            | "chicken"
            | "rabbit"
            | "horse"
            | "donkey"
            | "mule"
            | "zombie_horse"
            | "skeleton_horse"
            | "llama"
            | "trader_llama"
            | "goat"
            | "panda"
            | "polar_bear"
            | "fox"
            | "wolf"
            | "cat"
            | "ocelot"
            | "parrot"
            | "bee"
            | "turtle"
            | "armadillo"
            | "frog"
            | "axolotl"
            | "hoglin"
            | "strider"
            | "camel"
            | "camel_husk"
            | "sniffer"
            | "happy_ghast"
            | "nautilus"
            | "zombie_nautilus"
    )
}
use crate::mobs::persistent_anger;
/// The single player's UUID (`offline_uuid("Player")`): the entity the
/// neutral mobs are angry at.
pub(crate) fn player_uuid() -> [i32; 4] {
    // The offline UUID is a pure function of "Player"; computing its MD5 on
    // every save of a mob angry at the player is pure waste.
    static PLAYER_UUID: std::sync::OnceLock<[i32; 4]> = std::sync::OnceLock::new();
    *PLAYER_UUID.get_or_init(|| {
        let u = horizon_protocol::crypto::offline_uuid("Player");
        [
            (u >> 96) as u32 as i32,
            (u >> 64) as u32 as i32,
            (u >> 32) as u32 as i32,
            u as u32 as i32,
        ]
    })
}
/// The UUID a save writes for a reference to `who`. A mob is only an id here:
/// its UUID lives in the game layer (`EntityMemory.uuids`), which is what
/// `uuid_of` answers from. When it answers `None` (the mob is no longer in the
/// level) nothing is written, rather than a made-up UUID that would name nothing
/// when the save is read back. The reference comes back with [`who_by_uuid`].
///
/// `mob_to_nbt`'s `uuid_of` is this for a field of a mob's own compound; the
/// game layer's `Game::save_who_uuid` is the same rule for a field written
/// outside one (a bullet's `Target`), answered from `EntityMemory::uuid_of`.
pub fn who_uuid(who: Who, uuid_of: &mut impl FnMut(u32) -> Option<[i32; 4]>) -> Option<[i32; 4]> {
    match who {
        Who::Player => Some(player_uuid()),
        Who::Mob(id) => uuid_of(id),
    }
}
/// Replace every reference to the player `old` in a saved entity with `new`. Older
/// Horizon worlds named their single player by the offline UUID (`Owner` on tamed
/// animals and horses, a projectile's `Owner` and an item's `Thrower`, a fox's
/// `Trusted`, `angry_at`, a leash's `UUID`); when such a world opens under the
/// account (`lan::playerdata::migrate_owner`), a chunk's entities are rewritten as
/// they load, and their next save keeps the account's UUID. A reference is the
/// player's four ints, wherever the entity keeps it; an entity's own `UUID` never
/// names the player.
pub fn migrate_player_uuid(tag: &mut Tag, old: [i32; 4], new: [i32; 4]) {
    if old == new {
        return;
    }
    match tag {
        Tag::IntArray(uuid) if uuid.as_slice() == old.as_slice() => uuid.copy_from_slice(&new),
        Tag::List(list) => {
            for tag in list {
                migrate_player_uuid(tag, old, new);
            }
        }
        Tag::Compound(map) => {
            for tag in map.values_mut() {
                migrate_player_uuid(tag, old, new);
            }
        }
        _ => {}
    }
}

/// `BlockState.CODEC`: the block's name when the state is that block's
/// default, `{id, properties}` for any other state.
pub fn state_to_nbt(registry: &BlockRegistry, state: BlockStateId) -> Tag {
    match registry.state(state) {
        Some(s) if registry.default_state(&s.name) == Some(state) => string(&s.name),
        Some(s) => s.to_nbt(),
        None => string("minecraft:air"),
    }
}
/// A modern saved entry read tolerantly: a bare block name, or
/// `{id, properties}` with its string-valued properties. `None` when the
/// entry carries no readable block name.
fn modern_name_properties(tag: &Tag) -> Option<(String, Vec<(String, String)>)> {
    match tag {
        Tag::String(name) => Some((name.to_string_lossy(), Vec::new())),
        _ => {
            let Tag::String(name) = tag.get("id")? else {
                return None;
            };
            Some((
                name.to_string_lossy(),
                horizon_world::registry::string_properties(tag, "properties"),
            ))
        }
    }
}
/// `BlockState.CODEC` read back: a block name or `{id, properties}` (or the
/// legacy `{Name, Properties}`), resolved with
/// [`BlockRegistry::tolerant_state_id`]: missing properties take their
/// defaults, unknown keys are ignored, and an invalid value keeps only its
/// own property's default. A name the registry does not know is `None`.
pub fn state_from_nbt(registry: &BlockRegistry, tag: &Tag) -> Option<BlockStateId> {
    let (name, properties) = match tag.get("Name") {
        Some(Tag::String(name)) => (
            name.to_string_lossy(),
            horizon_world::registry::string_properties(tag, "Properties"),
        ),
        _ => modern_name_properties(tag)?,
    };
    let properties: Vec<(&str, &str)> = properties
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    registry.tolerant_state_id(&name, &properties)
}
/// `BlockState.isAir`: air, cave air and void air.
fn is_air(registry: &BlockRegistry, state: BlockStateId) -> bool {
    registry.state(state).is_some_and(|s| {
        matches!(
            s.name.as_str(),
            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
        )
    })
}

#[cfg(test)]
mod cushion_tests;

#[cfg(test)]
mod tnt_power_tests;

#[cfg(test)]
mod spell_ticks_nbt_tests;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod axolotl_nbt_tests;

#[cfg(test)]
pub(crate) mod sheep_nbt_tests;

#[cfg(test)]
mod item_component_tests;

#[cfg(test)]
mod fireball_nbt_tests;

#[cfg(test)]
mod neutral_anger_tests;

#[cfg(test)]
mod uuid_bridge_tests;

#[cfg(test)]
mod warden_anger_tests;

#[cfg(test)]
mod held_item_name_tests;

#[cfg(test)]
mod shulker_bullet_nbt_tests;

#[cfg(test)]
#[path = "spectral_duration_nbt_tests.rs"]
mod spectral_duration_nbt_tests;

#[cfg(test)]
mod mod_thrown_nbt_tests;

#[cfg(test)]
mod equipment_tests;

#[cfg(test)]
mod axolotl_memory_ttl_tests;

#[cfg(test)]
mod generic_home_nbt_tests;

#[cfg(test)]
mod piglin_live_anger_memory_tests;

#[cfg(test)]
mod pickup_loot_save_tests;

#[cfg(test)]
mod stand_fall_save_tests;

#[cfg(test)]
mod animal_love_cause_tests;

#[cfg(test)]
mod carrier_inventory_tests;

/// Added controls (H192): the sulfur cube's saved archetype attributes are
/// its map's base and permanent modifiers, replacing a stale entry of the
/// same id once, never its transient modifiers.
#[cfg(test)]
mod sulfur_attribute_save_tests;

#[cfg(test)]
mod sulfur_cube_fuse_save_tests;

#[cfg(test)]
mod mob_hidden_speed_tests;

#[cfg(test)]
mod mob_effect_amplifier_codec;

#[cfg(test)]
mod camel_inherited_saved_tests;

#[cfg(test)]
mod equine_temper_preservation_tests;

#[cfg(test)]
mod legacy_keys_tests;

#[cfg(test)]
mod sulfur_bucket_content_tests;

#[cfg(test)]
mod loaded_rotation_tests;
