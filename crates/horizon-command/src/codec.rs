//! ResourceOrIdArgument and the data-fixer-upper decoding of inline values
//! commands accept (loot predicates, item modifiers, slot sources, context
//! providers, dialogs), reproducing the codec error messages vanilla reports.
mod number;
mod slot_sources;

use super::args::{Registries, is_id_char, parse_identifier, slot_ranges};
use super::{CmdResult, CommandError, Reader};
use horizon_core::nbt::{Compound, JavaString, Tag};

pub fn snbt(t: &Tag) -> String {
    horizon_client_core::snbt::to_snbt(t)
}
pub fn not_map(t: &Tag) -> String {
    format!("Not a map: {}", snbt(t))
}
pub fn not_list(t: &Tag) -> String {
    format!("Not a list: {}", snbt(t))
}
pub fn no_key(key: &str, t: &Tag) -> String {
    format!("No key {key} in MapLike[{}]", snbt(t))
}
pub fn either(a: String, b: String) -> String {
    format!("Failed to parse either. First: {a}; Second: {b}")
}
pub fn get<'t>(map: &'t Compound, key: &str) -> Option<&'t Tag> {
    map.get(&JavaString::from(key))
}
pub fn is_number(t: &Tag) -> bool {
    matches!(
        t,
        Tag::Byte(_) | Tag::Short(_) | Tag::Int(_) | Tag::Long(_) | Tag::Float(_) | Tag::Double(_)
    )
}
pub fn as_string(t: &Tag) -> Option<String> {
    match t {
        Tag::String(s) => Some(s.to_string_lossy()),
        _ => None,
    }
}

