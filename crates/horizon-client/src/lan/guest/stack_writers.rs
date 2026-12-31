//! Stream-codec writers for individual item data components.

/// `FireworkExplosion.STREAM_CODEC`'s fields (`Shape` by its BY_ID order).
fn network_explosion(
    e: &crate::particles::FireworkExplosion,
) -> horizon_protocol::item::FireworkExplosion {
    horizon_protocol::item::FireworkExplosion {
        shape: e.shape as i32,
        colors: e.colors.iter().map(|c| *c as i32).collect(),
        fade: e.fade.iter().map(|c| *c as i32).collect(),
        trail: e.trail,
        twinkle: e.twinkle,
    }
}

/// A rocket's `minecraft:fireworks` and a star's `minecraft:firework_explosion`.
pub fn firework_components(
    d: &crate::item_data::StackData,
) -> Vec<(i32, horizon_protocol::item::Component)> {
    use horizon_protocol::item::{Component, component};
    let mut out = Vec::new();
    if let Some((flight, explosions)) = &d.fireworks {
        out.push((
            component::FIREWORKS,
            Component::Fireworks {
                flight: i32::from(*flight),
                explosions: explosions.iter().map(network_explosion).collect(),
            },
        ));
    }
    if let Some(e) = &d.firework_explosion {
        out.push((
            component::FIREWORK_EXPLOSION,
            Component::FireworkExplosion(network_explosion(e)),
        ));
    }
    out
}

/// `DyeColor.getId` of a dye's name.
pub(super) fn dye_id(name: &str) -> Option<i32> {
    crate::block_entity_render::DYES
        .iter()
        .position(|d| d.0 == name)
        .map(|i| i as i32)
}

/// `SignText.STREAM_CODEC` of a saved `SignText.CODEC` value: the four
/// messages, the four filtered ones when it has them, the dye's id (black when
/// absent) and the glow.
pub(super) fn sign_text_bytes(text: &horizon_core::nbt::Tag) -> Option<Vec<u8>> {
    use horizon_core::nbt::Tag;
    let lines = |key: &str| match text.get(key) {
        Some(Tag::List(lines)) if lines.len() == 4 => Some(lines),
        _ => None,
    };
    let mut w = horizon_protocol::buf::Writer::new();
    lines("messages")?.iter().for_each(|line| w.nbt(line));
    let filtered = lines("filtered_messages");
    w.bool(filtered.is_some());
    filtered.into_iter().flatten().for_each(|line| w.nbt(line));
    let color = match text.get("color") {
        Some(Tag::String(color)) => color.to_string_lossy(),
        _ => "black".into(),
    };
    w.varint(dye_id(&color)?);
    w.bool(matches!(text.get("has_glowing_text"), Some(Tag::Byte(b)) if *b != 0));
    Some(w.data)
}

/// `AdventureModePredicate.STREAM_CODEC` and `ItemAttributeModifiers.STREAM_CODEC`:
/// encode supported typed saved forms.
/// A failed child discards this entire local buffer, including its prefix.
pub(super) fn builtin_component(
    name: &str,
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
) -> Option<horizon_protocol::item::Component> {
    use horizon_core::nbt::Tag;
    use horizon_protocol::buf::Writer;
    let mut w = Writer::new();
    match name {
        "minecraft:attribute_modifiers" => {
            return crate::item_sync::attribute_modifiers::encode(value, ids);
        }
        "minecraft:can_place_on" | "minecraft:can_break" => {
            let predicates = match value {
                Tag::List(list) if !list.is_empty() => list.as_slice(),
                Tag::Compound(_) => std::slice::from_ref(value),
                _ => return None,
            };
            w.varint(i32::try_from(predicates.len()).ok()?);
            for predicate in predicates {
                write_block_predicate(predicate, ids, &mut w)?;
            }
        }
        "minecraft:tool" => write_tool(value, ids, &mut w)?,
        "minecraft:consumable" => write_consumable(value, ids, &mut w)?,
        "minecraft:bees" => write_bees(value, ids, &mut w)?,
        "minecraft:block_state" => write_block_state(value, &mut w)?,
        "minecraft:equippable" => write_equippable(value, ids, &mut w)?,
        "minecraft:attack_range" => return attack_range(value),
        "minecraft:death_protection" => write_death_protection(value, ids, &mut w)?,
        _ => return None,
    }
    Some(horizon_protocol::item::Component::Raw(w.data))
}

