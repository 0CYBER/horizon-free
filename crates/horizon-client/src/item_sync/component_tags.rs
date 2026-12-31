use super::{dye_name, equipment_slot_name};
use horizon_core::nbt::Tag;
use horizon_core::use_animation::UseAnimation;
use horizon_protocol::buf::Reader;
use horizon_protocol::registry::Builtin;

/// `Bees.STREAM_CODEC` as `Bees.CODEC` saves it: each `Occupant`'s
/// `TypedEntityData` (the entity type's registry id, then its data, which the
/// saved form keeps with the id), `ticks_in_hive` and `min_ticks_in_hive`.
pub(super) fn bees_tag(bytes: &[u8], builtin: &Builtin) -> Option<Tag> {
    let types = builtin.get("minecraft:entity_type")?;
    let mut r = Reader::new(bytes);
    let n = r.count(r.remaining()).ok()?;
    let mut bees = Vec::with_capacity(n);
    for _ in 0..n {
        let kind = types.name(r.varint().ok()?)?;
        let Tag::Compound(mut data) = r.nbt().ok()? else {
            return None;
        };
        data.insert("id".into(), Tag::String(kind.into()));
        let ticks = r.varint().ok()?;
        let min_ticks = r.varint().ok()?;
        bees.push(Tag::compound([
            ("entity_data", Tag::Compound(data)),
            ("ticks_in_hive", Tag::Int(ticks)),
            ("min_ticks_in_hive", Tag::Int(min_ticks)),
        ]));
    }
    (r.remaining() == 0).then_some(Tag::List(bees))
}

/// `BlockItemStateProperties.STREAM_CODEC` as its codec saves it: a map of
/// property names to their values, both strings.
pub(super) fn block_state_tag(bytes: &[u8]) -> Option<Tag> {
    let mut r = Reader::new(bytes);
    let n = r.count(r.remaining()).ok()?;
    let mut properties = horizon_core::nbt::Compound::new();
    for _ in 0..n {
        let name = r.string(32767).ok()?;
        let value = r.string(32767).ok()?;
        properties.insert(name.as_str().into(), Tag::String(value.as_str().into()));
    }
    (r.remaining() == 0).then_some(Tag::Compound(properties))
}

/// `DataComponents.CAN_PLACE_ON`'s registry id (26.3); `CAN_BREAK` follows it.
pub(super) const CAN_PLACE_ON: i32 = 14;

/// `AdventureModePredicate.STREAM_CODEC` (a list of `BlockPredicate`s) as
/// `AdventureModePredicate.CODEC` saves it: one predicate, or a list of them
/// (`ExtraCodecs.compactListCodec`). Each keeps its `blocks` (a `#tag`, one
/// block id or a list), `state` and `nbt`; `DataComponentMatchers` are read
/// past (`BlockPredicate.matches(BlockInWorld)` does not test them), and a
/// predicate with exact components, whose values this side cannot read, gives
/// up on the whole component.
pub(super) fn adventure_predicate_tag(bytes: &[u8], builtin: &Builtin) -> Option<Tag> {
    let blocks = builtin.get("minecraft:block")?;
    let mut r = Reader::new(bytes);
    let n = r.count(r.remaining()).ok()?;
    let mut predicates = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        let mut p: Vec<(&str, Tag)> = Vec::new();
        // ByteBufCodecs.holderSet: 0 and a tag id, or the size plus one and the ids.
        if r.bool().ok()? {
            let set = match r.varint().ok()? {
                0 => Tag::String(format!("#{}", r.string(32767).ok()?).as_str().into()),
                size => {
                    let size = usize::try_from(size).ok()?.checked_sub(1)?;
                    if size > r.remaining() {
                        return None;
                    }
                    let mut ids = (0..size)
                        .map(|_| Some(Tag::String(blocks.name(r.varint().ok()?)?.into())))
                        .collect::<Option<Vec<_>>>()?;
                    if ids.len() == 1 {
                        ids.pop()?
                    } else {
                        Tag::List(ids)
                    }
                }
            };
            p.push(("blocks", set));
        }
        // StatePropertiesPredicate: each property an exact value, or a range.
        if r.bool().ok()? {
            let mut state: Vec<(String, Tag)> = Vec::new();
            for _ in 0..r.count(r.remaining()).ok()? {
                let name = r.string(32767).ok()?;
                let matcher = if r.bool().ok()? {
                    Tag::String(r.string(32767).ok()?.as_str().into())
                } else {
                    let mut range = Vec::new();
                    for bound in ["min", "max"] {
                        if r.bool().ok()? {
                            range.push((bound, Tag::String(r.string(32767).ok()?.as_str().into())));
                        }
                    }
                    Tag::compound(range)
                };
                state.push((name, matcher));
            }
            p.push((
                "state",
                Tag::compound(state.iter().map(|(k, v)| (k.as_str(), v.clone()))),
            ));
        }
        // NbtPredicate.STREAM_CODEC: a compound.
        if r.bool().ok()? {
            p.push(("nbt", r.nbt().ok()?));
        }
        // DataComponentExactPredicate: typed component values.
        if r.count(r.remaining()).ok()? != 0 {
            return None;
        }
        // DataComponentPredicate: a type id and the predicate as NBT.
        for _ in 0..r.count(r.remaining()).ok()? {
            r.bool().ok()?;
            r.varint().ok()?;
            r.nbt().ok()?;
        }
        predicates.push(Tag::compound(p));
    }
    if predicates.len() == 1 {
        predicates.pop()
    } else {
        Some(Tag::List(predicates))
    }
}

