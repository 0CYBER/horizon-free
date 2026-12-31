use super::*;

/// The saved `DataComponentPatch.CODEC` compound, or None when default.
/// A filled map's empty decorations equal its prototype (`Items.mapProperties`).
pub fn encode_components(stack: &ItemStack) -> Option<Tag> {
    encode_saved_components(stack, false)
}

/// Only a saved item record propagates its disk scope to nested item records.
pub(crate) fn encode_saved_components(stack: &ItemStack, disk: bool) -> Option<Tag> {
    encode_stack_components(stack, true, disk)
}

/// Encode the extra patch for a snapshot whose typed scalar already carries damage.
/// This uses the same component codec and canonicalization as persistent stacks.
pub fn encode_extra_components(stack: &ItemStack) -> Option<Tag> {
    encode_stack_components(stack, false, false)
}

fn encode_stack_components(stack: &ItemStack, include_damage: bool, disk: bool) -> Option<Tag> {
    let mut components =
        components_tag_inner(stack.damage, stack.data(), include_damage, disk, false)?;
    // The saved patch is the decoded values re-encoded by their codecs:
    // typed numbers and omitted defaults, whatever spelling the stack held.
    if let Tag::Compound(entries) = components.clone() {
        components = canonical_saved_components(entries);
    }
    if let Some(tracker) = components.get_mut("minecraft:lodestone_tracker") {
        canonical_lodestone_tracker(tracker);
    }
    if let Some(key) = elided_prototype_key(&stack.item)
        && components
            .get(key)
            .is_some_and(|value| is_prototype_patch(key, value))
        && let Tag::Compound(entries) = &mut components
    {
        entries.remove(&JavaString::from(key));
        if entries.is_empty() {
            return None;
        }
    }
    Some(components)
}

/// LodestoneTracker.CODEC uses true when tracked is omitted.
fn canonical_lodestone_tracker(tracker: &mut Tag) {
    if let Tag::Compound(fields) = tracker {
        let tracked = JavaString::from("tracked");
        if fields.get(&tracked) == Some(&Tag::Byte(1)) {
            fields.remove(&tracked);
        }
    }
}

// These saved patches are redundant for their vanilla item prototypes.
pub(super) fn elided_prototype_key(item: &str) -> Option<&'static str> {
    match item {
        "minecraft:filled_map" => Some("minecraft:map_decorations"),
        "minecraft:enchanted_book" => Some("minecraft:stored_enchantments"),
        "minecraft:writable_book" => Some("minecraft:writable_book_content"),
        "minecraft:beehive" | "minecraft:bee_nest" => Some("minecraft:block_state"),
        _ if has_empty_banner_patterns_prototype(item) => Some("minecraft:banner_patterns"),
        _ => None,
    }
}

/// `Items.BANNER` and `Items.SHIELD` both have `BannerPatternLayers.EMPTY`.
fn has_empty_banner_patterns_prototype(item: &str) -> bool {
    item == "minecraft:shield"
        || item
            .strip_prefix("minecraft:")
            .and_then(|id| id.strip_suffix("_banner"))
            .is_some_and(|color| horizon_mod_package::content::DYE_COLORS.contains(&color))
}

pub(super) fn is_prototype_patch(key: &str, value: &Tag) -> bool {
    if key == "minecraft:banner_patterns" {
        return matches!(value, Tag::List(layers) if layers.is_empty());
    }
    let Tag::Compound(entries) = value else {
        return false;
    };
    // Items.WRITABLE_BOOK starts with WritableBookContent.EMPTY. Its codec
    // defaults omitted pages to an empty list.
    if key == "minecraft:writable_book_content" {
        return entries.is_empty()
            || (entries.len() == 1
                && matches!(value.get("pages"), Some(Tag::List(pages)) if pages.is_empty()));
    }
    if key == "minecraft:block_state" {
        entries.len() == 1
            && matches!(value.get("honey_level"), Some(Tag::String(level)) if level.to_string_lossy() == "0")
    } else {
        entries.is_empty()
    }
}