/// KeyDispatchCodec over a type registry: the map, its `type` and the
/// type's own fields (`fields` checks them).
fn dispatch(
    t: &Tag,
    reg: &Registries,
    type_registry: &str,
    fields: &dyn Fn(&str, &Compound, &Tag) -> Result<(), String>,
) -> Result<(), String> {
    let (id, map) = dispatched_type(t, reg, type_registry)?;
    fields(&id, map, t)
}
fn dispatched_type<'t>(
    t: &'t Tag,
    reg: &Registries,
    type_registry: &str,
) -> Result<(String, &'t Compound), String> {
    let Tag::Compound(map) = t else {
        return Err(not_map(t));
    };
    let Some(ty) = get(map, "type") else {
        return Err(no_key("type", t));
    };
    let Some(name) = as_string(ty) else {
        return Err("Not a string".into());
    };
    let Some(id) = parse_identifier(&name) else {
        return Err(format!("Not a valid resource location: {name}"));
    };
    let known = reg.ids(type_registry);
    if !known.is_empty() && !known.contains(&id) {
        return Err(format!(
            "Unknown registry key in ResourceKey[minecraft:root / {type_registry}]: {id}"
        ));
    }
    Ok((id, map))
}
/// Required fields, reported in vanilla's order when missing.
fn require(map: &Compound, t: &Tag, keys: &[&str]) -> Result<(), String> {
    let missing: Vec<String> = keys
        .iter()
        .filter(|k| get(map, k).is_none())
        .map(|k| no_key(k, t))
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(missing.join("; "))
    }
}
/// A holder list codec: a single element, a `#tag`, or a list.
fn element_or_list(t: &Tag, element: &dyn Fn(&Tag) -> Result<(), String>) -> Result<(), String> {
    let first = match element(t) {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    let tag_ref = match as_string(t) {
        Some(s) if s.starts_with('#') => return Ok(()),
        Some(_) => "Not a tag id".to_owned(),
        None => "Not a string".to_owned(),
    };
    let list = match t {
        Tag::List(items) => {
            let errors: Vec<String> = items.iter().filter_map(|i| element(i).err()).collect();
            if errors.is_empty() {
                return Ok(());
            }
            errors.join("; ")
        }
        _ => not_list(t),
    };
    let last = element(t).err().unwrap_or_default();
    Err(either(first, either(tag_ref, either(list, last))))
}

/// CompositeLootItemCondition.createCodec / InvertedLootItemCondition:
/// required inline combinator children must decode before command execution.
fn predicate_fields(id: &str, map: &Compound, t: &Tag, reg: &Registries) -> Result<(), String> {
    match id.trim_start_matches("minecraft:") {
        "all_of" | "any_of" => {
            require(map, t, &["terms"])?;
            let terms = get(map, "terms").expect("required field");
            let Tag::List(terms) = terms else {
                return Err(not_list(terms));
            };
            for term in terms {
                decode("minecraft:predicate", term, reg)?;
            }
            Ok(())
        }
        "inverted" => {
            require(map, t, &["term"])?;
            decode(
                "minecraft:predicate",
                get(map, "term").expect("required field"),
                reg,
            )
        }
        "random_chance" => number::operand(get(map, "chance"), false, reg),
        "int_value_check" | "float_value_check" => {
            let int = id == "minecraft:int_value_check";
            number::operand(get(map, "value"), int, reg)?;
            number::range(get(map, "test"), int, reg)
        }
        // Other predicate families retain their existing codec/evaluator paths.
        _ => Ok(()),
    }
}

/// `Feature.DIRECT_CODEC`: validates the feature `type` against
/// `minecraft:worldgen/feature_type` and checks required configuration keys
/// with DataFixerUpper error formatting. The type's fields sit beside `type`
/// in the same map (there is no `config` wrapper), so a missing one names
/// the whole map.
fn check_feature(tag: &Tag, reg: &Registries) -> Result<(), String> {
    const KNOWN_FEATURE_TYPES: &[&str] = &[
        "minecraft:no_op",
        "minecraft:tree",
        "minecraft:fallen_tree",
        "minecraft:flower",
        "minecraft:no_bonemeal_flower",
        "minecraft:random_patch",
        "minecraft:block_pile",
        "minecraft:spring_feature",
        "minecraft:chorus_plant",
        "minecraft:replace_single_block",
        "minecraft:void_start_platform",
        "minecraft:desert_well",
        "minecraft:fossil",
        "minecraft:huge_red_mushroom",
        "minecraft:huge_brown_mushroom",
        "minecraft:huge_fungus",
        "minecraft:ice_spike",
        "minecraft:glowstone_blob",
        "minecraft:freeze_top_layer",
        "minecraft:vines",
        "minecraft:block_column",
        "minecraft:vegetation_patch",
        "minecraft:waterlogged_vegetation_patch",
        "minecraft:root_system",
        "minecraft:multiface_growth",
        "minecraft:underwater_magma",
        "minecraft:monster_room",
        "minecraft:blue_ice",
        "minecraft:iceberg",
        "minecraft:forest_rock",
        "minecraft:disk",
        "minecraft:lake",
        "minecraft:ore",
        "minecraft:scattered_ore",
        "minecraft:end_platform",
        "minecraft:end_spike",
        "minecraft:end_island",
        "minecraft:end_gateway",
        "minecraft:seagrass",
        "minecraft:kelp",
        "minecraft:coral_tree",
        "minecraft:coral_mushroom",
        "minecraft:coral_claw",
        "minecraft:sea_pickle",
        "minecraft:simple_block",
        "minecraft:bamboo",
        "minecraft:geode",
        "minecraft:dripstone_cluster",
        "minecraft:large_dripstone",
        "minecraft:pointed_dripstone",
        "minecraft:sculk_patch",
        "minecraft:twisting_vines",
        "minecraft:weeping_vines",
        "minecraft:nether_forest_vegetation",
        "minecraft:basalt_columns",
        "minecraft:delta_feature",
        "minecraft:netherrack_replace_blobs",
        "minecraft:fill_layer",
        "minecraft:bonus_chest",
        "minecraft:basalt_pillar",
        "minecraft:random_selector",
        "minecraft:simple_random_selector",
        "minecraft:random_boolean_selector",
    ];
    let Tag::Compound(c) = tag else {
        return Err(not_map(tag));
    };
    let Some(ty) = get(c, "type") else {
        return Err(no_key("type", tag));
    };
    let Some(name) = as_string(ty) else {
        return Err("Not a string".into());
    };
    let Some(full) = parse_identifier(&name) else {
        return Err(format!("Not a valid resource location: {name}"));
    };
    let known_ids = reg.ids("minecraft:worldgen/feature_type");
    let known = if !known_ids.is_empty() {
        known_ids.contains(&full)
    } else {
        KNOWN_FEATURE_TYPES.contains(&full.as_str())
    };
    if !known {
        return Err(format!(
            "Unknown registry key in ResourceKey[minecraft:root / minecraft:worldgen/feature_type]: {full}"
        ));
    }
    if full == "minecraft:simple_block" && get(c, "to_place").is_none() {
        return Err(no_key("to_place", tag));
    }
    Ok(())
}

fn dfu_feature_error(tag: &Tag, msg: &str) -> String {
    if let Some(field) = msg.strip_prefix("invalid world generation field: ") {
        if field == "basic feature type"
            && let Some(Tag::String(s)) = tag.get("type")
        {
            let raw = s.to_string_lossy();
            let full = if raw.contains(':') {
                raw
            } else {
                format!("minecraft:{raw}")
            };
            return format!(
                "Unknown registry key in ResourceKey[minecraft:root / minecraft:worldgen/feature_type]: {full}"
            );
        }
        if matches!(tag, Tag::Compound(c) if get(c, field).is_none()) {
            return no_key(field, tag);
        }
    }
    msg.to_owned()
}

/// Decode an inline value of a ResourceOrIdArgument registry.
pub fn decode(registry: &str, t: &Tag, reg: &Registries) -> Result<(), String> {
    match registry {
        "minecraft:context_int_provider" => number::decode(t, true, reg),
        "minecraft:context_float_provider" => number::decode(t, false, reg),
        "minecraft:predicate" => {
            dispatch(t, reg, "minecraft:loot_condition_type", &|id, map, t| {
                predicate_fields(id, map, t, reg)
            })
        }
        "minecraft:item_modifier" => {
            element_or_list(t, &|x| {
                dispatch(x, reg, "minecraft:loot_function_type", &|_, _, _| Ok(()))
            })?;
            validate_modifier_patches(t, reg, true)
        }
        "minecraft:slot_source" => slot_sources::decode(t, reg),
        // Dialog types: CommonDialogData's title, then each type's own.
        "minecraft:dialog" => dispatch(t, reg, "minecraft:dialog_type", &|id, map, t| {
            let own: &[&str] = match id {
                "minecraft:confirmation" => &["yes", "no"],
                "minecraft:multi_action" => &["actions"],
                "minecraft:dialog_list" => &["dialogs"],
                _ => &[],
            };
            let keys: Vec<&str> = std::iter::once("title")
                .chain(own.iter().copied())
                .collect();
            require(map, t, &keys)
        }),
        // The ConfiguredFeature codec, where the source has the live features.
        "minecraft:worldgen/feature" => {
            check_feature(t, reg)?;
            if let Some(codec) = &reg.inline_feature {
                return codec.check(t).map_err(|msg| dfu_feature_error(t, &msg));
            }
            Ok(())
        }
        "minecraft:loot_table" => match t {
            Tag::Compound(_) => loot_table_references(t, reg),
            _ => Err(not_map(t)),
        },
        _ => Ok(()),
    }
}

/// Check inline fields before the modifier can change any slots,
/// including when it is part of a sequence.
fn validate_modifier_patches(tag: &Tag, reg: &Registries, outer: bool) -> Result<(), String> {
    if let Tag::List(list) = tag {
        return list
            .iter()
            .try_for_each(|child| validate_modifier_patches(child, reg, false));
    }
    let ty = tag.get("type").and_then(as_string);
    // A missing or non-map field has no partial result in the typed
    // codec, so the outer DIRECT_CODEC tries its inline sequence
    // alternatives too. A map's invalid entry or a nested sequence
    // child has a partial result and retains its own error.
    let field_error = |error: String| {
        if outer {
            either(
                error.clone(),
                either("Not a string".into(), either(not_list(tag), error)),
            )
        } else {
            error
        }
    };
    match ty
        .as_deref()
        .map(|id| id.strip_prefix("minecraft:").unwrap_or(id))
    {
        Some("set_count") => number::operand(tag.get("count"), true, reg).map_err(field_error)?,
        Some("set_damage") => {
            number::operand(tag.get("damage"), false, reg).map_err(field_error)?
        }
        Some("limit_count") => number::range(tag.get("limit"), true, reg).map_err(field_error)?,
        Some("enchanted_count_increase") => {
            number::operand(tag.get("count"), false, reg).map_err(field_error)?
        }
        Some("enchant_with_levels") => {
            number::operand(tag.get("levels"), true, reg).map_err(field_error)?
        }
        Some("set_ominous_bottle_amplifier") => {
            number::operand(tag.get("amplifier"), true, reg).map_err(field_error)?
        }
        Some("set_random_dyes") => {
            number::operand(tag.get("number_of_dyes"), true, reg).map_err(field_error)?
        }
        Some("set_components") => {
            // `SetComponentsFunction`'s patch field is the dispatched
            // component-map codec, which reads a map.
            match tag.get("components") {
                Some(Tag::Compound(patch)) => {
                    horizon_items::item_data::component_values::validate_modifier_patch(
                        patch, reg,
                    )?;
                }
                Some(other) => return Err(field_error(not_map(other))),
                // `SetComponentsFunction`'s patch field is required.
                None => return Err(field_error(no_key("components", tag))),
            }
        }
        Some("sequence") => {
            if let Some(functions @ Tag::List(_)) = tag.get("functions") {
                validate_modifier_patches(functions, reg, false)?;
            }
        }
        Some("filtered") => {
            for child in ["on_pass", "on_fail"]
                .into_iter()
                .filter_map(|key| tag.get(key))
            {
                validate_modifier_patches(child, reg, false)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// A partial check of `LootTable.DIRECT_CODEC`: only the holders of its
/// `minecraft:loot_table` entries, in the codec's own structure: `pools`,
/// each pool's `entries`, a composite entry's `children` (alternatives, group,
/// sequence), and a `NestedLootTable`'s `value`. Every other field, entry type
/// and codec error is not checked here and stays accepted.
fn loot_table_references(t: &Tag, reg: &Registries) -> Result<(), String> {
    let Tag::Compound(map) = t else {
        return Ok(());
    };
    let Some(Tag::List(pools)) = get(map, "pools") else {
        return Ok(());
    };
    for pool in pools {
        let Tag::Compound(pool) = pool else {
            continue;
        };
        if let Some(Tag::List(entries)) = get(pool, "entries") {
            for entry in entries {
                loot_entry_references(entry, reg)?;
            }
        }
    }
    Ok(())
}
/// `LootPoolEntries.CODEC`, dispatched on the entry's `type`.
fn loot_entry_references(t: &Tag, reg: &Registries) -> Result<(), String> {
    let Tag::Compound(map) = t else {
        return Ok(());
    };
    let Some(ty) = get(map, "type")
        .and_then(as_string)
        .and_then(|name| parse_identifier(&name))
    else {
        return Ok(());
    };
    match ty.as_str() {
        "minecraft:alternatives" | "minecraft:group" | "minecraft:sequence" => {
            if let Some(Tag::List(children)) = get(map, "children") {
                for child in children {
                    loot_entry_references(child, reg)?;
                }
            }
            Ok(())
        }
        "minecraft:loot_table" => match get(map, "value") {
            Some(value) => loot_table_holder_set(value, reg),
            None => Ok(()),
        },
        _ => Ok(()),
    }
}
/// `Identifier.read`'s error: `Not a valid resource location: {raw}`
/// followed by the `IdentifierException` naming the side that failed (the
/// namespace, as written or as `minecraft` when it is empty or absent, is
/// checked before the path; an empty path is valid).
fn identifier_read_error(raw: &str) -> String {
    let (ns, path) = match raw.split_once(':') {
        Some(("", path)) => ("minecraft", path),
        Some((ns, path)) => (ns, path),
        None => ("minecraft", raw),
    };
    let ns_ok = ns != ".."
        && ns.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
        });
    if !ns_ok {
        return format!(
            "Not a valid resource location: {raw} Non [a-z0-9_.-] character in namespace of identifier: {ns}:{path}"
        );
    }
    format!(
        "Not a valid resource location: {raw} Non [a-z0-9/._-] character in path of location: {ns}:{path}"
    )
}
/// `HolderSetCodec`: either a `TagKey.hashedCodec` or `compactListCodec`,
/// itself either a list or one `RegistryFileCodec` holder: an identifier the
/// registry holds, or an inline table.
fn loot_table_holder_set(t: &Tag, reg: &Registries) -> Result<(), String> {
    match t {
        Tag::String(_) => {
            let name = as_string(t).unwrap_or_default();
            if let Some(tag) = name.strip_prefix('#') {
                // `TagKey.hashedCodec` reads the tag name with
                // `Identifier.read`; a name that is not an identifier
                // fails the first half of the either, whose second half
                // is a list or one inline table. A readable name the
                // loot-table registry does not hold as a tag fails with
                // `Missing tag` (no either: measured on vanilla 26.3 by
                // tools/test_inline_loot_reference_parity.py).
                if parse_identifier(tag).is_none() {
                    let first = identifier_read_error(tag);
                    return Err(either(first, either(not_list(t), not_map(t))));
                }
                let id = parse_identifier(tag).unwrap();
                if reg.tags("minecraft:loot_table").contains(&id) {
                    return Ok(());
                }
                return Err(format!("Missing tag: '{id}' in 'minecraft:loot_table'"));
            }
            // A string that is not an identifier would decode inline: not checked here.
            let Some(id) = parse_identifier(&name) else {
                return Ok(());
            };
            let known = reg.ids("minecraft:loot_table");
            if known.is_empty() || known.contains(&id) {
                return Ok(());
            }
            Err(either(
                "Not a tag id".into(),
                either(
                    not_list(t),
                    format!("Failed to get element {id} from registry minecraft:loot_table"),
                ),
            ))
        }
        // The inline holder's error is the partial result both eithers keep.
        Tag::Compound(_) => loot_table_references(t, reg),
        // A list of holders is not checked here.
        _ => Ok(()),
    }
}

/// Identifier.readNonEmpty (None when empty or invalid).
fn read_non_empty(reader: &mut Reader) -> Option<String> {
    let start = reader.cursor;
    while reader.can_read() && is_id_char(reader.peek()) {
        reader.skip();
    }
    let raw = &reader.string[start..reader.cursor];
    let id = if raw.is_empty() {
        None
    } else {
        parse_identifier(raw)
    };
    if id.is_none() {
        reader.cursor = start;
    }
    id
}

/// ResourceOrIdArgument.parse: a registry id (checked) or an inline SNBT
/// value decoded with the registry's codec. Returns the id, with its
/// namespace, or `None` for an inline value.
pub fn resource_or_id(
    reader: &mut Reader,
    reg: &Registries,
    registry: &str,
) -> CmdResult<Option<String>> {
    parse_resource_or_id(reader, Some((reg, registry)))
}

/// `ResourceOrIdArgument.parse` without an element lookup on the client.
pub(crate) fn resource_or_id_syntax(reader: &mut Reader) -> CmdResult<Option<String>> {
    parse_resource_or_id(reader, None)
}

fn parse_resource_or_id(
    reader: &mut Reader,
    lookup: Option<(&Registries, &str)>,
) -> CmdResult<Option<String>> {
    let start = reader.cursor;
    let mut r = reader.clone();
    r.skip_whitespace();
    if let Some(id) = read_non_empty(&mut r) {
        reader.cursor = r.cursor;
        if let Some((reg, registry)) = lookup
            && !reg.ids(registry).contains(&id)
        {
            return Err(CommandError::tr_at(
                "argument.resource_or_id.no_such_element",
                &[&id, &registry],
                reader,
            ));
        }
        return Ok(Some(id));
    }
    reader.cursor = start;
    let tag = super::snbt::parse_tag_argument(reader)?;
    let Some((reg, registry)) = lookup else {
        return Ok(None);
    };
    decode(registry, &tag, reg)
        .map(|()| None)
        .map_err(|m| CommandError::tr_at("argument.resource_or_id.failed_to_parse", &[&m], reader))
}

#[cfg(test)]
mod predicate_tests {
    use super::*;

    #[test]
    fn inline_set_components_decodes_typed_stack_size_in_range() {
        let reg = Registries::default();
        let decode_modifier = |text: &str| {
            let (tag, _) = horizon_core::nbt::parse_snbt(text).unwrap();
            decode("minecraft:item_modifier", &tag, &reg)
        };
        for size in ["1b", "16b", "99"] {
            assert!(
                decode_modifier(&format!(
                    r#"{{type:"set_components",components:{{max_stack_size:{size}}}}}"#
                ))
                .is_ok()
            );
        }
        for size in [0, 100] {
            let modifier = format!(
                r#"{{type:"minecraft:set_components",components:{{"minecraft:max_stack_size":{size}}}}}"#
            );
            assert_eq!(
                decode_modifier(&modifier),
                Err(format!(
                    r#"Value must be within range [1;99]: {size} missed input: {{"minecraft:max_stack_size":{size}}}"#
                ))
            );
            assert!(
                decode_modifier(&format!(
                    r#"{{type:"minecraft:sequence",functions:[{modifier}]}}"#
                ))
                .is_err()
            );
        }
    }

    #[test]
    fn inline_set_components_rejects_stack_size_outside_range_in_nested_patches() {
        let reg = Registries::default();
        let (tag, _) = horizon_core::nbt::parse_snbt(
            r#"{type:"set_components",components:{bundle_contents:[{id:"compass",components:{max_stack_size:100}}]}}"#,
        )
        .unwrap();
        assert_eq!(
            decode("minecraft:item_modifier", &tag, &reg),
            Err(concat!(
                "Value must be within range [1;99]: 100 missed input: {max_stack_size:100}",
                r#" missed input: {bundle_contents:[{components:{max_stack_size:100},id:"compass"}]}"#,
            ).into())
        );
        for size in [99, 100] {
            let modifier = r#"{
                type:"set_components",
                components:{container:[{slot:0,item:{id:"bundle",components:{bundle_contents:[
                    {id:"compass",components:{max_stack_size:SIZE}}
                ]}}}]}
            }"#
            .replace("SIZE", &size.to_string());
            let (tag, _) = horizon_core::nbt::parse_snbt(&modifier).unwrap();
            assert_eq!(
                decode("minecraft:item_modifier", &tag, &reg).is_ok(),
                size == 99
            );
        }
    }

    #[test]
    fn inline_set_components_rejects_transient_map_post_processing() {
        let reg = Registries::default();
        for patch in [
            r#"{map_post_processing:"lock"}"#,
            r#"{"!minecraft:map_post_processing":{}}"#,
        ] {
            let command = format!(r#"{{type:"set_components",components:{patch}}}"#);
            let (tag, _) = horizon_core::nbt::parse_snbt(&command).unwrap();
            let error = "'minecraft:map_post_processing' is not a persistent component";
            assert_eq!(
                decode("minecraft:item_modifier", &tag, &reg),
                Err(format!("{error}; {error} missed input: {patch}")),
            );
        }
    }

    #[test]
    fn inline_set_components_rejects_unknown_components_and_bad_shapes() {
        let reg = Registries::default();
        let decode_modifier = |text: &str| {
            let (tag, _) = horizon_core::nbt::parse_snbt(text).unwrap();
            decode("minecraft:item_modifier", &tag, &reg)
        };
        // `DataComponentPatch.PatchKey.CODEC` refuses an unregistered type,
        // set or removed, and the dispatched map reports the key twice.
        for patch in [
            r#"{"minecraft:map_color":255}"#,
            r#"{"!minecraft:map_color":{}}"#,
        ] {
            let modifier = format!(r#"{{type:"minecraft:set_components",components:{patch}}}"#);
            assert_eq!(
                decode_modifier(&modifier),
                Err(format!(
                    "No component with type: 'minecraft:map_color'; \
                     No component with type: 'minecraft:map_color' missed input: {patch}"
                )),
                "{patch}"
            );
        }
        // An unknown type inside a nested template's patch fails the same way.
        let modifier = r#"{type:"set_components",components:{bundle_contents:[{id:"compass",components:{"minecraft:map_color":1}}]}}"#;
        assert_eq!(
            decode_modifier(modifier),
            Err(concat!(
                "No component with type: 'minecraft:map_color'; ",
                r#"No component with type: 'minecraft:map_color' missed input: {"minecraft:map_color":1} "#,
                r#"missed input: {bundle_contents:[{components:{"minecraft:map_color":1},id:"compass"}]}"#,
            ).to_owned())
        );
        // `PotDecorations.CODEC` is a record: a list is not a map.
        let modifier = r#"{type:"minecraft:set_components",components:{"minecraft:pot_decorations":["minecraft:brick"]}}"#;
        assert_eq!(
            decode_modifier(modifier),
            Err(r#"Not a map: ["minecraft:brick"] missed input: {"minecraft:pot_decorations":["minecraft:brick"]}"#.into())
        );
        // `ItemContainerContents.Slot.CODEC` is a record codec: a scalar or
        // list slot is not a map, while a map slot still decodes.
        for (patch, rendered) in [
            (r#"{"minecraft:container":[5]}"#, "5"),
            (r#"{"minecraft:container":[[1]]}"#, "[1]"),
        ] {
            let modifier = format!(r#"{{type:"minecraft:set_components",components:{patch}}}"#);
            assert_eq!(
                decode_modifier(&modifier),
                Err(format!("Not a map: {rendered} missed input: {patch}")),
                "{patch}"
            );
        }
        assert!(
            decode_modifier(
                r#"{type:"minecraft:set_components",components:{"minecraft:container":[{slot:0,item:{id:"compass"}}]}}"#
            )
            .is_ok()
        );
        // `BundleContents.CODEC` is a list codec.
        let modifier =
            r#"{type:"minecraft:set_components",components:{"minecraft:bundle_contents":{}}}"#;
        assert_eq!(
            decode_modifier(modifier),
            Err(r#"Not a list: {} missed input: {"minecraft:bundle_contents":{}}"#.into())
        );
        // At the outer modifier, vanilla 26.4.1's DIRECT_CODEC exhausts
        // typed and inline sequence alternatives when the field shape fails.
        assert_eq!(
            decode_modifier(r#"{type:"minecraft:set_components"}"#),
            Err(concat!(
                r#"Failed to parse either. First: No key components in MapLike[{type:"minecraft:set_components"}]; "#,
                r#"Second: Failed to parse either. First: Not a string; Second: Failed to parse either. First: Not a list: {type:"minecraft:set_components"}; "#,
                r#"Second: No key components in MapLike[{type:"minecraft:set_components"}]"#,
            ).into())
        );
        for value in ["5", "[]"] {
            let modifier = format!(r#"{{type:"minecraft:set_components",components:{value}}}"#);
            assert_eq!(
                decode_modifier(&modifier),
                Err(format!(
                    "Failed to parse either. First: Not a map: {value}; \
                     Second: Failed to parse either. First: Not a string; \
                     Second: Failed to parse either. First: Not a list: {{components:{value},type:\"minecraft:set_components\"}}; \
                     Second: Not a map: {value}"
                )),
                "{modifier}"
            );
        }
        // A sequence's partial list result reports the child field failure
        // without retrying the outer alternatives. Valid and partial map
        // errors above keep their own codec diagnostics.
        for modifier in [
            r#"{type:"minecraft:sequence",functions:[{type:"minecraft:set_components"}]}"#,
            r#"[{type:"minecraft:set_components"}]"#,
        ] {
            assert_eq!(
                decode_modifier(modifier),
                Err(r#"No key components in MapLike[{type:"minecraft:set_components"}]"#.into()),
                "{modifier}"
            );
        }
        assert_eq!(
            decode_modifier(
                r#"{type:"minecraft:sequence",functions:[{type:"minecraft:set_components",components:5}]}"#
            ),
            Err("Not a map: 5".into())
        );
        assert!(decode_modifier(r#"{type:"minecraft:set_components",components:{}}"#).is_ok());
        // `Removed.CODEC` (a unit map codec) still requires a map value; the
        // map's contents are ignored.
        let modifier =
            r#"{type:"minecraft:set_components",components:{"!minecraft:custom_name":5}}"#;
        assert_eq!(
            decode_modifier(modifier),
            Err(r#"Not a map: 5 missed input: {"!minecraft:custom_name":5}"#.into())
        );
        assert!(
            decode_modifier(
                r#"{type:"minecraft:set_components",components:{"!minecraft:custom_name":{anything:1}}}"#
            )
            .is_ok()
        );
        // `ItemStackTemplate.CODEC` is either its record or a bare item id.
        for (value, rendered) in [(r#"5"#, "5"), (r#"[]"#, "[]")] {
            let modifier = format!(
                r#"{{type:"minecraft:set_components",components:{{"minecraft:use_remainder":{value}}}}}"#
            );
            assert_eq!(
                decode_modifier(&modifier),
                Err(format!(
                    "Failed to parse either. First: Not a map: {rendered}; Second: Not a string \
                     missed input: {{\"minecraft:use_remainder\":{rendered}}}"
                )),
                "{value}"
            );
        }
        // A valid patch still decodes.
        assert!(
            decode_modifier(
                r#"{type:"minecraft:set_components",components:{"minecraft:pot_decorations":{back:{id:"minecraft:brick"}},"minecraft:max_stack_size":16}}"#
            )
            .is_ok()
        );
    }

    #[test]
    fn inline_set_components_rejects_bad_item_templates_and_container_slots() {
        let reg = Registries {
            items: vec!["minecraft:compass".into(), "minecraft:stone".into()],
            ..Default::default()
        };
        let decode_modifier = |text: &str| {
            let (tag, _) = horizon_core::nbt::parse_snbt(text).unwrap();
            decode("minecraft:item_modifier", &tag, &reg)
        };
        // `ItemStackTemplate.CODEC`: the record needs a registered `id`; a
        // `count` outside [1;99] reports on its own, and a bad string id
        // joins the record's failure as the either's second branch.
        for (patch, error) in [
            (
                r#"{bundle_contents:[{}]}"#,
                "Failed to parse either. First: No key id in MapLike[{}]; Second: Not a string \
                 missed input: {bundle_contents:[{}]}",
            ),
            (
                r#"{bundle_contents:[{id:"minecraft:not_an_item"}]}"#,
                "Failed to parse either. First: Unknown registry key in \
                 ResourceKey[minecraft:root / minecraft:item]: minecraft:not_an_item; \
                 Second: Not a string missed input: \
                 {bundle_contents:[{id:\"minecraft:not_an_item\"}]}",
            ),
            (
                r#"{bundle_contents:[{id:"compass",count:0}]}"#,
                "Value must be within range [1;99]: 0 missed input: \
                 {bundle_contents:[{count:0,id:\"compass\"}]}",
            ),
            (
                r#"{bundle_contents:[{id:"minecraft:not_an_item",count:0}]}"#,
                "Failed to parse either. First: Value must be within range [1;99]: 0; \
                 Unknown registry key in ResourceKey[minecraft:root / minecraft:item]: \
                 minecraft:not_an_item; Second: Not a string missed input: \
                 {bundle_contents:[{count:0,id:\"minecraft:not_an_item\"}]}",
            ),
            (
                r#"{bundle_contents:["minecraft:not_an_item"]}"#,
                "Failed to parse either. First: Not a map: \"minecraft:not_an_item\"; \
                 Second: Unknown registry key in ResourceKey[minecraft:root / minecraft:item]: \
                 minecraft:not_an_item missed input: {bundle_contents:[\"minecraft:not_an_item\"]}",
            ),
        ] {
            let modifier = format!(r#"{{type:"set_components",components:{patch}}}"#);
            assert_eq!(decode_modifier(&modifier), Err(error.into()), "{patch}");
        }
        assert!(
            decode_modifier(
                r#"{type:"set_components",components:{bundle_contents:["compass",{id:"compass",count:2}]}}"#
            )
            .is_ok()
        );
        // `ItemContainerContents.Slot.CODEC` is a record: `slot` in [0;255]
        // and `item` are both required.
        for (patch, error) in [
            (
                r#"{"minecraft:container":[{item:{id:"compass"}}]}"#,
                "No key slot in MapLike[{item:{id:\"compass\"}}] missed input: \
                 {\"minecraft:container\":[{item:{id:\"compass\"}}]}",
            ),
            (
                r#"{"minecraft:container":[{slot:0}]}"#,
                "No key item in MapLike[{slot:0}] missed input: \
                 {\"minecraft:container\":[{slot:0}]}",
            ),
            (
                r#"{"minecraft:container":[{slot:999,item:{id:"compass"}}]}"#,
                "Value 999 outside of range [0:255] missed input: \
                 {\"minecraft:container\":[{item:{id:\"compass\"},slot:999}]}",
            ),
            (
                r#"{"minecraft:container":[{slot:-1,item:{id:"compass"}}]}"#,
                "Value -1 outside of range [0:255] missed input: \
                 {\"minecraft:container\":[{item:{id:\"compass\"},slot:-1}]}",
            ),
            (
                r#"{"minecraft:container":[{slot:256,item:{id:"compass"}}]}"#,
                "Value 256 outside of range [0:255] missed input: \
                 {\"minecraft:container\":[{item:{id:\"compass\"},slot:256}]}",
            ),
            (
                r#"{"minecraft:container":[{slot:"x",item:{id:"compass"}}]}"#,
                "Not a number missed input: \
                 {\"minecraft:container\":[{item:{id:\"compass\"},slot:\"x\"}]}",
            ),
        ] {
            let modifier = format!(r#"{{type:"minecraft:set_components",components:{patch}}}"#);
            assert_eq!(decode_modifier(&modifier), Err(error.into()), "{patch}");
        }
        // Both interval endpoints remain valid (vanilla 26.4.1).
        for slot in [0, 255] {
            let modifier = format!(
                r#"{{type:"minecraft:set_components",components:{{"minecraft:container":[{{slot:{slot},item:{{id:"compass"}}}}]}}}}"#
            );
            assert!(decode_modifier(&modifier).is_ok(), "{modifier}");
        }
    }

    #[test]
    fn inline_set_components_accepts_registered_and_empty_array_components() {
        // A type the runtime registry holds (a mod's `component_types`
        // registration lands in `persistent_components`) is registered even
        // though the static vanilla table lacks it; an unregistered one is not.
        let mut reg = Registries::default();
        reg.persistent_components.push("sample:charge".into());
        let decode_modifier = |text: &str| {
            let (tag, _) = horizon_core::nbt::parse_snbt(text).unwrap();
            decode("minecraft:item_modifier", &tag, &reg)
        };
        for patch in [
            r#"{"sample:charge":{enabled:true}}"#,
            r#"{"!sample:charge":{}}"#,
            r#"{"minecraft:bundle_contents":[{id:"compass",components:{"sample:charge":1}}]}"#,
        ] {
            let modifier = format!(r#"{{type:"minecraft:set_components",components:{patch}}}"#);
            assert_eq!(decode_modifier(&modifier), Ok(()), "{patch}");
        }
        assert!(
            decode_modifier(r#"{type:"minecraft:set_components",components:{"sample:missing":1}}"#)
                .is_err()
        );
        // NbtOps reads every CollectionTag as a list, so an empty primitive
        // array is an empty list for the list-valued components; a non-empty
        // one holds numbers and stays rejected.
        for component in [
            "minecraft:container",
            "minecraft:bundle_contents",
            "minecraft:charged_projectiles",
        ] {
            for empty in [
                Tag::ByteArray(vec![]),
                Tag::IntArray(vec![]),
                Tag::LongArray(vec![]),
            ] {
                let tag = Tag::compound([
                    ("type", Tag::String("minecraft:set_components".into())),
                    ("components", Tag::compound([(component, empty)])),
                ]);
                assert_eq!(
                    decode("minecraft:item_modifier", &tag, &reg),
                    Ok(()),
                    "{component}"
                );
            }
            let tag = Tag::compound([
                ("type", Tag::String("minecraft:set_components".into())),
                (
                    "components",
                    Tag::compound([(component, Tag::IntArray(vec![1]))]),
                ),
            ]);
            assert!(
                decode("minecraft:item_modifier", &tag, &reg).is_err(),
                "{component}"
            );
        }
    }

    #[test]
    fn inline_constant_combinators_require_decodable_children() {
        let reg = Registries::default();
        let decode_text = |text| {
            let (tag, _) = horizon_core::nbt::parse_snbt(text).unwrap();
            decode("minecraft:predicate", &tag, &reg)
        };
        assert!(decode_text(r#"{type:"minecraft:all_of",terms:[{type:"minecraft:inverted",term:{type:"minecraft:any_of",terms:[]}}]}"#).is_ok());
        assert_eq!(
            decode_text(r#"{type:"minecraft:all_of"}"#),
            Err(r#"No key terms in MapLike[{type:"minecraft:all_of"}]"#.into())
        );
        assert_eq!(
            decode_text(r#"{type:"minecraft:inverted"}"#),
            Err(r#"No key term in MapLike[{type:"minecraft:inverted"}]"#.into())
        );
        for bad in [
            r#"{type:"minecraft:all_of",terms:[{}]}"#,
            r#"{type:"minecraft:inverted",term:{}}"#,
        ] {
            assert_eq!(decode_text(bad), Err("No key type in MapLike[{}]".into()));
        }
    }
}

#[cfg(test)]
mod feature_tests {
    use super::*;

    #[test]
    fn a_missing_feature_field_names_the_whole_map() {
        // Feature.DIRECT_CODEC dispatches on `type` to the type's own map
        // codec; a `config` key is just another unread key.
        let reg = Registries::default();
        let decode_text = |text| {
            let (tag, _) = horizon_core::nbt::parse_snbt(text).unwrap();
            decode("minecraft:worldgen/feature", &tag, &reg)
        };
        assert_eq!(
            decode_text(r#"{type:"minecraft:simple_block"}"#),
            Err(r#"No key to_place in MapLike[{type:"minecraft:simple_block"}]"#.into())
        );
        assert_eq!(
            decode_text(r#"{type:"minecraft:simple_block",config:{}}"#),
            Err(r#"No key to_place in MapLike[{config:{},type:"minecraft:simple_block"}]"#.into())
        );
        assert_eq!(
            decode_text(
                r#"{type:"minecraft:simple_block",config:{to_place:{type:"minecraft:simple_state_provider",state:{Name:"minecraft:stone"}}}}"#
            ),
            Err(
                r#"No key to_place in MapLike[{config:{to_place:{state:{Name:"minecraft:stone"},type:"minecraft:simple_state_provider"}},type:"minecraft:simple_block"}]"#
                    .into()
            )
        );
        assert!(
            decode_text(r#"{type:"minecraft:simple_block",to_place:{id:"minecraft:stone"}}"#)
                .is_ok()
        );
    }
}

#[cfg(test)]
mod contents_component_tests {
    use super::*;

    #[test]
    fn only_component_collections_are_admitted_for_contents_sources() {
        let reg = Registries::default();
        for component in [
            "container",
            "bundle_contents",
            "charged_projectiles",
            "damage",
        ] {
            let raw = Tag::compound([
                ("type", Tag::String("contents".into())),
                ("component", Tag::String(component.into())),
                (
                    "slot_source",
                    Tag::compound([
                        ("type", Tag::String("slot_range".into())),
                        ("slots", Tag::String("container.0".into())),
                    ]),
                ),
            ]);
            let result = decode("minecraft:slot_source", &raw, &reg);
            if component == "damage" {
                // Exact outer codec error independently captured from Java.
                assert_eq!(result, Err(r#"Failed to parse either. First: No items in component; Second: Failed to parse either. First: Not a string; Second: Failed to parse either. First: Not a list: {component:"damage",slot_source:{slots:"container.0",type:"slot_range"},type:"contents"}; Second: No items in component"#.into()));
            } else {
                assert_eq!(result, Ok(()));
            }
        }
    }
}

#[cfg(test)]
mod slot_range_tests {
    use super::*;

    #[test]
    fn inline_range_names_use_the_global_slot_registry() {
        let reg = Registries::default();
        for name in ["container.0", "container.53", "container.*", "hotbar.8"] {
            let input = format!(r#"{{type:"minecraft:slot_range",slots:"{name}"}}"#);
            let mut reader = Reader::new(&input);
            assert!(
                resource_or_id(&mut reader, &reg, "minecraft:slot_source").is_ok(),
                "{name}"
            );
            assert_eq!(reader.cursor, input.len());
        }
        for name in ["container.54", "container.99"] {
            let input = format!(r#"{{type:"minecraft:slot_range",slots:"{name}"}}"#);
            let mut reader = Reader::new(&input);
            assert!(
                resource_or_id(&mut reader, &reg, "minecraft:slot_source").is_err(),
                "{name} crossed argument parsing"
            );
            let (raw, _) = horizon_core::nbt::parse_snbt(&input).unwrap();
            let message = format!("Unknown element name: {name}");
            assert_eq!(
                decode("minecraft:slot_source", &raw, &reg),
                Err(either(
                    message.clone(),
                    either("Not a string".into(), either(not_list(&raw), message))
                ))
            );
        }
    }
}