/// `ItemUseAnimation`'s network id (`ItemUseAnimation.STREAM_CODEC`, by ordinal).
fn use_animation_id(name: &str) -> Option<i32> {
    const NAMES: [&str; 12] = [
        "none",
        "eat",
        "drink",
        "block",
        "bow",
        "trident",
        "crossbow",
        "spyglass",
        "toot_horn",
        "brush",
        "bundle",
        "spear",
    ];
    NAMES.iter().position(|n| *n == name).map(|i| i as i32)
}

/// A string tag's text.
pub(super) fn tag_text(value: &horizon_core::nbt::Tag) -> Option<String> {
    match value {
        horizon_core::nbt::Tag::String(text) => text.to_string().ok(),
        _ => None,
    }
}

/// `name` as the id a client can read: a valid resource location no longer than
/// its string may be.
fn resource_id(name: &str) -> Option<String> {
    horizon_client_core::identifier::parse_identifier(name).filter(|id| id.len() <= 32767)
}

/// `SoundEvent.STREAM_CODEC` (a holder) from its saved form: a registered event's
/// name, or an event of its own (`sound_id`, optional `range`).
pub(super) fn write_sound(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_world::datafix::dynamic::as_number;
    if let Some(name) = tag_text(value) {
        let name = resource_id(&name)?;
        match ids("minecraft:sound_event", &name) {
            Some(id) => w.varint(id.checked_add(1)?),
            None => {
                w.varint(0);
                w.string(&name);
                w.bool(false);
            }
        }
        return Some(());
    }
    w.varint(0);
    w.string(&resource_id(&tag_text(value.get("sound_id")?)?)?);
    match value.get("range") {
        Some(range) => {
            w.bool(true);
            w.f32(as_number(range)?.float_value());
        }
        None => w.bool(false),
    }
    Some(())
}

/// `ConsumeEffect.STREAM_CODEC` from its saved form: the type's id, then its fields.
fn write_consume_effect(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::Tag;
    use horizon_world::datafix::dynamic::{as_bool_opt, as_number, namespaced};
    match namespaced(&tag_text(value.get("type")?)?).as_str() {
        "minecraft:apply_effects" => {
            w.varint(0);
            let effects = match value.get("effects")? {
                Tag::List(list) => list.as_slice(),
                single @ Tag::Compound(_) => std::slice::from_ref(single),
                _ => return None,
            };
            w.varint(i32::try_from(effects.len()).ok()?);
            for effect in effects {
                w.varint(ids(
                    "minecraft:mob_effect",
                    &namespaced(&tag_text(effect.get("id")?)?),
                )?);
                write_effect_details(effect, w);
            }
            w.f32(
                value
                    .get("probability")
                    .map_or(Some(1.0), |p| Some(as_number(p)?.float_value()))?,
            );
        }
        "minecraft:remove_effects" => {
            w.varint(1);
            write_holder_set("minecraft:mob_effect", value.get("effects")?, ids, w)?;
        }
        "minecraft:clear_all_effects" => w.varint(2),
        "minecraft:teleport_randomly" => {
            w.varint(3);
            w.f32(
                value
                    .get("diameter")
                    .map_or(Some(16.0), |d| Some(as_number(d)?.float_value()))?,
            );
            w.bool(
                value
                    .get("directional_particles")
                    .map_or(Some(true), |d| as_bool_opt(Some(d)))?,
            );
        }
        "minecraft:play_sound" => {
            w.varint(4);
            write_sound(value.get("sound")?, ids, w)?;
        }
        _ => return None,
    }
    Some(())
}

/// `Consumable.STREAM_CODEC` from `Consumable.CODEC`'s saved form. A field the
/// stack leaves out is written at its codec default: 1.6 seconds, eat, no
/// sound, particles, no effects.
fn write_consumable(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::{Tag, Tag::Compound};
    use horizon_world::datafix::dynamic::{as_bool_opt, as_number};
    let Compound(_) = value else { return None };
    w.f32(
        value
            .get("consume_seconds")
            .map_or(Some(1.6), |s| Some(as_number(s)?.float_value()))?,
    );
    w.varint(use_animation_id(
        &value
            .get("animation")
            .map_or(Some("eat".to_owned()), tag_text)?,
    )?);
    // 26.4's `Optional<Holder<SoundEvent>>` has no default: absent means silent
    // (old 26.3 saves are upgraded by the 26.4 datafix).
    match value.get("sound") {
        Some(sound) => {
            w.bool(true);
            write_sound(sound, ids, w)?;
        }
        None => w.bool(false),
    }
    w.bool(
        value
            .get("has_consume_particles")
            .map_or(Some(true), |p| as_bool_opt(Some(p)))?,
    );
    let effects = match value.get("on_consume_effects") {
        Some(Tag::List(list)) => list.as_slice(),
        Some(_) => return None,
        None => &[],
    };
    w.varint(i32::try_from(effects.len()).ok()?);
    for effect in effects {
        write_consume_effect(effect, ids, w)?;
    }
    Some(())
}