/// Normalize equivalent representations directly so a lossy codec cannot hide a change.
pub(super) fn normalize_saved_stack(stack: &mut ItemStack) {
    let canonical_id = |id: &mut Arc<str>| {
        if let Ok(parsed) = horizon_core::identifier::Identifier::parse(id) {
            *id = parsed.to_string().into();
        }
    };
    canonical_id(&mut stack.item);
    let Some(data) = stack.extra.as_mut().map(Arc::make_mut) else {
        return;
    };
    data.wire = Wire::default();
    data.map_post_processing = None;
    if let Some(potion) = &mut data.potion {
        *potion = Arc::from(horizon_world::datafix::dynamic::namespaced(potion).as_str());
    }
    for (id, _) in &mut data.stew_effects {
        *id = Arc::from(horizon_world::datafix::dynamic::namespaced(id).as_str());
    }
    data.custom_name = data.custom_name.take().map(collapsed_text);
    for (id, _) in data
        .enchantments
        .iter_mut()
        .chain(&mut data.stored_enchantments)
    {
        canonical_id(id);
    }
    for (key, value) in &mut data.potion_extra {
        if key == "custom_effects"
            && let Tag::List(effects) = value
        {
            // `canon_mob_effect` resolves the icon from `show_particles`
            // itself, in whatever tag type it was spelled.
            effects.iter_mut().for_each(|e| *e = canon_mob_effect(e));
        } else if key == "custom_color"
            && let Some(color) = crate::properties::component_int(value)
        {
            // The saved form is an int tag (`int_field` in the potion
            // contents codec form); compare in that form.
            *value = Tag::Int(color);
        }
    }
    // The saved patch re-encodes modelled raws as their codecs write them;
    // a reloaded stack's raw is that form, so compare in that form too.
    // The typed value is re-parsed from the canonical raw, so ids and
    // sounds the codec namespaces do not stay bare beside it.
    if let Some(consumable) = &mut data.consumable {
        let consumable = Arc::make_mut(consumable);
        consumable.raw = canonical_component_value("minecraft:consumable", &consumable.raw);
        if let Some(reparsed) = ConsumableComponent::new(consumable.raw.clone()) {
            *consumable = Arc::unwrap_or_clone(reparsed);
        }
    }
    if let Some(kinetic) = &mut data.kinetic_weapon {
        *kinetic = crate::kinetic_weapon::KineticComponent::new(canonical_component_value(
            "minecraft:kinetic_weapon",
            kinetic.raw(),
        ));
    }
    data.potion_extra.sort_by(|a, b| a.0.cmp(&b.0));
    // A caller that set the raw pages directly may have left a filtered list
    // for other pages: keep one entry per page, none when all are unfiltered.
    let writable_pages = data.writable_pages.len();
    data.writable_filtered =
        normalized_writable_filtered(std::mem::take(&mut data.writable_filtered), writable_pages);
    if let Some(book) = &mut data.written {
        if book.page_tags.is_empty() {
            book.page_tags = book
                .pages
                .iter()
                .map(|page| Tag::String(page.as_str().into()))
                .collect();
        } else {
            book.page_tags = book.page_tags.iter().map(plain_component).collect();
        }
    }
    elide_prototype_fireworks(&stack.item, data);
    if data.pot_decorations.as_deref().is_some_and(all_bricks) {
        data.pot_decorations = None;
    }
    for nested in data
        .container
        .iter_mut()
        .map(|(_, stack)| stack)
        .chain(&mut data.charged)
        .chain(&mut data.bundle_contents)
        .chain(
            data.pot_decorations
                .iter_mut()
                .flat_map(|sides| sides.iter_mut().flatten()),
        )
    {
        normalize_saved_stack(nested);
    }
    if let Some(key) = elided_prototype_key(&stack.item) {
        data.other
            .retain(|(id, value)| id != key || !is_prototype_patch(key, value));
    }
    for (key, value) in &mut data.other {
        *value = canonical_component_value(key, value);
        match key.as_str() {
            "minecraft:map_decorations" => *value = canonical_other_component(key, value),
            "minecraft:minimum_attack_charge" | "minecraft:potion_duration_scale" => {
                canonical_float_tag(value);
            }
            // The save elides these codec defaults; comparison must see the
            // same forms or a reloaded stack would not match the saved one.
            "minecraft:death_protection" | "minecraft:attribute_modifiers" => {
                *value = canonical_other_component(key, value);
                crate::item_nbt::canonicalize_component_for_comparison(key, value);
            }
            "minecraft:lodestone_tracker" => canonical_lodestone_tracker(value),
            "minecraft:food" | "minecraft:use_cooldown" | "minecraft:tool" => {
                canonical_nested_number_tags(key, value);
            }
            _ => crate::item_nbt::canonicalize_component_for_comparison(key, value),
        }
    }
    // The typed death-protection effects are parsed from the raw in
    // `other`; re-parse them from its canonical form, as the consumable
    // above, so namespaced ids and sounds do not stay bare beside it.
    let death_raw = data
        .other
        .iter()
        .find(|(key, _)| key == "minecraft:death_protection")
        .map(|(_, value)| value.clone());
    if let Some(raw) = death_raw
        && let Ok(effects) = crate::items::parse_death_effects(&consume_effects_json(&raw))
    {
        data.death_protection = Some(Arc::new(effects));
    }
    data.other.sort_by(|a, b| a.0.cmp(&b.0));
    stack.tidy();
}