/// `Tool.STREAM_CODEC` as `Tool.CODEC` saves it: the rules, each with its
/// `blocks` and the optional `speed` and `correct_for_drops`, then the fields
/// left out at their codec defaults.
pub(super) fn tool_tag(bytes: &[u8], builtin: &Builtin) -> Option<Tag> {
    let mut r = Reader::new(bytes);
    let n = r.count(r.remaining()).ok()?;
    let mut rules = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        let mut rule = vec![(
            "blocks",
            holder_set_tag(&mut r, "minecraft:block", builtin)?,
        )];
        if r.bool().ok()? {
            rule.push(("speed", Tag::Float(r.f32().ok()?.to_bits())));
        }
        if r.bool().ok()? {
            rule.push(("correct_for_drops", Tag::Byte(i8::from(r.bool().ok()?))));
        }
        rules.push(Tag::compound(rule));
    }
    let mut tool = vec![("rules", Tag::List(rules))];
    let speed = r.f32().ok()?;
    if speed != 1.0 {
        tool.push(("default_mining_speed", Tag::Float(speed.to_bits())));
    }
    let wear = r.varint().ok()?;
    if wear != 1 {
        tool.push(("damage_per_block", Tag::Int(wear)));
    }
    if !r.bool().ok()? {
        tool.push(("can_destroy_blocks_in_creative", Tag::Byte(0)));
    }
    (r.remaining() == 0).then_some(())?;
    Some(Tag::compound(tool))
}

/// `ItemAttributeModifiers.STREAM_CODEC` as its codec saves it: a list of
/// entries, each with its attribute (`type`), modifier `id`, `amount` and
/// `operation`, its `slot` group and its `display`, those two left out at
/// their defaults (`any`, `default`).
pub(super) fn attribute_modifiers_tag(bytes: &[u8], builtin: &Builtin) -> Option<Tag> {
    const OPERATIONS: [&str; 3] = ["add_value", "add_multiplied_base", "add_multiplied_total"];
    const SLOTS: [&str; 11] = [
        "any", "mainhand", "offhand", "hand", "feet", "legs", "chest", "head", "armor", "body",
        "saddle",
    ];
    let attributes = builtin.get("minecraft:attribute")?;
    let mut r = Reader::new(bytes);
    let n = r.count(r.remaining()).ok()?;
    let mut entries = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        let attribute = attributes.name(r.varint().ok()?)?;
        let id = r.string(32767).ok()?;
        let amount = r.f64().ok()?;
        // ByteBufCodecs.idMapper over ByIdMap.continuous(..., ZERO): an
        // unknown id reads as the first value.
        let index = |id: i32, len: usize| usize::try_from(id).ok().filter(|i| *i < len);
        let operation = OPERATIONS[index(r.varint().ok()?, 3).unwrap_or(0)];
        let slot = SLOTS[index(r.varint().ok()?, 11).unwrap_or(0)];
        let mut entry = vec![
            ("type", Tag::String(attribute.into())),
            ("id", Tag::String(id.as_str().into())),
            ("amount", Tag::Double(amount.to_bits())),
            ("operation", Tag::String(operation.into())),
        ];
        if slot != "any" {
            entry.push(("slot", Tag::String(slot.into())));
        }
        match r.varint().ok()? {
            1 => entry.push((
                "display",
                Tag::compound([("type", Tag::String("hidden".into()))]),
            )),
            2 => entry.push((
                "display",
                Tag::compound([
                    ("type", Tag::String("override".into())),
                    ("value", r.nbt().ok()?),
                ]),
            )),
            _ => {}
        }
        entries.push(Tag::compound(entry));
    }
    (r.remaining() == 0).then_some(())?;
    Some(Tag::List(entries))
}