/// `Bees.STREAM_CODEC` from the saved list: each `Occupant` as its
/// `TypedEntityData` (the entity type's registry id, then its data without
/// the id), `ticksInHive` and `minTicksInHive`.
fn write_bees(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::Tag;
    // An empty list is the hive item's default, which a patch leaves out.
    let Tag::List(bees) = value else {
        return None;
    };
    if bees.is_empty() {
        return None;
    }
    w.varint(i32::try_from(bees.len()).ok()?);
    for bee in bees {
        let Some(Tag::Compound(data)) = bee.get("entity_data") else {
            return None;
        };
        let mut data = data.clone();
        let Some(Tag::String(kind)) = data.remove(&"id".into()) else {
            return None;
        };
        let kind = horizon_world::datafix::dynamic::namespaced(&kind.to_string().ok()?);
        w.varint(ids("minecraft:entity_type", &kind)?);
        w.nbt(&Tag::Compound(data));
        let int = |key: &str| match bee.get(key) {
            Some(Tag::Int(v)) => Some(*v),
            _ => None,
        };
        w.varint(int("ticks_in_hive")?);
        w.varint(int("min_ticks_in_hive")?);
    }
    Some(())
}

/// `BlockItemStateProperties.STREAM_CODEC` from the saved map: the count of
/// properties, then each name and value as strings.
fn write_block_state(
    value: &horizon_core::nbt::Tag,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::Tag;
    let Tag::Compound(properties) = value else {
        return None;
    };
    w.varint(i32::try_from(properties.len()).ok()?);
    for (name, value) in properties {
        let Tag::String(value) = value else {
            return None;
        };
        w.string(&name.to_string().ok()?);
        w.string(&value.to_string().ok()?);
    }
    Some(())
}

/// `Tool.STREAM_CODEC` from `Tool.CODEC`'s saved form: the rules (blocks, an
/// optional speed and an optional `correct_for_drops`), then the default
/// mining speed, the wear per block and `can_destroy_blocks_in_creative`,
/// each at its codec default when the stack leaves it out.
fn write_tool(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::Tag;
    use horizon_world::datafix::dynamic::{as_bool_opt, as_number};
    let Tag::List(rules) = value.get("rules")? else {
        return None;
    };
    w.varint(i32::try_from(rules.len()).ok()?);
    for rule in rules.as_slice() {
        write_holder_set("minecraft:block", rule.get("blocks")?, ids, w)?;
        match rule.get("speed") {
            Some(speed) => {
                w.bool(true);
                w.f32(as_number(speed)?.float_value());
            }
            None => w.bool(false),
        }
        match rule.get("correct_for_drops") {
            Some(correct) => {
                w.bool(true);
                w.bool(as_bool_opt(Some(correct))?);
            }
            None => w.bool(false),
        }
    }
    let number = |key: &str| value.get(key).map(as_number);
    w.f32(match number("default_mining_speed") {
        Some(speed) => speed?.float_value(),
        None => 1.0,
    });
    // ExtraCodecs.NON_NEGATIVE_INT.
    let wear = match number("damage_per_block") {
        Some(wear) => wear?.int_value(),
        None => 1,
    };
    w.varint((wear >= 0).then_some(wear)?);
    w.bool(match value.get("can_destroy_blocks_in_creative") {
        Some(can) => as_bool_opt(Some(can))?,
        None => true,
    });
    Some(())
}

/// A `Codec.BOOL` field, at its codec default when the stack leaves it out.
fn write_flag(
    value: Option<&horizon_core::nbt::Tag>,
    default: bool,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    w.bool(match value {
        Some(_) => horizon_world::datafix::dynamic::as_bool_opt(value)?,
        None => default,
    });
    Some(())
}

/// `ByteBufCodecs.optional` of a sound event's holder.
fn write_optional_sound(
    value: Option<&horizon_core::nbt::Tag>,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    w.bool(value.is_some());
    value.map_or(Some(()), |sound| write_sound(sound, ids, w))
}

