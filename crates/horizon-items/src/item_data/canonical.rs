use super::*;

/// Keep the tag type produced by a vanilla scalar float codec.
pub(super) fn canonical_float_tag(tag: &mut Tag) {
    if !matches!(tag, Tag::Float(_))
        && let Some(number) = horizon_world::datafix::dynamic::as_number(tag)
    {
        *tag = Tag::Float(number.float_value().to_bits());
    }
}

/// Canonicalize only the numeric fields owned by these persistent codecs.
/// Other fields, including custom data, stay as supplied.
pub(super) fn canonical_nested_number_tags(id: &str, value: &mut Tag) {
    fn float_field(value: &mut Tag, key: &str) {
        if let Some(tag) = value.get_mut(key) {
            canonical_float_tag(tag);
        }
    }

    match id {
        "minecraft:food" => float_field(value, "saturation"),
        "minecraft:use_cooldown" => float_field(value, "seconds"),
        "minecraft:tool" => {
            float_field(value, "default_mining_speed");
            if let Some(Tag::List(rules)) = value.get_mut("rules") {
                for rule in rules {
                    float_field(rule, "speed");
                }
            }
        }
        "minecraft:attribute_modifiers" => {
            if let Some(modifiers) = attribute_modifier_entries(value) {
                for modifier in modifiers {
                    if let Some(tag) = modifier.get_mut("amount")
                        && !matches!(tag, Tag::Double(_))
                        && let Some(number) = horizon_world::datafix::dynamic::as_number(tag)
                    {
                        *tag = Tag::Double(number.double_value().to_bits());
                    }
                }
            }
        }
        "minecraft:potion_contents" => {
            if let Some(Tag::List(effects)) = value.get_mut("custom_effects") {
                for effect in effects {
                    canonical_effect_amplifier(effect);
                }
            }
        }
        _ => {}
    }
}

fn attribute_modifier_entries(value: &mut Tag) -> Option<&mut [Tag]> {
    let list = match value {
        Tag::Compound(_) => value.get_mut("modifiers")?,
        Tag::List(_) => value,
        _ => return None,
    };
    match list {
        Tag::List(entries) => Some(entries),
        _ => None,
    }
}

/// The effect codec interprets the signed byte as an unsigned level (0..=255).
/// Leave malformed or out-of-range values alone rather than inventing a level.
fn canonical_effect_amplifier(effect: &mut Tag) {
    if let Some(tag) = effect.get_mut("amplifier")
        && !matches!(tag, Tag::Byte(_))
        && let Some(level) = int(tag).and_then(|n| u8::try_from(n).ok())
    {
        *tag = Tag::Byte(level as i8);
    }
}

/// Where each component's value holds ids: field paths through compounds and lists, "" for the
/// value itself, `*` for every field and `@` for the field names.
fn id_paths(component: &str) -> &'static [&'static str] {
    match component {
        "minecraft:break_sound" => &["", "sound_id"],
        "minecraft:block_transformer"
        | "minecraft:cat/sound_variant"
        | "minecraft:cat/variant"
        | "minecraft:chicken/sound_variant"
        | "minecraft:chicken/variant"
        | "minecraft:cow/sound_variant"
        | "minecraft:cow/variant"
        | "minecraft:damage_type"
        | "minecraft:frog/variant"
        | "minecraft:instrument"
        | "minecraft:item_model"
        | "minecraft:jukebox_playable"
        | "minecraft:note_block_sound"
        | "minecraft:painting/variant"
        | "minecraft:pig/sound_variant"
        | "minecraft:pig/variant"
        | "minecraft:provides_banner_patterns"
        | "minecraft:provides_pottery_pattern"
        | "minecraft:provides_trim_material"
        | "minecraft:recipes"
        | "minecraft:tooltip_style"
        | "minecraft:villager/variant"
        | "minecraft:wolf/sound_variant"
        | "minecraft:wolf/variant"
        | "minecraft:zombie_nautilus/variant" => &[""],
        "minecraft:attribute_modifiers" => &["type", "id"],
        "minecraft:bees" => &["entity_data.id"],
        "minecraft:block_entity_data"
        | "minecraft:entity_data"
        | "minecraft:sulfur_cube_content"
        | "minecraft:use_remainder" => &["id"],
        "minecraft:blocks_attacks" => &[
            "block_sound",
            "block_sound.sound_id",
            "bypassed_by",
            "damage_reductions.type",
            "disabled_sound",
            "disabled_sound.sound_id",
        ],
        "minecraft:can_break" | "minecraft:can_place_on" => &["blocks"],
        "minecraft:consumable" => &["on_consume_effects.type", "sound", "sound.sound_id"],
        "minecraft:container_loot" => &["loot_table"],
        "minecraft:damage_resistant" => &["types"],
        "minecraft:death_protection" => &["death_effects.type"],
        "minecraft:debug_stick_state" => &["@"],
        "minecraft:dispense_behavior" => &["", "type"],
        "minecraft:equippable" => &[
            "allowed_entities",
            "asset_id",
            "camera_overlay",
            "equip_sound",
            "equip_sound.sound_id",
            "shearing_sound",
            "shearing_sound.sound_id",
        ],
        "minecraft:kinetic_weapon" | "minecraft:piercing_weapon" => {
            &["hit_sound", "hit_sound.sound_id", "sound", "sound.sound_id"]
        }
        "minecraft:lock" | "minecraft:repairable" => &["items"],
        "minecraft:lodestone_tracker" => &["target.dimension"],
        "minecraft:map_decorations" => &["*.type"],
        "minecraft:mob_visibility" => &["targeting_entity_types"],
        "minecraft:potion_contents" => &[
            "custom_effects.hidden_effect.id",
            "custom_effects.id",
            "potion",
        ],
        "minecraft:profile" => &["cape", "elytra", "texture"],
        "minecraft:tool" => &["rules.blocks"],
        "minecraft:tooltip_display" => &["hidden_components"],
        "minecraft:use_cooldown" => &["cooldown_group"],
        _ => &[],
    }
}