/// Saved patch with the loaded item's prototype available.
/// Context-free callers and the live `components_tag` view stay unchanged.
pub fn encode_components_with_items(stack: &ItemStack, items: &crate::items::Items) -> Option<Tag> {
    let mut components = encode_saved_components(stack, horizon_core::provenance::in_disk_codec())?;
    // `PatchedDataComponentMap` holds no value equal to the item's prototype
    // (`applyPatch` on the way in, `set` after): the saved patch against the
    // loaded prototype drops them all, removals of components it lacks too.
    if let Some(prototype) = items.component_defaults.get(&*stack.item)
        && let Tag::Compound(entries) = &mut components
    {
        prototype_patch_for_item(&stack.item, entries, prototype);
        return (!entries.is_empty()).then_some(Tag::Compound(entries.clone()));
    }
    let Some(prototype) = items.get(&stack.item) else {
        return Some(components);
    };
    // PatchedDataComponentMap.set removes values equal to the prototype.
    let same_stack_size = prototype
        .components
        .iter()
        .any(|id| id == "minecraft:max_stack_size")
        && matches!(components.get("minecraft:max_stack_size"), Some(Tag::Int(size))
            if *size > 0 && *size as u32 == prototype.max_stack);
    // A durable prototype carries DAMAGE 0 (`Item.Properties.durability`), so the
    // explicit zero `components_tag` keeps for a stack-declared MAX_DAMAGE equals it.
    // A pack's MAX_DAMAGE-only or pre-damaged prototype has no such value.
    let same_damage = prototype.damage == 0
        && prototype
            .components
            .iter()
            .any(|id| id == "minecraft:damage")
        && matches!(components.get("minecraft:damage"), Some(Tag::Int(0)));
    if let Tag::Compound(entries) = &mut components {
        if same_stack_size {
            entries.remove(&JavaString::from("minecraft:max_stack_size"));
        }
        if same_damage {
            entries.remove(&JavaString::from("minecraft:damage"));
        }
        if entries.is_empty() {
            return None;
        }
    }
    Some(components)
}
/// `encode_components` from the damage value and extra components.
pub fn components_tag(damage: u32, data: Option<&StackData>) -> Option<Tag> {
    components_tag_inner(damage, data, true, false, true)
}