/// `ByteBufCodecs.optional` of a holder set.
fn write_optional_holder_set(
    registry: &str,
    value: Option<&horizon_core::nbt::Tag>,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    w.bool(value.is_some());
    value.map_or(Some(()), |set| write_holder_set(registry, set, ids, w))
}

/// `Equippable.STREAM_CODEC` from `Equippable.CODEC`'s saved form: the slot, the
/// optional equip sound, asset, camera overlay and allowed entities, the five
/// flags, then the optional shearing sound.
fn write_equippable(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    w.varint(crate::item_sync::equipment_slot_id(&tag_text(
        value.get("slot")?,
    )?)?);
    write_optional_sound(value.get("equip_sound"), ids, w)?;
    for key in ["asset_id", "camera_overlay"] {
        let id = value.get(key);
        w.bool(id.is_some());
        if let Some(id) = id {
            w.string(&resource_id(&tag_text(id)?)?);
        }
    }
    write_optional_holder_set(
        "minecraft:entity_type",
        value.get("allowed_entities"),
        ids,
        w,
    )?;
    for (key, default) in [
        ("dispensable", true),
        ("swappable", true),
        ("damage_on_hurt", true),
        ("equip_on_interact", false),
        ("can_be_sheared", false),
    ] {
        write_flag(value.get(key), default, w)?;
    }
    write_optional_sound(value.get("shearing_sound"), ids, w)
}

/// `AttackRange.STREAM_CODEC`: its six floats, each at its codec default when
/// the stack leaves it out.
fn attack_range(value: &horizon_core::nbt::Tag) -> Option<horizon_protocol::item::Component> {
    use horizon_items::properties::resolvable::Float;
    let mut fields = [0.0; 6];
    for (field, number) in fields
        .iter_mut()
        .zip(horizon_items::properties::attack_range::decode(value)?)
    {
        let Float::Constant(number) = number else {
            return None;
        };
        *field = number;
    }
    Some(horizon_protocol::item::Component::AttackRange(fields))
}

/// `DeathProtection.STREAM_CODEC`: the effects a saved holder gets.
fn write_death_protection(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::Tag;
    let Tag::Compound(_) = value else { return None };
    let effects = match value.get("death_effects") {
        Some(Tag::List(effects)) => effects.as_slice(),
        Some(_) => return None,
        None => &[],
    };
    w.varint(i32::try_from(effects.len()).ok()?);
    effects
        .iter()
        .try_for_each(|effect| write_consume_effect(effect, ids, w))
}

/// `ByteBufCodecs.holderSet`: tags or direct registry entries, without item-id remapping.
pub(super) fn write_holder_set(
    registry: &str,
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::Tag;
    if let Tag::String(name) = value {
        let name = name.to_string().ok()?;
        if let Some(tag) = name.strip_prefix('#') {
            if tag.is_empty() {
                return None;
            }
            w.varint(0);
            w.string(&resource_id(tag)?);
            return Some(());
        }
    }
    let entries = match value {
        Tag::List(list) => list.as_slice(),
        Tag::String(_) => std::slice::from_ref(value),
        _ => return None,
    };
    w.varint(i32::try_from(entries.len()).ok()?.checked_add(1)?);
    for entry in entries {
        let Tag::String(name) = entry else {
            return None;
        };
        let name = name.to_string().ok()?;
        if name.starts_with('#') {
            return None;
        }
        let id = ids(
            registry,
            &horizon_world::datafix::dynamic::namespaced(&name),
        )?;
        if id < 0 {
            return None;
        }
        w.varint(id);
    }
    Some(())
}