/// `SignText.STREAM_CODEC` as `SignText.CODEC` saves it: the four messages,
/// the filtered four when the server sent them, the dye colour and the glow.
pub(super) fn sign_text_tag(bytes: &[u8]) -> Option<Tag> {
    let mut r = Reader::new(bytes);
    let lines = |r: &mut Reader| (0..4).map(|_| r.nbt().ok()).collect::<Option<Vec<_>>>();
    let mut text = vec![("messages", Tag::List(lines(&mut r)?))];
    if r.bool().ok()? {
        text.push(("filtered_messages", Tag::List(lines(&mut r)?)));
    }
    text.push(("color", Tag::String(dye_name(r.varint().ok()?).into())));
    text.push(("has_glowing_text", Tag::Byte(i8::from(r.bool().ok()?))));
    Some(Tag::compound(text))
}

/// How deep a `ConsumeEffect`'s hidden effects may nest: deeper than vanilla's
/// own effects ever go, shallow enough not to exhaust the stack on hostile bytes.
const MAX_EFFECT_NESTING: u32 = 32;

/// `DeathProtection.STREAM_CODEC` (component 36) as `DeathProtection.CODEC`
/// saves it: `death_effects` (absent when empty), each one a `ConsumeEffect` in
/// its codec's form. The activation animation's hand lookup reads this
/// (`game::totem`), so an item carrying the component is drawn as itself.
pub(super) fn death_protection_tag(bytes: &[u8], builtin: &Builtin) -> Option<Tag> {
    let mut r = Reader::new(bytes);
    let n = r.count(r.remaining()).ok()?;
    let mut effects = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        effects.push(consume_effect_tag(&mut r, builtin, 0)?);
    }
    (r.remaining() == 0).then_some(())?;
    Some(Tag::compound(if effects.is_empty() {
        Vec::new()
    } else {
        vec![("death_effects", Tag::List(effects))]
    }))
}

/// `ItemUseAnimation.STREAM_CODEC`, by ordinal. `ByIdMap.OutOfBoundsStrategy.ZERO`
/// maps an unknown id to none (id zero), not the saved codec's eat default.
pub(super) fn use_animation(id: i32) -> UseAnimation {
    match id {
        0 => UseAnimation::None,
        1 => UseAnimation::Eat,
        2 => UseAnimation::Drink,
        3 => UseAnimation::Block,
        4 => UseAnimation::Bow,
        5 => UseAnimation::Trident,
        6 => UseAnimation::Crossbow,
        7 => UseAnimation::Spyglass,
        8 => UseAnimation::TootHorn,
        9 => UseAnimation::Brush,
        10 => UseAnimation::Bundle,
        11 => UseAnimation::Spear,
        _ => UseAnimation::None,
    }
}

fn use_animation_name(id: i32) -> &'static str {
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
    usize::try_from(id)
        .ok()
        .and_then(|i| NAMES.get(i).copied())
        .unwrap_or("none")
}

