//! Environment attributes in the registry data of an older client: what its release cannot read is turned
//! into what it can, or left out.
//!
//! Biomes and dimension types carry an `attributes` map, timelines a `tracks` map, both keyed by environment
//! attribute (1.21.11 brought them). An entry is a plain value or `{argument, modifier}`; a track has an
//! optional `modifier`. 26.3 added three attributes and two modifiers: `append` (a list attribute such as
//! `visual/ambient_particles` gets the argument after the value below it) and `overlay` (only for
//! `gameplay/natural_mob_spawns`). An older client parses the whole registry with its own codecs, so one data
//! pack biome with `"modifier": "append"` or a 26.3 attribute fails it ("Failed to parse value" in
//! `worldgen/biome`) and the client leaves with a network protocol error.
//!
//! Vanilla's entries are not sent with data to a client that has its release's core pack (synced.rs), so
//! this only touches data packs' entries:
//! - an attribute the release lacks is left out (its effect can't be shown there anyway);
//! - `append` becomes the plain argument: in a biome or dimension type the value it is added to is the
//!   attribute's default or the dimension's, which for the list attributes is empty unless a dimension type
//!   sets one; a track loses its modifier (override);
//! - another modifier the release lacks leaves out its entry or track.
//!
//! Releases before 1.21.11 ignore an `attributes` map as an unknown field, but their biome `effects` need
//! `fog_color`, `sky_color` and `water_fog_color`, which 1.21.11 moved into attributes, and read every
//! colour as a number where 26.3 writes `"#rrggbb"` ("No key fog_color", "Not a number"). A data pack's biome
//! gets the three from its attributes (an `override` or plain value), else from the overworld's (fog
//! `#c0d8ff`, sky `#78a7ff`) and 1.21.10's default water fog (`#050533`), and its colours as numbers. A data
//! pack's dimension type (an overworld made taller, say) gets back the six fields those releases need
//! ("No key ultrawarm"), see [`old_dimension_type`].
//! Taken from the vanilla jars: the names in `EnvironmentAttributes` and `AttributeModifier$OperationId` of
//! 1.21.11, 26.1.2, 26.2 and 26.3 (26.1, 26.1.1 and 26.1.2 have the same), and `BiomeSpecialEffects`' fields
//! of 1.20.5, 1.21.4 and 1.21.10.
use horizon_core::nbt::{Compound, JavaString, Tag};

use crate::{
    Result,
    adapter::ServerVersion,
    buf::{Codec, Reader, Writer},
    packets::configuration,
};

/// 26.3's attributes 26.2 and 26.1 lack.
const NEW_IN_26_3: &[&str] = &[
    "gameplay/creature_world_gen_spawn_probability",
    "gameplay/natural_mob_spawns",
    "gameplay/straw_bed_rule",
];
/// 26.1's attributes 1.21.11 lacks.
const NEW_IN_26_1: &[&str] = &[
    "visual/ambient_light_color",
    "visual/block_light_tint",
    "visual/night_vision_color",
];
/// 26.3's modifiers every older release lacks (1.21.11 to 26.2 have the same set).
const MODIFIERS_NEW_IN_26_3: &[&str] = &["append", "overlay"];
const APPEND: &str = "append";

/// Whether `version` reads environment attributes at all and lacks some of 26.3's.
fn reads_attributes(version: ServerVersion) -> bool {
    matches!(
        version,
        ServerVersion::V26_2 | ServerVersion::V26_1 | ServerVersion::V1_21_11
    )
}

fn lacks_attribute(version: ServerVersion, key: &str) -> bool {
    let name = key.strip_prefix("minecraft:").unwrap_or(key);
    match version {
        ServerVersion::V26_2 | ServerVersion::V26_1 => NEW_IN_26_3.contains(&name),
        ServerVersion::V1_21_11 => NEW_IN_26_3.contains(&name) || NEW_IN_26_1.contains(&name),
        _ => false,
    }
}

/// The map of environment attributes in an entry of `registry`, by its field name.
fn field(registry: &str) -> Option<&'static str> {
    match registry {
        "minecraft:worldgen/biome" | "minecraft:dimension_type" => Some("attributes"),
        "minecraft:timeline" => Some("tracks"),
        _ => None,
    }
}

fn string(tag: Option<&Tag>) -> Option<String> {
    match tag {
        Some(Tag::String(s)) => Some(s.to_string_lossy()),
        _ => None,
    }
}

enum Entry {
    Keep,
    Drop,
    Replace(Tag),
}