/// `Identifier.parse`: an id without a namespace, or with an empty one, is `minecraft`'s. A `#` tag
/// reference keeps its `#`, and an empty name stays as it is.
fn name_ids(tag: &mut Tag, path: &str) {
    match tag {
        Tag::List(items) => items.iter_mut().for_each(|item| name_ids(item, path)),
        Tag::String(id) if path.is_empty() => {
            let text = id.to_string_lossy();
            let (prefix, rest) = match text.strip_prefix('#') {
                Some(rest) => ("#", rest),
                None => ("", text.as_str()),
            };
            let named = horizon_world::datafix::dynamic::namespaced(rest);
            if !rest.is_empty() && named != rest {
                *id = format!("{prefix}{named}").as_str().into();
            }
        }
        Tag::Compound(fields) if !path.is_empty() => {
            let (field, rest) = path.split_once('.').unwrap_or((path, ""));
            if field == "@" {
                *fields = std::mem::take(fields)
                    .into_iter()
                    .map(|(name, value)| {
                        let id =
                            horizon_world::datafix::dynamic::namespaced(&name.to_string_lossy());
                        (id.as_str().into(), value)
                    })
                    .collect();
            } else if field == "*" {
                fields.values_mut().for_each(|value| name_ids(value, rest));
            } else if let Some(value) = fields.get_mut(&JavaString::from(field)) {
                name_ids(value, rest);
            }
        }
        _ => {}
    }
}

/// `value` of `component` with every id in it written in full, as its codec decodes them.
pub(super) fn with_full_ids(component: &str, value: &Tag) -> Tag {
    let mut value = value.clone();
    for path in id_paths(component) {
        name_ids(&mut value, path);
    }
    match component {
        "minecraft:consumable" => name_consume_effect_ids(&mut value, "on_consume_effects"),
        "minecraft:death_protection" => name_consume_effect_ids(&mut value, "death_effects"),
        "minecraft:sulfur_cube_content" | "minecraft:use_remainder" => {
            name_nested_ids(&mut value, "components", with_full_ids);
        }
        "minecraft:can_break" | "minecraft:can_place_on" | "minecraft:lock" => {
            let predicates = match &mut value {
                Tag::List(list) => list.as_mut_slice(),
                one => std::slice::from_mut(one),
            };
            for predicate in predicates {
                name_nested_ids(predicate, "components", with_full_ids);
                name_nested_ids(predicate, "predicates", predicate_with_full_ids);
            }
        }
        _ => {}
    }
    value
}