/// `Consumable.STREAM_CODEC` (component 24) as `Consumable.CODEC` saves it.
pub(super) fn consumable_tag(bytes: &[u8], builtin: &Builtin) -> Option<Tag> {
    let mut r = Reader::new(bytes);
    let seconds = r.f32().ok()?;
    let animation_id = r.varint().ok()?;
    let animation = use_animation_name(animation_id);
    // 26.4's optional sound: `Consumable.CODEC` leaves an absent one out.
    let sound = if r.bool().ok()? {
        Some(sound_tag(&mut r, builtin)?)
    } else {
        None
    };
    let particles = r.bool().ok()?;
    let n = r.count(r.remaining()).ok()?;
    let mut effects = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        effects.push(consume_effect_tag(&mut r, builtin, 0)?);
    }
    (r.remaining() == 0).then_some(())?;
    let mut fields = vec![
        ("consume_seconds", Tag::Float(seconds.to_bits())),
        ("animation", Tag::String(animation.into())),
    ];
    if let Some(sound) = sound {
        fields.push(("sound", sound));
    }
    fields.push(("has_consume_particles", Tag::Byte(i8::from(particles))));
    if !effects.is_empty() {
        fields.push(("on_consume_effects", Tag::List(effects)));
    }
    Some(Tag::compound(fields))
}

/// One `ConsumeEffect.STREAM_CODEC` as `ConsumeEffect.CODEC` saves it: a `type`
/// then that type's fields, with a field at its default left out.
pub(super) fn consume_effect_tag(r: &mut Reader, builtin: &Builtin, depth: u32) -> Option<Tag> {
    if depth > MAX_EFFECT_NESTING {
        return None;
    }
    let mut fields: Vec<(&str, Tag)> = Vec::new();
    match r.varint().ok()? {
        // apply_effects: effects, probability.
        0 => {
            fields.push(("type", Tag::String("minecraft:apply_effects".into())));
            let n = r.count(r.remaining()).ok()?;
            let mut effects = Vec::with_capacity(n.min(64));
            for _ in 0..n {
                effects.push(mob_effect_tag(r, builtin, depth + 1)?);
            }
            fields.push(("effects", Tag::List(effects)));
            let probability = r.f32().ok()?;
            if probability.to_bits() != 1.0f32.to_bits() {
                fields.push(("probability", Tag::Float(probability.to_bits())));
            }
        }
        // remove_effects: a mob effect holder set, a tag or its entries.
        1 => {
            fields.push(("type", Tag::String("minecraft:remove_effects".into())));
            fields.push((
                "effects",
                holder_set_tag(r, "minecraft:mob_effect", builtin)?,
            ));
        }
        2 => fields.push(("type", Tag::String("minecraft:clear_all_effects".into()))),
        // teleport_randomly: diameter, directional particles.
        3 => {
            fields.push(("type", Tag::String("minecraft:teleport_randomly".into())));
            let diameter = r.f32().ok()?;
            if diameter.to_bits() != 16.0f32.to_bits() {
                fields.push(("diameter", Tag::Float(diameter.to_bits())));
            }
            if !r.bool().ok()? {
                fields.push(("directional_particles", Tag::Byte(0)));
            }
        }
        // play_sound.
        4 => {
            fields.push(("type", Tag::String("minecraft:play_sound".into())));
            fields.push(("sound", sound_tag(r, builtin)?));
        }
        _ => return None,
    }
    Some(Tag::compound(fields))
}

/// `PotionContents`' custom effects and optional custom name, from the bytes
/// `Component::Potion` keeps after the colour. Nothing when they don't parse.
pub(super) fn potion_effects_and_name(
    rest: &[u8],
    builtin: &Builtin,
) -> (Vec<Tag>, Option<String>) {
    let mut r = Reader::new(rest);
    let parsed = (!rest.is_empty()).then(|| {
        let n = r.count(r.remaining()).ok()?;
        let effects = (0..n)
            .map(|_| mob_effect_tag(&mut r, builtin, 0))
            .collect::<Option<Vec<_>>>()?;
        let name = r.bool().ok()?.then(|| r.string(32767).ok()).flatten();
        Some((effects, name))
    });
    parsed.flatten().unwrap_or_default()
}

/// `MobEffectInstance.CODEC`: the effect's identifier and its details.
fn mob_effect_tag(r: &mut Reader, builtin: &Builtin, depth: u32) -> Option<Tag> {
    let id = builtin
        .get("minecraft:mob_effect")?
        .name(r.varint().ok()?)?;
    let Tag::Compound(mut details) = mob_effect_details_tag(r, depth)? else {
        return None;
    };
    details.insert("id".into(), Tag::String(id.into()));
    Some(Tag::Compound(details))
}