/// One entry of an `attributes` map (`track`: false) or `tracks` map (true).
fn entry(value: &Tag, track: bool) -> Entry {
    let Tag::Compound(map) = value else {
        return Entry::Keep;
    };
    let Some(modifier) = string(value.get("modifier")) else {
        return Entry::Keep;
    };
    // A plain value that is a compound of its own has no `argument` next to a `modifier`.
    if !track && value.get("argument").is_none() {
        return Entry::Keep;
    }
    let name = modifier.strip_prefix("minecraft:").unwrap_or(&modifier);
    if !MODIFIERS_NEW_IN_26_3.contains(&name) {
        return Entry::Keep;
    }
    if name != APPEND {
        return Entry::Drop;
    }
    if track {
        let mut map: Compound = map.clone();
        map.remove(&JavaString::from("modifier"));
        Entry::Replace(Tag::Compound(map))
    } else {
        match value.get("argument") {
            Some(argument) => Entry::Replace(argument.clone()),
            None => Entry::Drop,
        }
    }
}

/// `data`'s attribute map made readable for `version`; whether anything changed.
fn rewrite(version: ServerVersion, data: &mut Tag, field: &str) -> bool {
    let track = field == "tracks";
    let Some(Tag::Compound(map)) = data.get_mut(field) else {
        return false;
    };
    let mut changed = false;
    map.retain(|key, value| {
        if lacks_attribute(version, &key.to_string_lossy()) {
            changed = true;
            return false;
        }
        match entry(value, track) {
            Entry::Keep => true,
            Entry::Drop => {
                changed = true;
                false
            }
            Entry::Replace(new) => {
                *value = new;
                changed = true;
                true
            }
        }
    });
    changed
}

/// `payload` (a `registry_data`) with its environment attributes readable for `version`; `None`: as it is.
pub(super) fn registry_data(version: ServerVersion, payload: &[u8]) -> Result<Option<Vec<u8>>> {
    let before_attributes =
        version != ServerVersion::Current && version.at_most(ServerVersion::V1_21_10);
    if !reads_attributes(version) && !before_attributes {
        return Ok(None);
    }
    let registry = Reader::new(payload).string(32767)?;
    let Some(field) = field(&registry) else {
        return Ok(None);
    };
    if before_attributes && registry != BIOMES && registry != DIMENSION_TYPE {
        return Ok(None);
    }
    let mut p = configuration::RegistryData::read(&mut Reader::new(payload))?;
    let mut changed = false;
    for e in &mut p.entries {
        if let Some(data) = &mut e.data {
            changed |= if before_attributes && registry == BIOMES {
                old_effects(data)
            } else if before_attributes {
                old_dimension_type(version, data)
            } else {
                rewrite(version, data, field)
            };
        }
    }
    if !changed {
        return Ok(None);
    }
    let mut w = Writer::new();
    configuration::RegistryData::write(&p, &mut w);
    Ok(Some(w.data))
}

const BIOMES: &str = "minecraft:worldgen/biome";
const DIMENSION_TYPE: &str = "minecraft:dimension_type";
/// The colours a biome's `effects` had to name before 1.21.11: (field, attribute, value without either).
const OLD_COLOURS: &[(&str, &str, i32)] = &[
    ("fog_color", "visual/fog_color", 0xc0d8ff),
    ("sky_color", "visual/sky_color", 0x78a7ff),
    ("water_fog_color", "visual/water_fog_color", 0x050533),
];
/// The `effects` colours 26.3 may write as `"#rrggbb"` (`dry_foliage_color` from 1.21.5 on; an older client
/// skips it as an unknown field).
const EFFECT_COLOURS: &[&str] = &[
    "fog_color",
    "sky_color",
    "water_fog_color",
    "water_color",
    "foliage_color",
    "dry_foliage_color",
    "grass_color",
];

/// A colour as the number a release before 1.21.11 reads: `"#rrggbb"` or `"#aarrggbb"` (alpha dropped), or an
/// int as it is.
fn colour(tag: &Tag) -> Option<i32> {
    match tag {
        Tag::Int(v) => Some(*v),
        // `[r, g, b]` from 0 to 1 (26.3's `ExtraCodecs.RGB_COLOR_CODEC` alternative): each channel read as a
        // float and made 8-bit as `ARGB.as8BitChannel` does (`Mth.floor(v * 255.0F)`, masked to a byte, no clamp).
        Tag::List(parts) if parts.len() == 3 => {
            let mut rgb = 0;
            for part in parts {
                let v = match part {
                    Tag::Float(bits) => f32::from_bits(*bits),
                    Tag::Double(bits) => f64::from_bits(*bits) as f32,
                    Tag::Int(v) => *v as f32,
                    _ => return None,
                };
                rgb = (rgb << 8) | ((v * 255.0).floor() as i32 & 0xff);
            }
            Some(rgb)
        }
        Tag::String(s) => {
            let s = s.to_string_lossy();
            let hex = s.strip_prefix('#')?;
            if hex.len() != 6 && hex.len() != 8 {
                return None;
            }
            u32::from_str_radix(hex, 16)
                .ok()
                .map(|v| (v & 0xff_ffff) as i32)
        }
        _ => None,
    }
}