/// Names the component ids in `field` in full, and with `value_ids` the ids in their values. A
/// removal keeps its `!`.
fn name_nested_ids(tag: &mut Tag, field: &str, value_ids: fn(&str, &Tag) -> Tag) {
    let Some(Tag::Compound(components)) = tag.get_mut(field) else {
        return;
    };
    *components = std::mem::take(components)
        .into_iter()
        .map(|(key, value)| {
            let key = key.to_string_lossy();
            let (prefix, id) = match key.strip_prefix('!') {
                Some(id) => ("!", id),
                None => ("", key.as_str()),
            };
            let id = horizon_world::datafix::dynamic::namespaced(id);
            let value = value_ids(&id, &value);
            (format!("{prefix}{id}").as_str().into(), value)
        })
        .collect();
}

/// `value` of the component predicate `id` with the ids it tests written in full.
fn predicate_with_full_ids(id: &str, value: &Tag) -> Tag {
    let paths: &[&str] = match id {
        "minecraft:attribute_modifiers" => &[
            "modifiers.contains.attribute",
            "modifiers.contains.id",
            "modifiers.count.test.attribute",
            "modifiers.count.test.id",
        ],
        "minecraft:enchantments" | "minecraft:stored_enchantments" => &["enchantments"],
        "minecraft:jukebox_playable" => &["song"],
        "minecraft:potion_contents" => &["effects.contains.@", "effects.count.test.@", "potions"],
        "minecraft:villager/variant" => &[""],
        "minecraft:trim" => &["material", "pattern"],
        _ => &[],
    };
    let mut value = value.clone();
    for path in paths {
        name_ids(&mut value, path);
    }
    value
}

/// The ids a consume effect holds depend on its type. A mod's own type keeps its data as it is.
fn name_consume_effect_ids(value: &mut Tag, field: &str) {
    let Some(Tag::List(effects)) = value.get_mut(field) else {
        return;
    };
    for effect in effects {
        let Tag::Compound(fields) = &*effect else {
            continue;
        };
        let paths: &[&str] = match consume_effect_kind(fields).as_deref() {
            Some("minecraft:apply_effects") => &["effects.hidden_effect.id", "effects.id"],
            Some("minecraft:remove_effects") => &["effects"],
            Some("minecraft:play_sound") => &["sound", "sound.sound_id"],
            _ => &[],
        };
        for path in paths {
            name_ids(effect, path);
        }
    }
}

/// A preserved component as its codec decodes it: full ids, typed numbers and no defaults.
/// This is not registry validation.
pub(super) fn canonical_other_component(id: &str, tag: &Tag) -> Tag {
    let mut value = with_full_ids(id, tag);
    canonical_nested_number_tags(id, &mut value);
    // Codec defaults are elided on encode: an empty `death_effects` list
    // and an attribute modifier's default `slot:"any"`.
    match id {
        "minecraft:minimum_attack_charge" | "minecraft:potion_duration_scale" => {
            canonical_float_tag(&mut value);
        }
        "minecraft:death_protection" => {
            if let Tag::Compound(fields) = &mut value
                && matches!(fields.get(&JavaString::from("death_effects")), Some(Tag::List(effects)) if effects.is_empty())
            {
                fields.remove(&JavaString::from("death_effects"));
            }
        }
        "minecraft:attribute_modifiers" => {
            // Both the compound form and the retained bare-list form elide it.
            if let Some(modifiers) = attribute_modifier_entries(&mut value) {
                for modifier in modifiers.iter_mut() {
                    if let Some(Tag::String(slot)) = modifier.get("slot")
                        && slot.to_string_lossy() == "any"
                        && let Tag::Compound(entry) = modifier
                    {
                        entry.remove(&JavaString::from("slot"));
                    }
                }
            }
        }
        _ => {}
    }
    value
}