/// `MobEffectInstance.Details.MAP_CODEC`: amplifier, duration, ambient,
/// show_particles, show_icon, then the hidden effect's details.
fn mob_effect_details_tag(r: &mut Reader, depth: u32) -> Option<Tag> {
    if depth > MAX_EFFECT_NESTING {
        return None;
    }
    let amplifier = r.varint().ok()?;
    let duration = r.varint().ok()?;
    let ambient = r.bool().ok()?;
    let particles = r.bool().ok()?;
    let icon = r.bool().ok()?;
    let mut fields: Vec<(&str, Tag)> = Vec::new();
    if amplifier != 0 {
        fields.push(("amplifier", Tag::Byte(amplifier as i8)));
    }
    if duration != 0 {
        fields.push(("duration", Tag::Int(duration)));
    }
    if ambient {
        fields.push(("ambient", Tag::Byte(1)));
    }
    if !particles {
        fields.push(("show_particles", Tag::Byte(0)));
    }
    fields.push(("show_icon", Tag::Byte(i8::from(icon))));
    if r.bool().ok()? {
        fields.push(("hidden_effect", mob_effect_details_tag(r, depth + 1)?));
    }
    Some(Tag::compound(fields))
}

/// `ByteBufCodecs.holderSet`: a tag as `#name`, a lone entry as itself, else a
/// list of names.
fn holder_set_tag(r: &mut Reader, registry: &str, builtin: &Builtin) -> Option<Tag> {
    match r.varint().ok()? {
        0 => Some(Tag::String(
            format!("#{}", r.string(32767).ok()?).as_str().into(),
        )),
        n => {
            let count = usize::try_from(n.checked_sub(1)?).ok()?;
            if count > r.remaining() {
                return None;
            }
            let ids = builtin.get(registry)?;
            let mut names: Vec<Tag> = Vec::with_capacity(count);
            for _ in 0..count {
                names.push(Tag::String(ids.name(r.varint().ok()?)?.into()));
            }
            Some(match names.len() {
                1 => names.pop()?,
                _ => Tag::List(names),
            })
        }
    }
}

/// `Equippable.STREAM_CODEC` to `Equippable.CODEC`. Resolve holders while
/// the decoding registry is available, including for a guest's menu clicks.
pub(super) fn equippable_tag(bytes: &[u8], builtin: &Builtin) -> Option<Tag> {
    let mut r = Reader::new(bytes);
    let slot = equipment_slot_name(r.varint().ok()?)?;
    let mut fields = vec![("slot", Tag::String(slot.into()))];
    // Both sounds are optional since 26.4: `Equippable.CODEC` leaves an absent one out.
    if r.bool().ok()? {
        fields.push(("equip_sound", sound_tag(&mut r, builtin)?));
    }
    for key in ["asset_id", "camera_overlay"] {
        if r.bool().ok()? {
            fields.push((key, Tag::String(r.string(32767).ok()?.as_str().into())));
        }
    }
    if r.bool().ok()? {
        fields.push((
            "allowed_entities",
            holder_set_tag(&mut r, "minecraft:entity_type", builtin)?,
        ));
    }
    for key in [
        "dispensable",
        "swappable",
        "damage_on_hurt",
        "equip_on_interact",
        "can_be_sheared",
    ] {
        fields.push((key, Tag::Byte(i8::from(r.bool().ok()?))));
    }
    if r.bool().ok()? {
        fields.push(("shearing_sound", sound_tag(&mut r, builtin)?));
    }
    (r.remaining() == 0).then(|| Tag::compound(fields))
}

/// `SoundEvent.STREAM_CODEC` as `SoundEvent.CODEC` saves it: the event's name,
/// or the event itself (`sound_id` and an optional `range`).
fn sound_tag(r: &mut Reader, builtin: &Builtin) -> Option<Tag> {
    match r.varint().ok()? {
        0 => {
            let id = r.string(32767).ok()?;
            let mut fields: Vec<(&str, Tag)> = vec![("sound_id", Tag::String(id.as_str().into()))];
            if r.bool().ok()? {
                fields.push(("range", Tag::Float(r.f32().ok()?.to_bits())));
            }
            Some(Tag::compound(fields))
        }
        n => Some(Tag::String(
            builtin
                .get("minecraft:sound_event")?
                .name(n.checked_sub(1)?)?
                .into(),
        )),
    }
}
