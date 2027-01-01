use super::*;

/// The ASCII bytes of an NBT key, in `buf`. Every component ID is ASCII; a key
/// with any other unit cannot be one of them and needs no comparison.
fn ascii_key<'a>(key: &JavaString, buf: &'a mut [u8; 64]) -> Option<&'a str> {
    let units = &key.0;
    if units.len() > buf.len() {
        return None;
    }
    for (slot, &unit) in buf.iter_mut().zip(units) {
        if unit > 0x7f {
            return None;
        }
        *slot = unit as u8;
    }
    std::str::from_utf8(&buf[..units.len()]).ok()
}
/// The saved tags of the component IDs `decode_components` models, found in one
/// pass over the compound. Reading them one at a time built a key and walked the
/// tree for every ID, present or not, and most items carry one or two.
#[derive(Default)]
struct Seen<'a> {
    damage: Option<&'a Tag>,
    potion_contents: Option<&'a Tag>,
    enchantments: Option<&'a Tag>,
    stored_enchantments: Option<&'a Tag>,
    repair_cost: Option<&'a Tag>,
    custom_name: Option<&'a Tag>,
    map_id: Option<&'a Tag>,
    banner_patterns: Option<&'a Tag>,
    base_color: Option<&'a Tag>,
    writable_book_content: Option<&'a Tag>,
    written_book_content: Option<&'a Tag>,
    fireworks: Option<&'a Tag>,
    firework_explosion: Option<&'a Tag>,
    dyed_color: Option<&'a Tag>,
    pot_decorations: Option<&'a Tag>,
    bundle_contents: Option<&'a Tag>,
    suspicious_stew: Option<&'a Tag>,
    map_post_processing: Option<&'a Tag>,
    charged_projectiles: Option<&'a Tag>,
    container: Option<&'a Tag>,
    item_name: Option<&'a Tag>,
    amplifier: Option<&'a Tag>,
    trim: Option<&'a Tag>,
}
impl<'a> Seen<'a> {
    fn read(c: &'a Tag) -> Self {
        let Tag::Compound(map) = c else {
            return Self::default();
        };
        let mut seen = Self::default();
        let mut buf = [0u8; 64];
        for (key, value) in map {
            match ascii_key(key, &mut buf) {
                Some("minecraft:damage") => seen.damage = Some(value),
                Some("minecraft:potion_contents") => seen.potion_contents = Some(value),
                Some("minecraft:enchantments") => seen.enchantments = Some(value),
                Some("minecraft:stored_enchantments") => seen.stored_enchantments = Some(value),
                Some("minecraft:repair_cost") => seen.repair_cost = Some(value),
                Some("minecraft:custom_name") => seen.custom_name = Some(value),
                Some("minecraft:map_id") => seen.map_id = Some(value),
                Some("minecraft:banner_patterns") => seen.banner_patterns = Some(value),
                Some("minecraft:base_color") => seen.base_color = Some(value),
                Some("minecraft:writable_book_content") => seen.writable_book_content = Some(value),
                Some("minecraft:written_book_content") => seen.written_book_content = Some(value),
                Some("minecraft:fireworks") => seen.fireworks = Some(value),
                Some("minecraft:firework_explosion") => seen.firework_explosion = Some(value),
                Some("minecraft:dyed_color") => seen.dyed_color = Some(value),
                Some("minecraft:pot_decorations") => seen.pot_decorations = Some(value),
                Some("minecraft:bundle_contents") => seen.bundle_contents = Some(value),
                Some("minecraft:suspicious_stew_effects") => seen.suspicious_stew = Some(value),
                Some("minecraft:map_post_processing") => seen.map_post_processing = Some(value),
                Some("minecraft:charged_projectiles") => seen.charged_projectiles = Some(value),
                Some("minecraft:container") => seen.container = Some(value),
                Some("minecraft:item_name") => seen.item_name = Some(value),
                Some("minecraft:ominous_bottle_amplifier") => seen.amplifier = Some(value),
                Some("minecraft:trim") => seen.trim = Some(value),
                _ => {}
            }
        }
        seen
    }
}
/// Damage and extra components from a stack's `components` compound.
pub fn decode_components(components: Option<&Tag>) -> (u32, Option<Arc<StackData>>) {
    decode_component_patch(components, None, false)
}