/// `BlockPredicate.STREAM_CODEC`: every admitted field is a conjunction.
fn write_block_predicate(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::Tag;
    let Tag::Compound(map) = value else {
        return None;
    };
    if map.keys().any(|k| {
        !matches!(
            k.to_string().ok().as_deref(),
            Some("blocks" | "state" | "nbt" | "components" | "predicates")
        )
    }) {
        return None;
    }
    w.bool(value.get("blocks").is_some());
    if let Some(blocks) = value.get("blocks") {
        write_holder_set("minecraft:block", blocks, ids, w)?;
    }
    w.bool(value.get("state").is_some());
    if let Some(Tag::Compound(state)) = value.get("state") {
        // StatePropertiesPredicate's codec iterates a Java HashMap. Keep the
        // existing map implementation and a private UTF-16 String key adapter.
        #[derive(PartialEq, Eq)]
        struct Key<'a>(&'a horizon_core::nbt::JavaString);
        impl horizon_core::java_hash_map::JavaKey for Key<'_> {
            fn java_hash(&self) -> i32 {
                self.0
                    .0
                    .iter()
                    .fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(*c as i32))
            }
            fn comparable_compare(&self, other: &Self) -> Option<std::cmp::Ordering> {
                Some(self.0.cmp(other.0))
            }
            fn tie_break(&self, other: &Self) -> std::cmp::Ordering {
                self.0.cmp(other.0)
            }
        }
        let mut ordered = horizon_core::java_hash_map::JavaHashMap::default();
        for (key, matcher) in state {
            ordered.put(Key(key), matcher);
        }
        w.varint(i32::try_from(state.len()).ok()?);
        let mut cursor = ordered.cursor();
        while let Some((key, matcher)) = ordered.next_entry(&mut cursor).ok()? {
            w.string(&key.0.to_string().ok()?);
            match matcher {
                Tag::String(exact) => {
                    w.bool(true);
                    w.string(&exact.to_string().ok()?);
                }
                Tag::Compound(range) => {
                    if range
                        .keys()
                        .any(|k| !matches!(k.to_string().ok().as_deref(), Some("min" | "max")))
                    {
                        return None;
                    }
                    w.bool(false);
                    for bound in ["min", "max"] {
                        w.bool(matcher.get(bound).is_some());
                        if let Some(v) = matcher.get(bound) {
                            let Tag::String(v) = v else {
                                return None;
                            };
                            w.string(&v.to_string().ok()?);
                        }
                    }
                }
                _ => return None,
            }
        }
    } else if value.get("state").is_some() {
        return None;
    }
    w.bool(value.get("nbt").is_some());
    if let Some(nbt) = value.get("nbt") {
        let parsed;
        let nbt = if let Tag::String(text) = nbt {
            let text = text.to_string().ok()?;
            let (tag, end) = horizon_core::nbt::parse_snbt(&text).ok()?;
            if !text[end..].trim().is_empty() {
                return None;
            }
            parsed = tag;
            &parsed
        } else {
            nbt
        };
        if !matches!(nbt, Tag::Compound(_)) {
            return None;
        }
        w.bytes(&horizon_core::nbt::write_network(nbt, Default::default()).ok()?);
    }
    write_matchers(value, ids, w)
}

/// `DataComponentMatchers.STREAM_CODEC`: bounded exact-name and partial custom-data forms.
fn write_matchers(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::Tag;
    for (field, expected, registry) in [
        (
            "components",
            "minecraft:custom_name",
            "minecraft:data_component_type",
        ),
        (
            "predicates",
            "minecraft:custom_data",
            "minecraft:data_component_predicate_type",
        ),
    ] {
        let Some(matchers) = value.get(field) else {
            w.varint(0);
            continue;
        };
        let Tag::Compound(map) = matchers else {
            return None;
        };
        w.varint(i32::try_from(map.len()).ok()?);
        for (name, matcher) in map {
            let name = horizon_world::datafix::dynamic::namespaced(&name.to_string().ok()?);
            if name != expected {
                return None;
            }
            let id = ids(registry, &name)?;
            if id < 0 {
                return None;
            }
            if field == "components" {
                let Tag::String(_) = matcher else {
                    return None;
                };
                w.varint(id);
                w.bytes(&horizon_core::nbt::write_network(matcher, Default::default()).ok()?);
            } else {
                let parsed;
                let compound = if let Tag::String(text) = matcher {
                    let text = text.to_string().ok()?;
                    let (tag, end) = horizon_core::nbt::parse_snbt(&text).ok()?;
                    if !text[end..].trim().is_empty() {
                        return None;
                    }
                    parsed = tag;
                    &parsed
                } else {
                    matcher
                };
                if !matches!(compound, Tag::Compound(_)) {
                    return None;
                }
                // The official partial-matcher stream codec consumes a TAG String
                // here, unlike BlockPredicate's COMPOUND_TAG above.
                let text = crate::snbt::to_snbt(compound);
                w.bool(true);
                w.varint(id);
                w.bytes(
                    &horizon_core::nbt::write_network(
                        &Tag::String(text.as_str().into()),
                        Default::default(),
                    )
                    .ok()?,
                );
            }
        }
    }
    Some(())
}