/// An attribute's own value in a biome's `attributes`: plain or behind `override`.
fn attribute_value<'a>(data: &'a Tag, name: &str) -> Option<&'a Tag> {
    let Some(Tag::Compound(map)) = data.get("attributes") else {
        return None;
    };
    let value = map.iter().find_map(|(k, v)| {
        let k = k.to_string_lossy();
        (k.strip_prefix("minecraft:").unwrap_or(&k) == name).then_some(v)
    })?;
    match string(value.get("modifier")) {
        None => Some(value),
        Some(m) if m == "override" => value.get("argument"),
        Some(_) => None,
    }
}

/// A biome's `effects` as a release before 1.21.11 reads them; whether anything changed.
fn old_effects(data: &mut Tag) -> bool {
    let found: Vec<(&str, i32)> = OLD_COLOURS
        .iter()
        .filter(|(field, _, _)| data.get("effects").and_then(|e| e.get(field)).is_none())
        .map(|(field, attribute, default)| {
            let value = attribute_value(data, attribute).and_then(colour);
            (*field, value.unwrap_or(*default))
        })
        .collect();
    let Tag::Compound(root) = data else {
        return false;
    };
    let effects = root
        .entry(JavaString::from("effects"))
        .or_insert_with(|| Tag::Compound(Compound::new()));
    let Tag::Compound(effects) = effects else {
        return false;
    };
    let mut changed = false;
    for (field, value) in found {
        effects.insert(field.into(), Tag::Int(value));
        changed = true;
    }
    for field in EFFECT_COLOURS {
        let key = JavaString::from(*field);
        if let Some(tag @ (Tag::String(_) | Tag::List(_))) = effects.get(&key)
            && let Some(v) = colour(tag)
        {
            effects.insert(key, Tag::Int(v));
            changed = true;
        }
    }
    changed
}

/// A boolean attribute of `data` (plain or behind `override`), else its default.
fn flag(data: &Tag, name: &str, default: bool) -> bool {
    match attribute_value(data, name) {
        Some(Tag::Byte(v)) => *v != 0,
        _ => default,
    }
}