/// A component value as its persistent codec writes it: numbers take the
/// codec's tag type (a `Codec.FLOAT` field is a float tag however it was
/// spelled, a `Codec.BOOL` a byte), fields equal to the codec's default are
/// omitted, and a holder set of one is the bare reference, not a list.
/// Anything the codec would not read as a number or boolean is left alone:
/// this only normalizes values a stack already carries, never validates.
fn canon_num_f64(tag: &Tag) -> Option<f64> {
    Some(match tag {
        Tag::Byte(v) => f64::from(*v),
        Tag::Short(v) => f64::from(*v),
        Tag::Int(v) => f64::from(*v),
        Tag::Long(v) => *v as f64,
        Tag::Float(v) => f64::from(f32::from_bits(*v)),
        Tag::Double(v) => f64::from_bits(*v),
        _ => return None,
    })
}
fn canon_num_i64(tag: &Tag) -> Option<i64> {
    Some(match tag {
        Tag::Byte(v) => i64::from(*v),
        Tag::Short(v) => i64::from(*v),
        Tag::Int(v) => i64::from(*v),
        Tag::Long(v) => *v,
        Tag::Float(v) => f32::from_bits(*v) as i64,
        Tag::Double(v) => f64::from_bits(*v) as i64,
        _ => return None,
    })
}
fn float_field(map: &mut horizon_core::nbt::Compound, name: &str, default: Option<f32>) {
    let Some(value) = map.get(&JavaString::from(name)).cloned() else {
        return;
    };
    let Some(f) = crate::properties::component_float(&value) else {
        return;
    };
    if default.is_some_and(|d| f.to_bits() == d.to_bits()) {
        map.remove(&JavaString::from(name));
    } else {
        map.insert(JavaString::from(name), Tag::Float(f.to_bits()));
    }
}
fn int_field(map: &mut horizon_core::nbt::Compound, name: &str, default: Option<i64>) {
    let Some(value) = map.get(&JavaString::from(name)).cloned() else {
        return;
    };
    let Some(v) = crate::properties::component_int(&value) else {
        return;
    };
    if default.is_some_and(|d| i64::from(v) == d) {
        map.remove(&JavaString::from(name));
    } else {
        map.insert(JavaString::from(name), Tag::Int(v));
    }
}
fn long_field(map: &mut horizon_core::nbt::Compound, name: &str, default: Option<i64>) {
    let Some(value) = map.get(&JavaString::from(name)).cloned() else {
        return;
    };
    let Some(v) = canon_num_i64(&value) else {
        return;
    };
    if default.is_some_and(|d| v == d) {
        map.remove(&JavaString::from(name));
    } else {
        map.insert(JavaString::from(name), Tag::Long(v));
    }
}
fn bool_field(map: &mut horizon_core::nbt::Compound, name: &str, default: Option<bool>) {
    let Some(value) = map.get(&JavaString::from(name)).cloned() else {
        return;
    };
    let Some(b) = component_bool(&value) else {
        return;
    };
    if default == Some(b) {
        map.remove(&JavaString::from(name));
    } else {
        map.insert(JavaString::from(name), Tag::Byte(i8::from(b)));
    }
}
/// Component sound overrides save as optional holders, with a namespaced reference.
fn sound_field(map: &mut horizon_core::nbt::Compound, name: &str) {
    let Some(Tag::String(id)) = map.get_mut(&JavaString::from(name)) else {
        return;
    };
    let named = horizon_world::datafix::dynamic::namespaced(&id.to_string_lossy());
    *id = named.as_str().into();
}
/// `HolderSetCodec`: a tag reference or a single reference is the bare
/// string; several references are the list.
fn canon_holder_set(value: &Tag) -> Tag {
    match value {
        Tag::List(items) if items.len() == 1 => canon_holder_set(&items[0]),
        Tag::String(id) => {
            let text = id.to_string_lossy();
            // A tag reference namespaces the id after the '#', as
            // `TagKey.hashedCodec` writes it ("#planks" saves as
            // "#minecraft:planks").
            let (prefix, rest) = match text.strip_prefix('#') {
                Some(rest) => ("#", rest),
                None => ("", text.as_str()),
            };
            let named = horizon_world::datafix::dynamic::namespaced(rest);
            Tag::String(format!("{prefix}{named}").as_str().into())
        }
        Tag::List(items) => Tag::List(items.iter().map(canon_holder_set).collect()),
        _ => value.clone(),
    }
}
fn holder_field(map: &mut horizon_core::nbt::Compound, name: &str) {
    let Some(value) = map.get(&JavaString::from(name)).cloned() else {
        return;
    };
    map.insert(JavaString::from(name), canon_holder_set(&value));
}
fn name_field(map: &mut horizon_core::nbt::Compound, name: &str) {
    if let Some(Tag::String(id)) = map.get_mut(&JavaString::from(name)) {
        let named = horizon_world::datafix::dynamic::namespaced(&id.to_string_lossy());
        *id = named.as_str().into();
    }
}
/// `MobEffectInstance.Details`: amplifier is an unsigned byte defaulting to
/// 0, duration an int defaulting to 0, ambient false, show_particles true;
/// show_icon always saves (it follows show_particles when unset).
pub(super) fn canon_mob_effect(value: &Tag) -> Tag {
    let Tag::Compound(map) = value else {
        return value.clone();
    };
    let mut map = map.clone();
    name_field(&mut map, "id");
    if let Some(v) = map
        .get(&JavaString::from("amplifier"))
        .cloned()
        .and_then(|amp| crate::properties::component_int(&amp))
        .filter(|v| (0..=255).contains(v))
    {
        if v == 0 {
            map.remove(&JavaString::from("amplifier"));
        } else {
            map.insert(JavaString::from("amplifier"), Tag::Byte((v as u8) as i8));
        }
    }
    int_field(&mut map, "duration", Some(0));
    bool_field(&mut map, "ambient", Some(false));
    bool_field(&mut map, "show_particles", Some(true));
    let shown = map
        .get(&JavaString::from("show_icon"))
        .and_then(component_bool)
        .or_else(|| {
            map.get(&JavaString::from("show_particles"))
                .and_then(component_bool)
        })
        .unwrap_or(true);
    map.insert(JavaString::from("show_icon"), Tag::Byte(i8::from(shown)));
    if let Some(hidden) = map.get(&JavaString::from("hidden_effect")).cloned() {
        let hidden = canon_mob_effect(&hidden);
        map.insert(JavaString::from("hidden_effect"), hidden);
    }
    Tag::Compound(map)
}
/// A consume effect's kind as `parse_consume_effect` resolves it: a bare
/// name or an empty namespace is `minecraft:`'s own.
pub(super) fn consume_effect_kind(map: &horizon_core::nbt::Compound) -> Option<String> {
    let kind = map.get(&JavaString::from("type"))?;
    let Tag::String(kind) = kind else {
        return None;
    };
    let kind = kind.to_string_lossy();
    Some(match kind.split_once(':') {
        Some(("", path)) => format!("minecraft:{path}"),
        Some(_) => kind,
        None => format!("minecraft:{kind}"),
    })
}
/// A `ConsumeEffect`: dispatch on its kind before touching fields. Applied
/// effects are mob effect instances with a probability defaulting to 1;
/// removed ones are a holder set of effect ids. Every other kind, vanilla
/// or a mod's own, is an opaque payload and saves unchanged.
fn canon_consume_effect(value: &Tag) -> Tag {
    let Tag::Compound(map) = value else {
        return value.clone();
    };
    let mut map = map.clone();
    match consume_effect_kind(&map).as_deref() {
        Some("minecraft:apply_effects") => {
            if let Some(Tag::List(items)) = map.get(&JavaString::from("effects")).cloned() {
                let effects = Tag::List(
                    items
                        .iter()
                        .map(|effect| {
                            if matches!(effect, Tag::Compound(_)) {
                                canon_mob_effect(effect)
                            } else {
                                effect.clone()
                            }
                        })
                        .collect(),
                );
                map.insert(JavaString::from("effects"), effects);
            }
            float_field(&mut map, "probability", Some(1.0));
        }
        Some("minecraft:remove_effects") => {
            if let Some(effects) = map.get(&JavaString::from("effects")).cloned() {
                let effects = canon_holder_set(&effects);
                map.insert(JavaString::from("effects"), effects);
            }
        }
        Some("minecraft:play_sound") => {
            name_field(&mut map, "sound");
        }
        _ => {}
    }
    Tag::Compound(map)
}
fn canon_consume_effects(map: &mut horizon_core::nbt::Compound, name: &str) {
    if let Some(Tag::List(effects)) = map.get_mut(&JavaString::from(name)) {
        for effect in effects.iter_mut() {
            *effect = canon_consume_effect(effect);
        }
    }
}
/// An `ItemStackTemplate`: a count of one is the default and saves nothing,
/// and its components save as a patch does.
fn canon_template(value: &Tag) -> Tag {
    let Tag::Compound(map) = value else {
        return value.clone();
    };
    let mut map = map.clone();
    if let Some(count) = map.get(&JavaString::from("count")).cloned()
        && crate::properties::component_int(&count) == Some(1)
    {
        map.remove(&JavaString::from("count"));
    }
    name_field(&mut map, "id");
    if let Some(Tag::Compound(components)) = map.get(&JavaString::from("components")).cloned() {
        // `ItemStackTemplate`'s components default to the empty patch,
        // which saves nothing.
        match canonical_saved_components(components) {
            Tag::Compound(patch) if patch.is_empty() => {
                map.remove(&JavaString::from("components"));
            }
            saved => {
                map.insert(JavaString::from("components"), saved);
            }
        }
    }
    Tag::Compound(map)
}
fn canon_list(map: &mut horizon_core::nbt::Compound, name: &str, f: fn(&Tag) -> Tag) {
    if let Some(Tag::List(items)) = map.get_mut(&JavaString::from(name)) {
        items.iter_mut().for_each(|item| *item = f(item));
    }
}
/// One component value in the form its persistent codec writes. Unknown
/// components and non-compound spellings pass through unchanged.
pub fn canonical_component_value(key: &str, value: &Tag) -> Tag {
    use horizon_core::nbt::Compound;
    let named;
    let value = if id_paths(key).is_empty() {
        value
    } else {
        named = with_full_ids(key, value);
        &named
    };
    match key {
        "minecraft:minimum_attack_charge" | "minecraft:potion_duration_scale" => {
            crate::properties::component_float(value)
                .map_or_else(|| value.clone(), |f| Tag::Float(f.to_bits()))
        }
        "minecraft:ominous_bottle_amplifier" => {
            crate::properties::component_int(value)
                .map_or_else(|| value.clone(), Tag::Int)
        }
        "minecraft:enchantment_glint_override" => component_bool(value)
            .map_or_else(|| value.clone(), |b| Tag::Byte(i8::from(b))),
        "minecraft:attribute_modifiers" => match value {
            // `AttributeModifier`'s amount is a double; the slot defaults to `any`.
            Tag::List(entries) => Tag::List(
                entries
                    .iter()
                    .map(|entry| {
                        let Tag::Compound(map) = entry else {
                            return entry.clone();
                        };
                        let mut map = map.clone();
                        name_field(&mut map, "type");
                        name_field(&mut map, "id");
                        if let Some(amount) = map.get(&JavaString::from("amount")).cloned()
                            && let Some(amount) = canon_num_f64(&amount)
                        {
                            map.insert(
                                JavaString::from("amount"),
                                Tag::Double(amount.to_bits()),
                            );
                        }
                        if matches!(map.get(&JavaString::from("slot")), Some(Tag::String(slot)) if slot.to_string_lossy() == "any") {
                            map.remove(&JavaString::from("slot"));
                        }
                        Tag::Compound(map)
                    })
                    .collect(),
            ),
            _ => value.clone(),
        },
        "minecraft:use_remainder" => canon_template(value),
        "minecraft:suspicious_stew_effects" => match value {
            Tag::List(entries) => Tag::List(
                entries
                    .iter()
                    .map(|entry| {
                        let Tag::Compound(map) = entry else {
                            return entry.clone();
                        };
                        let mut map = map.clone();
                        name_field(&mut map, "id");
                        int_field(&mut map, "duration", Some(160));
                        Tag::Compound(map)
                    })
                    .collect(),
            ),
            _ => value.clone(),
        },
        _ => {
            let Tag::Compound(map) = value else {
                return value.clone();
            };
            let mut map: Compound = map.clone();
            match key {
                "minecraft:weapon" => {
                    int_field(&mut map, "item_damage_per_attack", Some(1));
                    float_field(&mut map, "disable_blocking_for_seconds", Some(0.0));
                }
                "minecraft:tool" => {
                    if let Some(Tag::List(rules)) = map.get_mut(&JavaString::from("rules")) {
                        for rule in rules.iter_mut() {
                            if let Tag::Compound(rule) = rule {
                                holder_field(rule, "blocks");
                                float_field(rule, "speed", None);
                                bool_field(rule, "correct_for_drops", None);
                            }
                        }
                    }
                    float_field(&mut map, "default_mining_speed", Some(1.0));
                    int_field(&mut map, "damage_per_block", Some(1));
                    bool_field(&mut map, "can_destroy_blocks_in_creative", Some(true));
                }
                "minecraft:food" => {
                    int_field(&mut map, "nutrition", None);
                    float_field(&mut map, "saturation", None);
                    bool_field(&mut map, "can_always_eat", Some(false));
                }
                "minecraft:equippable" => {
                    sound_field(&mut map, "equip_sound");
                    sound_field(&mut map, "shearing_sound");
                    holder_field(&mut map, "allowed_entities");
                    bool_field(&mut map, "dispensable", Some(true));
                    bool_field(&mut map, "swappable", Some(true));
                    bool_field(&mut map, "damage_on_hurt", Some(true));
                    bool_field(&mut map, "equip_on_interact", Some(false));
                    bool_field(&mut map, "can_be_sheared", Some(false));
                }
                "minecraft:consumable" => {
                    float_field(&mut map, "consume_seconds", Some(1.6));
                    if matches!(map.get(&JavaString::from("animation")), Some(Tag::String(a)) if a.to_string_lossy() == "eat") {
                        map.remove(&JavaString::from("animation"));
                    }
                    sound_field(&mut map, "sound");
                    bool_field(&mut map, "has_consume_particles", Some(true));
                    canon_consume_effects(&mut map, "on_consume_effects");
                    if matches!(map.get(&JavaString::from("on_consume_effects")), Some(Tag::List(e)) if e.is_empty()) {
                        map.remove(&JavaString::from("on_consume_effects"));
                    }
                }
                "minecraft:death_protection" => {
                    canon_consume_effects(&mut map, "death_effects");
                    if matches!(map.get(&JavaString::from("death_effects")), Some(Tag::List(e)) if e.is_empty())
                    {
                        map.remove(&JavaString::from("death_effects"));
                    }
                }
                "minecraft:tooltip_display" => {
                    bool_field(&mut map, "hide_tooltip", Some(false));
                    if let Some(Tag::List(hidden)) =
                        map.get_mut(&JavaString::from("hidden_components"))
                    {
                        for entry in hidden.iter_mut() {
                            if let Tag::String(id) = entry {
                                let named =
                                    horizon_world::datafix::dynamic::namespaced(&id.to_string_lossy());
                                *id = named.as_str().into();
                            }
                        }
                    }
                    if matches!(map.get(&JavaString::from("hidden_components")), Some(Tag::List(c)) if c.is_empty()) {
                        map.remove(&JavaString::from("hidden_components"));
                    }
                }
                "minecraft:container_loot" => {
                    name_field(&mut map, "loot_table");
                    long_field(&mut map, "seed", Some(0));
                }
                "minecraft:enchantable" => {
                    int_field(&mut map, "value", None);
                }
                "minecraft:repairable" => {
                    holder_field(&mut map, "items");
                }
                "minecraft:damage_resistant" => {
                    holder_field(&mut map, "types");
                }
                "minecraft:kinetic_weapon" => {
                    int_field(&mut map, "contact_cooldown_ticks", Some(10));
                    int_field(&mut map, "delay_ticks", Some(0));
                    for name in ["dismount_conditions", "knockback_conditions", "damage_conditions"] {
                        if let Some(Tag::Compound(condition)) = map.get_mut(&JavaString::from(name)) {
                            int_field(condition, "max_duration_ticks", None);
                            float_field(condition, "min_speed", Some(0.0));
                            float_field(condition, "min_relative_speed", Some(0.0));
                        }
                    }
                    float_field(&mut map, "forward_movement", Some(0.0));
                    float_field(&mut map, "damage_multiplier", Some(1.0));
                    name_field(&mut map, "sound");
                    name_field(&mut map, "hit_sound");
                }
                "minecraft:attack_range" => {
                    float_field(&mut map, "min_reach", Some(0.0));
                    float_field(&mut map, "max_reach", Some(3.0));
                    float_field(&mut map, "min_creative_reach", Some(0.0));
                    float_field(&mut map, "max_creative_reach", Some(5.0));
                    float_field(&mut map, "hitbox_margin", Some(0.3));
                    float_field(&mut map, "mob_factor", Some(1.0));
                }
                "minecraft:blocks_attacks" => {
                    float_field(&mut map, "block_delay_seconds", Some(0.0));
                    float_field(&mut map, "disable_cooldown_scale", Some(1.0));
                    holder_field(&mut map, "bypassed_by");
                    name_field(&mut map, "block_sound");
                    name_field(&mut map, "disabled_sound");
                    if let Some(Tag::List(reductions)) = map.get_mut(&JavaString::from("damage_reductions")) {
                        for reduction in reductions.iter_mut() {
                            if let Tag::Compound(reduction) = reduction {
                                float_field(reduction, "horizontal_blocking_angle", Some(90.0));
                                holder_field(reduction, "type");
                                float_field(reduction, "base", None);
                                float_field(reduction, "factor", None);
                            }
                        }
                        let is_default = reductions.len() == 1
                            && matches!(&reductions[0], Tag::Compound(one)
                                if one.len() == 2
                                    && one.get(&JavaString::from("base")) == Some(&Tag::Float(0.0f32.to_bits()))
                                    && one.get(&JavaString::from("factor")) == Some(&Tag::Float(1.0f32.to_bits())));
                        if is_default {
                            map.remove(&JavaString::from("damage_reductions"));
                        }
                    }
                    if let Some(Tag::Compound(damage)) = map.get_mut(&JavaString::from("item_damage")) {
                        float_field(damage, "threshold", None);
                        float_field(damage, "base", None);
                        float_field(damage, "factor", None);
                        let is_default = damage.get(&JavaString::from("threshold")) == Some(&Tag::Float(1.0f32.to_bits()))
                            && damage.get(&JavaString::from("base")) == Some(&Tag::Float(0.0f32.to_bits()))
                            && damage.get(&JavaString::from("factor")) == Some(&Tag::Float(1.0f32.to_bits()));
                        if is_default {
                            map.remove(&JavaString::from("item_damage"));
                        }
                    }
                }
                "minecraft:mob_visibility" => {
                    holder_field(&mut map, "targeting_entity_types");
                    float_field(&mut map, "visibility", None);
                }
                "minecraft:use_cooldown" => {
                    name_field(&mut map, "cooldown_group");
                    float_field(&mut map, "seconds", None);
                }
                "minecraft:use_effects" => {
                    bool_field(&mut map, "can_sprint", Some(false));
                    bool_field(&mut map, "interact_vibrations", Some(true));
                    float_field(&mut map, "speed_multiplier", Some(0.2));
                }
                "minecraft:attack_animation" | "minecraft:interact_animation" => {
                    if matches!(map.get(&JavaString::from("type")), Some(Tag::String(t)) if t.to_string_lossy() == "whack") {
                        map.remove(&JavaString::from("type"));
                    }
                    int_field(&mut map, "duration", Some(6));
                }
                "minecraft:potion_contents" => {
                    name_field(&mut map, "potion");
                    int_field(&mut map, "custom_color", None);
                    canon_list(&mut map, "custom_effects", canon_mob_effect);
                    if matches!(map.get(&JavaString::from("custom_effects")), Some(Tag::List(e)) if e.is_empty())
                    {
                        map.remove(&JavaString::from("custom_effects"));
                    }
                }
                "minecraft:writable_book_content" => {
                    if matches!(map.get(&JavaString::from("pages")), Some(Tag::List(p)) if p.is_empty()) {
                        map.remove(&JavaString::from("pages"));
                    }
                }
                "minecraft:custom_model_data" => {
                    if let Some(Tag::List(floats)) = map.get_mut(&JavaString::from("floats")) {
                        for f in floats.iter_mut() {
                            if let Some(v) = crate::properties::component_float(f) {
                                *f = Tag::Float(v.to_bits());
                            }
                        }
                    }
                    if let Some(Tag::List(flags)) = map.get_mut(&JavaString::from("flags")) {
                        for f in flags.iter_mut() {
                            if let Some(b) = component_bool(f) {
                                *f = Tag::Byte(i8::from(b));
                            }
                        }
                    }
                    if let Some(Tag::List(colors)) = map.get_mut(&JavaString::from("colors")) {
                        for c in colors.iter_mut() {
                            if let Some(v) = crate::properties::component_int(c) {
                                *c = Tag::Int(v);
                            }
                        }
                    }
                    // Each list is an optional codec field defaulting to
                    // empty; an empty list saves nothing.
                    for name in ["floats", "flags", "strings", "colors"] {
                        let key = JavaString::from(name);
                        if matches!(map.get(&key), Some(Tag::List(list)) if list.is_empty()) {
                            map.remove(&key);
                        }
                    }
                }
                _ => {}
            }
            Tag::Compound(map)
        }
    }
}

/// Every entry of a saved components compound in its codec's form, removals
/// (`!id`) left as they are.
pub(super) fn canonical_saved_components(components: horizon_core::nbt::Compound) -> Tag {
    Tag::Compound(
        components
            .into_iter()
            .map(|(key, value)| {
                let id = key.to_string_lossy();
                let value = match id.strip_prefix('!') {
                    Some(_) => value,
                    None => canonical_component_value(&id, &value),
                };
                (key, value)
            })
            .collect(),
    )
}