/// Project actual model holders; a direct definition never needs a registry id.
pub(super) fn trim_component(
    trim: &crate::item_data::Trim,
    synced_id: &dyn Fn(&str, &str) -> Option<i32>,
) -> Option<horizon_protocol::item::Component> {
    use crate::item_data::trim::Holder;
    use horizon_protocol::item::{Component, TrimHolder, TrimMaterial, TrimPattern};
    let id = |registry: &str, name: &str| {
        if name.contains(':') {
            synced_id(registry, name)
        } else {
            synced_id(registry, &format!("minecraft:{name}"))
        }
    };
    let material = match &trim.0 {
        Holder::Named(name) => TrimHolder::Id(id("minecraft:trim_material", name)?),
        Holder::Direct(value) => TrimHolder::Direct(TrimMaterial {
            palette_id: value.palette_id.to_string(),
            description: value.description.clone(),
        }),
    };
    let pattern = match &trim.1 {
        Holder::Named(name) => TrimHolder::Id(id("minecraft:trim_pattern", name)?),
        Holder::Direct(value) => TrimHolder::Direct(TrimPattern {
            asset_id: value.asset_id.to_string(),
            description: value.description.clone(),
            decal: value.decal,
        }),
    };
    Some(match (material, pattern) {
        (TrimHolder::Id(material), TrimHolder::Id(pattern)) => {
            Component::Trim { material, pattern }
        }
        (material, pattern) => Component::TrimDirect { material, pattern },
    })
}
/// `PotionContents.STREAM_CODEC`: the potion's `minecraft:potion` id, the custom
/// colour, and the custom effects and name as the bytes the component keeps.
pub(super) fn potion_contents(
    d: &crate::item_data::StackData,
    synced_id: &dyn Fn(&str, &str) -> Option<i32>,
) -> Option<horizon_protocol::item::Component> {
    use horizon_core::nbt::Tag;
    let extra = |key: &str| {
        d.potion_extra
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    };
    let potion = d.potion.as_deref().and_then(|potion| {
        synced_id(
            "minecraft:potion",
            &horizon_world::datafix::dynamic::namespaced(potion),
        )
    });
    let color = crate::save::number(extra("custom_color")).map(|c| c as i32);
    let effects: Vec<_> = match extra("custom_effects") {
        Some(Tag::List(list)) => list
            .iter()
            .filter_map(|e| {
                let name = crate::save::text(e.get("id"))?;
                let id = synced_id(
                    "minecraft:mob_effect",
                    &horizon_world::datafix::dynamic::namespaced(&name),
                )?;
                Some((id, e))
            })
            .collect(),
        _ => Vec::new(),
    };
    let name = crate::save::text(extra("custom_name"));
    if potion.is_none() && color.is_none() && effects.is_empty() && name.is_none() {
        return None;
    }
    let mut rest = horizon_protocol::buf::Writer::new();
    if !effects.is_empty() || name.is_some() {
        rest.varint(effects.len() as i32);
        for (id, effect) in effects {
            rest.varint(id);
            write_effect_details(effect, &mut rest);
        }
        rest.bool(name.is_some());
        if let Some(name) = &name {
            rest.string(name);
        }
    }
    Some(horizon_protocol::item::Component::Potion {
        potion,
        color,
        rest: rest.data,
    })
}
/// `MobEffectInstance.Details.STREAM_CODEC` of a saved effect, as
/// `MobEffectInstance.CODEC` defaults it: the icon follows the particles, and
/// the hidden effect nests the same fields.
fn write_effect_details(effect: &horizon_core::nbt::Tag, w: &mut horizon_protocol::buf::Writer) {
    let flag =
        |key: &str, default: bool| crate::save::number(effect.get(key)).map_or(default, |v| v != 0);
    let visible = flag("show_particles", true);
    // The saved amplifier is the codec's unsigned byte: a byte of -56 is
    // 200, as the local potion accessor reads it, not a signed -56.
    let amplifier = match effect.get("amplifier") {
        Some(horizon_core::nbt::Tag::Byte(amp)) => i32::from(*amp as u8),
        other => crate::save::number(other).unwrap_or(0).clamp(0, 255) as i32,
    };
    w.varint(amplifier);
    w.varint(crate::save::number(effect.get("duration")).unwrap_or(0) as i32);
    w.bool(flag("ambient", false));
    w.bool(visible);
    w.bool(flag("show_icon", visible));
    let hidden = effect.get("hidden_effect");
    w.bool(hidden.is_some());
    if let Some(hidden) = hidden {
        write_effect_details(hidden, w);
    }
}