fn decode_component_patch(
    components: Option<&Tag>,
    item: Option<&str>,
    disk: bool,
) -> (u32, Option<Arc<StackData>>) {
    let Some(c) = components else {
        return (0, None);
    };
    // A patch written by hand (command SNBT, a nested template's
    // `components`) may abbreviate `minecraft:`; vanilla's patch-key codec
    // parses the key as an identifier with the default namespace, so
    // `{max_stack_size:32}` is `minecraft:max_stack_size`. Saved and wire
    // patches always carry the namespace and are left untouched.
    let normalized;
    let c = match c {
        Tag::Compound(map)
            if map.keys().any(|k| {
                let key = k.to_string_lossy();
                let id = key.strip_prefix('!').unwrap_or(&key);
                !id.is_empty() && horizon_world::datafix::dynamic::namespaced(id) != id
            }) =>
        {
            normalized = Tag::Compound(
                map.iter()
                    .map(|(k, v)| {
                        let key = k.to_string_lossy();
                        let (bang, id) = match key.strip_prefix('!') {
                            Some(rest) => ("!", rest),
                            None => ("", key.as_str()),
                        };
                        let key = if id.is_empty() {
                            JavaString::from(key.as_str())
                        } else {
                            let id = horizon_world::datafix::dynamic::namespaced(id);
                            JavaString::from(format!("{bang}{id}").as_str())
                        };
                        (key, v.clone())
                    })
                    .collect(),
            );
            &normalized
        }
        other => other,
    };
    let seen = Seen::read(c);
    let template = |tag: &Tag| decode_template(tag, disk);
    // NbtOps.getNumberValue supplies a boxed number; Codec.INT truncates its value.
    let damage = horizon_world::datafix::dynamic::as_int(seen.damage, 0).max(0) as u32;
    let potion_contents = seen
        .potion_contents
        .map(|t| with_full_ids("minecraft:potion_contents", t));
    let potion = match &potion_contents {
        // `PotionContents.CODEC`: a bare string is the potion's id.
        Some(Tag::String(s)) => Some(Arc::from(horizon_world::datafix::dynamic::namespaced(
            &s.to_string_lossy(),
        ))),
        Some(t) => t
            .get("potion")
            .and_then(string)
            .map(|s| Arc::from(s.as_str())),
        None => None,
    };
    let potion_extra = match potion_contents {
        Some(Tag::Compound(map)) => map
            .into_iter()
            .filter(|(k, _)| k.to_string_lossy() != "potion")
            .map(|(k, v)| (k.to_string_lossy(), v))
            .collect(),
        _ => Vec::new(),
    };
    let (writable_pages, writable_filtered) = seen
        .writable_book_content
        .map_or_else(|| (Vec::new(), Vec::new()), writable_pages_from_tag);
    // Keep references until we know whether the raw fallback is needed.
    let mut unread_container_entries = Vec::new();
    let mut data = StackData {
        damage_set: damage == 0 && c.get("minecraft:damage").is_some(),
        enchantments: read_levels(c.get("minecraft:enchantments")),
        stored_enchantments: read_levels(c.get("minecraft:stored_enchantments")),
        repair_cost: c
            .get("minecraft:repair_cost")
            .and_then(int)
            .unwrap_or(0)
            .max(0) as u32,
        explicit_zero_damage: damage == 0 && c.get("minecraft:damage").is_some(),
        custom_name: c
            .get("minecraft:custom_name")
            .filter(|tag| read_text(tag).is_some())
            .cloned()
            .map(collapsed_text),
        potion,
        potion_extra,
        death_protection: c
            .get("minecraft:death_protection")
            .map(|raw| with_full_ids("minecraft:death_protection", raw))
            .and_then(|raw| crate::items::parse_death_effects(&consume_effects_json(&raw)).ok())
            .map(Arc::new),
        consumable: c
            .get("minecraft:consumable")
            .map(|raw| with_full_ids("minecraft:consumable", raw))
            .and_then(ConsumableComponent::new),
        kinetic_weapon: c
            .get("minecraft:kinetic_weapon")
            .map(|raw| with_full_ids("minecraft:kinetic_weapon", raw))
            .map(crate::kinetic_weapon::KineticComponent::new),
        map_id: seen.map_id.and_then(crate::properties::component_int),
        banner_patterns: crate::banner_layer::layers_from_nbt(c.get("minecraft:banner_patterns")),
        base_color: c
            .get("minecraft:base_color")
            .and_then(string)
            .map(|s| Arc::from(s.as_str())),
        writable_pages,
        writable_filtered,
        written: seen.written_book_content.map(written_book_from_tag),
        fireworks: seen.fireworks.map(|f| {
            let flight = f
                .get("flight_duration")
                .and_then(unsigned_byte_of)
                .unwrap_or(0);
            let explosions = match f.get("explosions") {
                Some(Tag::List(list)) => list.iter().map(explosion_from).collect(),
                _ => Vec::new(),
            };
            (flight, explosions)
        }),
        firework_explosion: seen.firework_explosion.map(explosion_from),
        dyed_color: seen
            .dyed_color
            .and_then(horizon_core::color::rgb_color_from_tag),
        pot_decorations: seen
            .pot_decorations
            .and_then(|p| {
                let Tag::Compound(_) = p else { return None };
                let side = |name: &str| match p.get(name) {
                    None => Some(None),
                    Some(value) => template(value).map(Some),
                };
                Some(Box::new([
                    side("back")?,
                    side("left")?,
                    side("right")?,
                    side("front")?,
                ]))
            })
            .filter(|sides| !all_bricks(sides)),
        bundle_contents: match seen.bundle_contents {
            Some(Tag::List(list)) => list.iter().filter_map(template).collect(),
            _ => Vec::new(),
        },
        stew_effects: match seen.suspicious_stew {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(|e| {
                    Some((
                        Arc::from(horizon_world::datafix::dynamic::namespaced(
                            &e.get("id").and_then(string)?,
                        )),
                        e.get("duration").and_then(int).unwrap_or(160) as i32,
                    ))
                })
                .collect(),
            _ => Vec::new(),
        },
        map_post_processing: match seen.map_post_processing {
            Some(Tag::String(s)) => Some(u8::from(s.to_string_lossy() != "lock")),
            Some(t) => int(t).map(|v| v.clamp(0, 1) as u8),
            None => None,
        },
        charged: match seen.charged_projectiles {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(|tag| crate::item_nbt::decode_item(tag, |_| None, disk))
                .collect(),
            _ => Vec::new(),
        },
        container: match seen.container {
            // `ItemContainerContents` is an indexed list: a repeated slot
            // overwrites the earlier entry, and `asSlots` writes the result in
            // slot order.
            Some(Tag::List(list)) => {
                let mut slots = BTreeMap::new();
                for entry in list {
                    let Some(slot) = entry.get("slot").and_then(int) else {
                        unread_container_entries.push(entry);
                        continue;
                    };
                    let Some(item) = entry.get("item").and_then(template) else {
                        unread_container_entries.push(entry);
                        continue;
                    };
                    let slot = slot.clamp(0, 255) as u8;
                    if item.is_empty() {
                        // `container` holds non-empty slots only; an air
                        // template clears the slot instead of being saved.
                        slots.remove(&slot);
                        continue;
                    }
                    slots.insert(slot, item);
                }
                slots.into_iter().collect()
            }
            _ => Vec::new(),
        },
        ominous_banner: seen
            .item_name
            .and_then(|n| n.get("translate"))
            .and_then(string)
            .as_deref()
            == Some("block.minecraft.ominous_banner")
            && matches!(
                seen.banner_patterns,
                Some(Tag::List(layers)) if layers.len() == OMINOUS_LAYERS.len()),
        ominous_amplifier: seen
            .amplifier
            .and_then(crate::properties::component_int)
            .filter(|v| (0..=4).contains(v))
            .map(|v| v as u8),
        trim: seen.trim.and_then(trim::from_nbt),
        bundle_selected: BundleSelected::default(),
        other: Vec::new(),
        wire: Wire::default(),
    };
    if let Tag::Compound(map) = c {
        for (k, v) in map {
            let key = k.to_string_lossy();
            // These modelled components can use a raw marker for an explicit
            // empty value. Do not keep one for the item's own prototype (or
            // confuse it with a `!` removal).
            if matches!(
                key.as_str(),
                "minecraft:banner_patterns" | "minecraft:writable_book_content"
            ) && item.and_then(elided_prototype_key) == Some(key.as_str())
                && is_prototype_patch(&key, v)
            {
                continue;
            }
            if MODELLED.contains(&key.as_str())
                && key != "minecraft:damage"
                && !data.sets_component(&key)
            {
                // Preserve an explicit empty list and any unreadable entries.
                // Successfully decoded entries (including slot clears) stay out.
                let value = if key == "minecraft:container" && matches!(v, Tag::List(_)) {
                    Tag::List(unread_container_entries.drain(..).cloned().collect())
                } else {
                    canonical_other_component(&key, v)
                };
                data.other.push((key.clone(), value));
            }
            let ominous_part = data.ominous_banner
                && (matches!(key.as_str(), "minecraft:item_name" | "minecraft:rarity")
                    || (key == "minecraft:tooltip_display"
                        && with_full_ids(&key, v) == ominous_tooltip_display()));
            // An explicitly empty stored_enchantments still counts as present
            // (`ItemStack.has`); the list is modelled, so keep a marker.
            if key == "minecraft:stored_enchantments"
                && data.stored_enchantments.is_empty()
                && matches!(v, Tag::Compound(_))
            {
                data.other
                    .push((key, Tag::compound(Vec::<(&str, Tag)>::new())));
            } else if !MODELLED.contains(&key.as_str()) && !ominous_part {
                let value = canonical_other_component(&key, v);
                data.other.push((key, value));
            }
        }
        data.other.sort_by(|a, b| a.0.cmp(&b.0));
    }
    (damage, (!data.is_empty()).then(|| Arc::new(data)))
}

/// `decode_components` with the item id known, so a component value equal to
/// the item's prototype is left out the way `PatchedDataComponentMap.applyPatch`
/// leaves it out of the patch.
pub fn decode_components_for_item(
    item: &str,
    components: Option<&Tag>,
) -> (u32, Option<Arc<StackData>>) {
    decode_stack_components(item, components, false)
}

pub(crate) fn decode_stack_components(
    item: &str,
    components: Option<&Tag>,
    disk: bool,
) -> (u32, Option<Arc<StackData>>) {
    let (damage, mut extra) = decode_component_patch(components, Some(item), disk);
    if let Some(data) = extra.as_mut().map(Arc::make_mut) {
        elide_prototype_fireworks(item, data);
        if data.is_empty() {
            extra = None;
        }
    }
    (damage, extra)
}