/// A dimension type as a release before 1.21.11 reads it: the six fields 1.21.11 moved into attributes,
/// back from those attributes as its data fixer moved them (`ultrawarm` = `water_evaporates`, `natural` =
/// `nether_portal_spawns_piglin`, `piglin_safe` = not `piglins_zombify`, `has_raids` = `can_start_raid`,
/// `bed_works` = a bed rule that doesn't destroy the bed, `respawn_anchor_works`), each attribute's 26.3
/// default where it is not set; `effects` from the sky box, and `fixed_time` for a fixed-time dimension.
/// 1.21.6 to 1.21.10 also read `cloud_height` (an int, no clouds without it) where 26.3 has the attribute
/// `visual/cloud_height` (192.33 in its overworld), rounded.
/// Whether anything changed (nothing where the entry already names them).
fn old_dimension_type(version: ServerVersion, data: &mut Tag) -> bool {
    let bed_works = match attribute_value(data, "gameplay/bed_rule") {
        Some(rule) => !matches!(rule.get("destroy_on_use"), Some(Tag::Byte(v)) if *v != 0),
        None => true,
    };
    let ultrawarm = flag(data, "gameplay/water_evaporates", false);
    let fields = [
        ("ultrawarm", ultrawarm),
        (
            "natural",
            flag(data, "gameplay/nether_portal_spawns_piglin", false),
        ),
        ("piglin_safe", !flag(data, "gameplay/piglins_zombify", true)),
        ("has_raids", flag(data, "gameplay/can_start_raid", true)),
        ("bed_works", bed_works),
        (
            "respawn_anchor_works",
            flag(data, "gameplay/respawn_anchor_works", false),
        ),
    ];
    let skybox = string(data.get("skybox"));
    let nether = skybox.as_deref() == Some("none")
        || string(data.get("cardinal_light")).as_deref() == Some("nether");
    let effects = match skybox.as_deref() {
        Some("end") => "minecraft:the_end",
        _ if nether => "minecraft:the_nether",
        _ => "minecraft:overworld",
    };
    let fixed = matches!(data.get("has_fixed_time"), Some(Tag::Byte(v)) if *v != 0);
    let cloud_height = if !version.at_most(ServerVersion::V1_21_5) {
        match attribute_value(data, "visual/cloud_height") {
            Some(Tag::Float(bits)) => Some(f32::from_bits(*bits) as f64),
            Some(Tag::Double(bits)) => Some(f64::from_bits(*bits)),
            Some(Tag::Int(v)) => Some(*v as f64),
            _ => None,
        }
    } else {
        None
    };
    let Tag::Compound(root) = data else {
        return false;
    };
    let mut changed = false;
    for (field, value) in fields {
        let key = JavaString::from(field);
        if let std::collections::btree_map::Entry::Vacant(slot) = root.entry(key) {
            slot.insert(Tag::Byte(value as i8));
            changed = true;
        }
    }
    if !root.contains_key(&JavaString::from("effects")) {
        root.insert("effects".into(), Tag::String(effects.into()));
        changed = true;
    }
    if let Some(height) = cloud_height
        && !root.contains_key(&JavaString::from("cloud_height"))
    {
        root.insert("cloud_height".into(), Tag::Int(height.round() as i32));
        changed = true;
    }
    if fixed && !root.contains_key(&JavaString::from("fixed_time")) {
        root.insert(
            "fixed_time".into(),
            Tag::Long(if nether { 18000 } else { 6000 }),
        );
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::configuration::{RegistryData, RegistryEntry};

    fn s(v: &str) -> Tag {
        Tag::String(v.into())
    }

    fn particles(id: &str) -> Tag {
        Tag::List(vec![Tag::compound([(
            "particle",
            Tag::compound([("type", s(id))]),
        )])])
    }

    fn payload(registry: &str, entries: Vec<(&str, Option<Tag>)>) -> Vec<u8> {
        let mut w = Writer::new();
        RegistryData::write(
            &RegistryData {
                registry: registry.into(),
                entries: entries
                    .into_iter()
                    .map(|(id, data)| RegistryEntry {
                        id: id.into(),
                        data,
                    })
                    .collect(),
            },
            &mut w,
        );
        w.data
    }

    fn read(bytes: &[u8]) -> RegistryData {
        RegistryData::read(&mut Reader::new(bytes)).unwrap()
    }

    /// A data pack biome as 26.3 writes it: an appended particle list, a 26.3-only attribute with 26.3's
    /// `overlay`, one 26.1 added, and a plain colour.
    fn autumn() -> Tag {
        Tag::compound([
            ("has_precipitation", Tag::Byte(1)),
            (
                "attributes",
                Tag::compound([
                    (
                        "minecraft:visual/ambient_particles",
                        Tag::compound([
                            ("argument", particles("minecraft:cherry_leaves")),
                            ("modifier", s("append")),
                        ]),
                    ),
                    (
                        "minecraft:gameplay/natural_mob_spawns",
                        Tag::compound([
                            (
                                "argument",
                                Tag::compound([("spawn_costs", Tag::Compound(Compound::new()))]),
                            ),
                            ("modifier", s("overlay")),
                        ]),
                    ),
                    ("minecraft:visual/block_light_tint", s("#ffd0a0")),
                    ("minecraft:visual/sky_color", s("#78a7ff")),
                    (
                        "minecraft:visual/fog_color",
                        Tag::compound([("argument", s("#c0d8ff")), ("modifier", s("override"))]),
                    ),
                ]),
            ),
        ])
    }

    fn attributes(r: &RegistryData, entry: usize) -> Compound {
        match r.entries[entry].data.as_ref().unwrap().get("attributes") {
            Some(Tag::Compound(m)) => m.clone(),
            other => panic!("attributes: {other:?}"),
        }
    }

    fn key(name: &str) -> JavaString {
        name.into()
    }

    #[test]
    fn a_26_2_client_gets_an_appended_list_as_its_plain_value_and_no_26_3_attribute() {
        let bytes = payload(
            "minecraft:worldgen/biome",
            vec![
                ("minecraft:plains", None),
                ("aether:autumn", Some(autumn())),
            ],
        );
        let out = read(
            &registry_data(ServerVersion::V26_2, &bytes)
                .unwrap()
                .unwrap(),
        );
        assert_eq!(out.entries.len(), 2);
        assert_eq!(
            out.entries[0].data, None,
            "a vanilla entry stays without data"
        );
        let a = attributes(&out, 1);
        assert_eq!(
            a.get(&key("minecraft:visual/ambient_particles")),
            Some(&particles("minecraft:cherry_leaves"))
        );
        assert!(!a.contains_key(&key("minecraft:gameplay/natural_mob_spawns")));
        assert_eq!(
            a.get(&key("minecraft:visual/block_light_tint")),
            Some(&s("#ffd0a0"))
        );
        assert_eq!(
            a.get(&key("minecraft:visual/sky_color")),
            Some(&s("#78a7ff"))
        );
        assert_eq!(
            a.get(&key("minecraft:visual/fog_color")),
            Some(&Tag::compound([
                ("argument", s("#c0d8ff")),
                ("modifier", s("override"))
            ])),
            "a modifier 26.2 has stays"
        );
        assert_eq!(
            out.entries[1]
                .data
                .as_ref()
                .unwrap()
                .get("has_precipitation"),
            Some(&Tag::Byte(1))
        );
        // 26.1 reads the same attributes and modifiers as 26.2.
        assert_eq!(
            registry_data(ServerVersion::V26_1, &bytes).unwrap(),
            registry_data(ServerVersion::V26_2, &bytes).unwrap()
        );
    }

    #[test]
    fn a_1_21_11_client_also_loses_the_attributes_26_1_added() {
        let bytes = payload(
            "minecraft:worldgen/biome",
            vec![("aether:autumn", Some(autumn()))],
        );
        let out = read(
            &registry_data(ServerVersion::V1_21_11, &bytes)
                .unwrap()
                .unwrap(),
        );
        let a = attributes(&out, 0);
        assert!(!a.contains_key(&key("minecraft:visual/block_light_tint")));
        assert!(a.contains_key(&key("minecraft:visual/ambient_particles")));
        assert!(a.contains_key(&key("minecraft:visual/sky_color")));
    }

    #[test]
    fn the_pinned_version_gets_the_payload_as_it_is_and_older_releases_keep_their_attributes_out() {
        let bytes = payload(
            "minecraft:worldgen/biome",
            vec![("aether:autumn", Some(autumn()))],
        );
        assert_eq!(registry_data(ServerVersion::Current, &bytes).unwrap(), None);
        // Before 1.21.11 the attributes are skipped by the client and left as they are; only effects change.
        let out = read(
            &registry_data(ServerVersion::V1_21_10, &bytes)
                .unwrap()
                .unwrap(),
        );
        let data = out.entries[0].data.as_ref().unwrap();
        assert_eq!(data.get("attributes"), autumn().get("attributes"));
        assert_eq!(
            data.get("effects").and_then(|e| e.get("fog_color")),
            Some(&Tag::Int(0xc0d8ff))
        );
        assert_eq!(
            data.get("effects").and_then(|e| e.get("sky_color")),
            Some(&Tag::Int(0x78a7ff))
        );
    }

    #[test]
    fn a_readable_entry_or_another_registry_is_left_as_it_is() {
        let plain = Tag::compound([(
            "attributes",
            Tag::compound([
                ("minecraft:visual/sky_color", s("#78a7ff")),
                // A plain compound value is no modifier entry.
                (
                    "minecraft:audio/background_music",
                    Tag::compound([(
                        "default",
                        Tag::compound([("sound", s("minecraft:music.game"))]),
                    )]),
                ),
            ]),
        )]);
        let bytes = payload(
            "minecraft:worldgen/biome",
            vec![("aether:plain", Some(plain))],
        );
        assert_eq!(registry_data(ServerVersion::V26_2, &bytes).unwrap(), None);
        let other = payload("minecraft:damage_type", vec![("aether:x", Some(autumn()))]);
        assert_eq!(registry_data(ServerVersion::V26_2, &other).unwrap(), None);
    }

    #[test]
    fn dimension_types_and_unnamespaced_keys_are_rewritten_too() {
        let dim = Tag::compound([(
            "attributes",
            Tag::compound([
                ("gameplay/straw_bed_rule", s("x")),
                ("visual/sky_color", s("#000000")),
            ]),
        )]);
        let bytes = payload(
            "minecraft:dimension_type",
            vec![("aether:aether", Some(dim))],
        );
        let out = read(
            &registry_data(ServerVersion::V26_2, &bytes)
                .unwrap()
                .unwrap(),
        );
        let a = attributes(&out, 0);
        assert_eq!(a.len(), 1);
        assert!(a.contains_key(&key("visual/sky_color")));
    }

    #[test]
    fn a_timeline_track_loses_append_and_a_track_26_2_lacks_goes() {
        let keyframes = Tag::List(vec![Tag::compound([
            ("ticks", Tag::Int(0)),
            ("value", particles("minecraft:snowflake")),
        ])]);
        let timeline = Tag::compound([
            ("period_ticks", Tag::Int(24000)),
            (
                "tracks",
                Tag::compound([
                    (
                        "minecraft:visual/ambient_particles",
                        Tag::compound([
                            ("keyframes", keyframes.clone()),
                            ("modifier", s("append")),
                        ]),
                    ),
                    (
                        "minecraft:gameplay/natural_mob_spawns",
                        Tag::compound([("keyframes", keyframes.clone())]),
                    ),
                    (
                        "minecraft:audio/firefly_bush_sounds",
                        Tag::compound([("keyframes", keyframes.clone()), ("modifier", s("or"))]),
                    ),
                ]),
            ),
        ]);
        let bytes = payload(
            "minecraft:timeline",
            vec![("aether:seasons", Some(timeline))],
        );
        let out = read(
            &registry_data(ServerVersion::V26_2, &bytes)
                .unwrap()
                .unwrap(),
        );
        let tracks = match out.entries[0].data.as_ref().unwrap().get("tracks") {
            Some(Tag::Compound(m)) => m.clone(),
            other => panic!("tracks: {other:?}"),
        };
        assert_eq!(tracks.len(), 2);
        assert_eq!(
            tracks.get(&key("minecraft:visual/ambient_particles")),
            Some(&Tag::compound([("keyframes", keyframes.clone())]))
        );
        assert_eq!(
            tracks.get(&key("minecraft:audio/firefly_bush_sounds")),
            Some(&Tag::compound([
                ("keyframes", keyframes),
                ("modifier", s("or"))
            ]))
        );
    }

    #[test]
    fn a_1_21_10_client_gets_the_biome_colours_its_effects_need_as_numbers() {
        let bytes = payload(
            "minecraft:worldgen/biome",
            vec![("aether:autumn", Some(old_autumn()))],
        );
        let out = read(
            &registry_data(ServerVersion::V1_21_10, &bytes)
                .unwrap()
                .unwrap(),
        );
        let data = out.entries[0].data.as_ref().unwrap();
        let effects = data.get("effects").unwrap();
        assert_eq!(
            effects.get("fog_color"),
            Some(&Tag::Int(0xd2f0ff)),
            "from an override"
        );
        assert_eq!(
            effects.get("sky_color"),
            Some(&Tag::Int(0x8fd8ff)),
            "from a plain value"
        );
        assert_eq!(
            effects.get("water_fog_color"),
            Some(&Tag::Int(0x050533)),
            "the default"
        );
        assert_eq!(effects.get("water_color"), Some(&Tag::Int(0x52d2ff)));
        assert_eq!(
            effects.get("foliage_color"),
            Some(&Tag::Int(0xf4c82a)),
            "alpha dropped"
        );
        assert!(
            data.get("attributes").is_some(),
            "an older client skips them"
        );
        // The same for the oldest release with known packs; a biome that has them all stays as it is.
        assert_eq!(
            registry_data(ServerVersion::V1_20_6, &bytes).unwrap(),
            registry_data(ServerVersion::V1_21_10, &bytes).unwrap()
        );
        let again = payload(
            "minecraft:worldgen/biome",
            vec![("aether:autumn", Some(data.clone()))],
        );
        assert_eq!(
            registry_data(ServerVersion::V1_21_10, &again).unwrap(),
            None
        );
        let dim = payload(
            "minecraft:dimension_type",
            vec![("aether:aether", Some(old_autumn()))],
        );
        // A dimension type gets its old fields, not a biome's effects.
        let dim = read(
            &registry_data(ServerVersion::V1_21_10, &dim)
                .unwrap()
                .unwrap(),
        );
        let dim = dim.entries[0].data.as_ref().unwrap();
        assert_eq!(dim.get("ultrawarm"), Some(&Tag::Byte(0)));
        assert_eq!(dim.get("effects").and_then(|e| e.get("fog_color")), None);
    }

    fn old_autumn() -> Tag {
        Tag::compound([
            (
                "attributes",
                Tag::compound([
                    (
                        "minecraft:visual/fog_color",
                        Tag::compound([("argument", s("#d2f0ff")), ("modifier", s("override"))]),
                    ),
                    ("minecraft:visual/sky_color", s("#8fd8ff")),
                ]),
            ),
            (
                "effects",
                Tag::compound([
                    ("water_color", s("#52d2ff")),
                    ("foliage_color", s("#80f4c82a")),
                ]),
            ),
        ])
    }

    #[test]
    fn a_1_21_10_client_gets_a_26_3_dimension_type_with_the_fields_it_needs() {
        let tall = Tag::compound([
            ("min_y", Tag::Int(-64)),
            ("height", Tag::Int(2096)),
            ("has_skylight", Tag::Byte(1)),
            ("skybox", s("overworld")),
            (
                "attributes",
                Tag::compound([
                    (
                        "minecraft:gameplay/nether_portal_spawns_piglin",
                        Tag::Byte(1),
                    ),
                    ("minecraft:gameplay/respawn_anchor_works", Tag::Byte(0)),
                    (
                        "minecraft:gameplay/bed_rule",
                        Tag::compound([
                            ("can_sleep", s("when_dark")),
                            ("can_set_spawn", s("always")),
                        ]),
                    ),
                ]),
            ),
        ]);
        let nether = Tag::compound([
            ("has_fixed_time", Tag::Byte(1)),
            ("skybox", s("none")),
            ("cardinal_light", s("nether")),
            (
                "attributes",
                Tag::compound([
                    ("minecraft:gameplay/water_evaporates", Tag::Byte(1)),
                    ("minecraft:gameplay/piglins_zombify", Tag::Byte(0)),
                    ("minecraft:gameplay/can_start_raid", Tag::Byte(0)),
                    ("minecraft:gameplay/respawn_anchor_works", Tag::Byte(1)),
                    (
                        "minecraft:gameplay/bed_rule",
                        Tag::compound([
                            ("can_sleep", s("never")),
                            ("destroy_on_use", Tag::Byte(1)),
                        ]),
                    ),
                ]),
            ),
        ]);
        let bytes = payload(
            "minecraft:dimension_type",
            vec![
                ("minecraft:overworld", Some(tall)),
                ("aether:hot", Some(nether)),
                ("minecraft:the_end", None),
            ],
        );
        let out = read(
            &registry_data(ServerVersion::V1_21_10, &bytes)
                .unwrap()
                .unwrap(),
        );
        let get = |i: usize, k: &str| out.entries[i].data.as_ref().unwrap().get(k).cloned();
        let b = |v: bool| Some(Tag::Byte(v as i8));
        // The overworld's values of 1.21.10, its height kept.
        assert_eq!(get(0, "ultrawarm"), b(false));
        assert_eq!(get(0, "natural"), b(true));
        assert_eq!(get(0, "piglin_safe"), b(false));
        assert_eq!(get(0, "has_raids"), b(true));
        assert_eq!(get(0, "bed_works"), b(true));
        assert_eq!(get(0, "respawn_anchor_works"), b(false));
        assert_eq!(get(0, "effects"), Some(s("minecraft:overworld")));
        assert_eq!(get(0, "fixed_time"), None);
        assert_eq!(get(0, "height"), Some(Tag::Int(2096)));
        // The nether's.
        assert_eq!(get(1, "ultrawarm"), b(true));
        assert_eq!(get(1, "natural"), b(false));
        assert_eq!(get(1, "piglin_safe"), b(true));
        assert_eq!(get(1, "has_raids"), b(false));
        assert_eq!(get(1, "bed_works"), b(false));
        assert_eq!(get(1, "respawn_anchor_works"), b(true));
        assert_eq!(get(1, "effects"), Some(s("minecraft:the_nether")));
        assert_eq!(get(1, "fixed_time"), Some(Tag::Long(18000)));
        assert_eq!(out.entries[2].data, None);
        // 1.21.11 reads the 26.3 shape (attributes) and is not given the old fields.
        let newer = registry_data(ServerVersion::V1_21_11, &bytes).unwrap();
        assert!(newer.is_none_or(|p| {
            read(&p).entries[0]
                .data
                .as_ref()
                .unwrap()
                .get("ultrawarm")
                .is_none()
        }));
    }

    /// 1.21.6 to 1.21.10's `DimensionType` reads `cloud_height` (an optional int, `Optional<Integer>` of
    /// `Codec.intRange` in `enn` of 1.21.10; vanilla's overworld.json has 192 there from 1.21.6, 1.21.5 has no
    /// such field). 26.3 carries it as `visual/cloud_height` (192.33); without it the client draws no clouds.
    #[test]
    fn a_1_21_6_to_1_21_10_client_gets_the_cloud_height_of_a_data_pack_overworld() {
        let tall = |cloud: Option<Tag>| {
            let mut attributes = vec![(
                "minecraft:gameplay/nether_portal_spawns_piglin",
                Tag::Byte(1),
            )];
            if let Some(cloud) = cloud {
                attributes.push(("minecraft:visual/cloud_height", cloud));
            }
            Tag::compound([
                ("min_y", Tag::Int(-64)),
                ("height", Tag::Int(2096)),
                ("skybox", s("overworld")),
                ("attributes", Tag::compound(attributes)),
            ])
        };
        let cloud = |version: ServerVersion, value: Option<Tag>| {
            let bytes = payload(
                "minecraft:dimension_type",
                vec![("minecraft:overworld", Some(tall(value)))],
            );
            let out = read(&registry_data(version, &bytes).unwrap().unwrap());
            out.entries[0]
                .data
                .as_ref()
                .unwrap()
                .get("cloud_height")
                .cloned()
        };
        let default = Some(Tag::Float(192.33_f32.to_bits()));
        for version in [
            ServerVersion::V1_21_10,
            ServerVersion::V1_21_8,
            ServerVersion::V1_21_6,
        ] {
            // 26.3's default 192.33 rounds to vanilla's 192.
            assert_eq!(cloud(version, default.clone()), Some(Tag::Int(192)));
            assert_eq!(
                cloud(version, Some(Tag::Double(300.6_f64.to_bits()))),
                Some(Tag::Int(301))
            );
            // No attribute: no clouds, as the nether and the end.
            assert_eq!(cloud(version, None), None);
        }
        // 1.21.5 and older have no such field.
        for version in [ServerVersion::V1_21_5, ServerVersion::V1_21_4] {
            assert_eq!(cloud(version, default.clone()), None);
        }
    }

    #[test]
    fn a_colour_as_three_ints_becomes_a_number() {
        assert_eq!(
            colour(&Tag::List(vec![Tag::Int(1), Tag::Int(0), Tag::Int(0)])),
            Some(0xff0000)
        );
    }

    #[test]
    fn a_dimension_type_keeping_ultrawarm_gets_its_other_old_fields() {
        let mut dim = Tag::compound([("ultrawarm", Tag::Byte(1))]);
        assert!(old_dimension_type(ServerVersion::V1_21_10, &mut dim));
        assert_eq!(dim.get("ultrawarm"), Some(&Tag::Byte(1)));
        assert_eq!(dim.get("natural"), Some(&Tag::Byte(0)));
        assert_eq!(dim.get("has_raids"), Some(&Tag::Byte(1)));
        assert_eq!(dim.get("effects"), Some(&s("minecraft:overworld")));
    }

    /// 1.21.10's `DimensionType` reads `fixed_time` as a long; 26.3 has no such number, so a value the payload
    /// still carries (a data pack written for 1.21.10) is the dimension's own and goes through as it is.
    #[test]
    fn a_legacy_fixed_time_of_a_custom_dimension_is_kept_exactly() {
        for (has_fixed_time, time) in [(Some(1), Tag::Long(1000)), (None, Tag::Int(13_000))] {
            let mut dim = Tag::compound([("skybox", s("none")), ("fixed_time", time.clone())]);
            if let (Some(v), Tag::Compound(root)) = (has_fixed_time, &mut dim) {
                root.insert("has_fixed_time".into(), Tag::Byte(v));
            }
            old_dimension_type(ServerVersion::V1_21_10, &mut dim);
            assert_eq!(dim.get("fixed_time"), Some(&time));
        }
    }

    #[test]
    fn a_colour_as_three_floats_becomes_a_number() {
        let f = |v: f32| Tag::Float(v.to_bits());
        assert_eq!(
            colour(&Tag::List(vec![f(1.0), f(0.5), f(0.0)])),
            // Vanilla: floor(0.5F * 255.0F) = floor(127.5) = 127 = 0x7f.
            Some(0xff7f00)
        );
        let biome = Tag::compound([
            (
                "attributes",
                Tag::compound([(
                    "minecraft:visual/sky_color",
                    Tag::List(vec![f(0.0), f(0.0), f(1.0)]),
                )]),
            ),
            (
                "effects",
                Tag::compound([("water_color", Tag::List(vec![f(0.0), f(1.0), f(0.0)]))]),
            ),
        ]);
        let bytes = payload("minecraft:worldgen/biome", vec![("aether:x", Some(biome))]);
        let out = read(
            &registry_data(ServerVersion::V1_21_10, &bytes)
                .unwrap()
                .unwrap(),
        );
        let effects = out.entries[0]
            .data
            .as_ref()
            .unwrap()
            .get("effects")
            .unwrap()
            .clone();
        assert_eq!(effects.get("water_color"), Some(&Tag::Int(0x00ff00)));
        assert_eq!(effects.get("sky_color"), Some(&Tag::Int(0x0000ff)));
    }
}