pub(super) fn components_tag_inner(
    damage: u32,
    data: Option<&StackData>,
    include_damage: bool,
    disk: bool,
    live: bool,
) -> Option<Tag> {
    let template = |stack: &ItemStack| template_tag(stack, disk, live);
    let mut entries: Vec<(&str, Tag)> = Vec::new();
    // Explicit damage patches survive even at zero; a custom max damage can
    // also make its saved zero meaningful.
    if include_damage
        && (damage > 0
            || data.is_some_and(|data| {
                data.damage_set
                    || (data.explicit_zero_damage && data.other("minecraft:max_damage").is_some())
            }))
    {
        entries.push(("minecraft:damage", Tag::Int(damage as i32)));
    }
    if let Some(d) = data {
        if !d.enchantments.is_empty() {
            entries.push(("minecraft:enchantments", levels_tag(&d.enchantments)));
        }
        if !d.stored_enchantments.is_empty() {
            entries.push((
                "minecraft:stored_enchantments",
                levels_tag(&d.stored_enchantments),
            ));
        }
        if d.repair_cost > 0 {
            entries.push(("minecraft:repair_cost", Tag::Int(d.repair_cost as i32)));
        }
        if let Some(name) = &d.custom_name {
            entries.push(("minecraft:custom_name", name.clone()));
        }
        if let Some(consumable) = &d.consumable {
            entries.push(("minecraft:consumable", consumable.raw.clone()));
        }
        if let Some(kinetic) = &d.kinetic_weapon {
            entries.push(("minecraft:kinetic_weapon", kinetic.raw().clone()));
        }
        if d.potion.is_some() || !d.potion_extra.is_empty() {
            let potion = d
                .potion
                .as_ref()
                .map(|p| ("potion", Tag::String((&**p).into())));
            let extra = d.potion_extra.iter().map(|(k, v)| (k.as_str(), v.clone()));
            entries.push((
                "minecraft:potion_contents",
                Tag::compound(potion.into_iter().chain(extra)),
            ));
        }
        if let Some(trim) = &d.trim {
            entries.push(("minecraft:trim", trim::to_nbt(trim)));
        }
        if let Some(id) = d.map_id {
            entries.push(("minecraft:map_id", Tag::Int(id)));
        }
        if !d.banner_patterns.is_empty() {
            entries.push((
                "minecraft:banner_patterns",
                crate::banner_layer::layers_to_nbt(&d.banner_patterns),
            ));
        }
        if let Some(color) = &d.base_color {
            entries.push(("minecraft:base_color", Tag::String((&**color).into())));
        }
        // Filterable values are saved as {raw: ..}, with the filtered half
        // alongside when a page has one (`Filterable.codec`'s record form).
        let raw = |t: Tag| Tag::compound([("raw", t)]);
        if !d.writable_pages.is_empty() {
            let pages = d
                .writable_pages
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let raw = raw(Tag::String(p.as_str().into()));
                    match writable_filtered_at(&d.writable_filtered, i) {
                        Some(filtered) => Tag::compound([
                            ("raw", Tag::String(p.as_str().into())),
                            ("filtered", Tag::String(filtered.into())),
                        ]),
                        None => raw,
                    }
                })
                .collect();
            entries.push((
                "minecraft:writable_book_content",
                Tag::compound([("pages", Tag::List(pages))]),
            ));
        }
        if let Some(w) = &d.written {
            entries.push(("minecraft:written_book_content", written_book_tag(w)));
        }
        if let Some((flight, explosions)) = &d.fireworks {
            let mut fields = Vec::new();
            if *flight != 0 {
                fields.push(("flight_duration", Tag::Byte(*flight as i8)));
            }
            if !explosions.is_empty() {
                fields.push((
                    "explosions",
                    Tag::List(explosions.iter().map(explosion_tag).collect()),
                ));
            }
            entries.push(("minecraft:fireworks", Tag::compound(fields)));
        }
        if let Some(e) = &d.firework_explosion {
            entries.push(("minecraft:firework_explosion", explosion_tag(e)));
        }
        if let Some(color) = d.dyed_color {
            entries.push(("minecraft:dyed_color", Tag::Int(color)));
        }
        if let Some(sides) = &d.pot_decorations {
            let mut sherds = Vec::new();
            for (name, side) in ["back", "left", "right", "front"].iter().zip(sides.iter()) {
                if let Some(stack) = side {
                    sherds.push((*name, template(stack)));
                }
            }
            entries.push(("minecraft:pot_decorations", Tag::compound(sherds)));
        }
        if !d.bundle_contents.is_empty() {
            entries.push((
                "minecraft:bundle_contents",
                Tag::List(d.bundle_contents.iter().map(template).collect()),
            ));
        }
        if !d.stew_effects.is_empty() {
            entries.push((
                "minecraft:suspicious_stew_effects",
                Tag::List(
                    d.stew_effects
                        .iter()
                        .map(|(id, duration)| {
                            // The codec leaves out the default duration (160).
                            let mut e = vec![("id", Tag::String((&**id).into()))];
                            if *duration != 160 {
                                e.push(("duration", Tag::Int(*duration)));
                            }
                            Tag::compound(e)
                        })
                        .collect(),
                ),
            ));
        }
        // minecraft:map_post_processing is transient: ItemStack.CODEC never
        // saves it (only the network carries it).
        if !d.charged.is_empty() {
            entries.push((
                "minecraft:charged_projectiles",
                Tag::List(d.charged.iter().map(template).collect()),
            ));
        }
        if d.ominous_banner {
            let layer = |pattern: &str, color: &str| {
                Tag::compound([
                    (
                        "pattern",
                        Tag::String(format!("minecraft:{pattern}").as_str().into()),
                    ),
                    ("color", Tag::String(color.into())),
                ])
            };
            entries.push((
                "minecraft:banner_patterns",
                Tag::List(OMINOUS_LAYERS.iter().map(|(p, c)| layer(p, c)).collect()),
            ));
            if d.other("minecraft:tooltip_display").is_none() {
                entries.push(("minecraft:tooltip_display", ominous_tooltip_display()));
            }
            entries.push((
                "minecraft:item_name",
                Tag::compound([(
                    "translate",
                    Tag::String("block.minecraft.ominous_banner".into()),
                )]),
            ));
            entries.push(("minecraft:rarity", Tag::String("uncommon".into())));
        }
        if let Some(a) = d.ominous_amplifier {
            entries.push(("minecraft:ominous_bottle_amplifier", Tag::Int(i32::from(a))));
        }
        if !d.container.is_empty() {
            let slots = d
                .container
                .iter()
                .map(|(slot, stack)| {
                    Tag::compound([
                        ("slot", Tag::Int(i32::from(*slot))),
                        ("item", template(stack)),
                    ])
                })
                .collect();
            entries.push(("minecraft:container", Tag::List(slots)));
        }
    }
    let mut out: horizon_core::nbt::Compound = entries
        .into_iter()
        .map(|(k, v)| (JavaString::from(k), v))
        .collect();
    if let Some(d) = data {
        for (k, v) in &d.other {
            out.entry(JavaString::from(k.as_str()))
                .or_insert_with(|| canonical_other_component(k, v));
        }
    }
    (!out.is_empty()).then_some(Tag::Compound(out))
}
