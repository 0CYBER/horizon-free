use super::*;

/// A saved stack as the game that owns `prototypes` takes it in (`ItemStack.CODEC`
/// decodes through `applyPatch`): [`drop_prototype_values`] against its item's prototype.
/// True when something left the patch.
pub fn clean_stack(stack: &mut ItemStack, prototypes: &ItemPrototypes) -> bool {
    prototypes
        .get(&*stack.item)
        .is_some_and(|prototype| drop_prototype_values(stack, prototype))
}

/// [`clean_stack`] on each of `stacks`; true when one changed.
pub fn clean_stacks<'a>(
    stacks: impl IntoIterator<Item = &'a mut ItemStack>,
    prototypes: &ItemPrototypes,
) -> bool {
    stacks.into_iter().fold(false, |changed, stack| {
        clean_stack(stack, prototypes) | changed
    })
}

/// `PatchedDataComponentMap.applyPatch` and `set`: a component whose value
/// equals the item's `prototype` (`Items::component_defaults`) is no part of
/// the stack's patch, nor is the removal of a component it lacks. Differing
/// values and removals of its own components stay. Call this where a
/// stack is built with the item registry at hand. The context-free codecs
/// have no prototype to compare against. True when something left the patch.
pub fn drop_prototype_values(
    stack: &mut ItemStack,
    prototype: &horizon_core::nbt::Compound,
) -> bool {
    let Some(Tag::Compound(mut patch)) = components_tag(stack.damage, stack.data()) else {
        return false;
    };
    if !prototype_patch_for_item(&stack.item, &mut patch, prototype) {
        return false;
    }
    let old = stack.extra.take();
    let patch = (!patch.is_empty()).then_some(Tag::Compound(patch));
    (stack.damage, stack.extra) = decode_components_for_item(&stack.item, patch.as_ref());
    // Runtime-only state is not part of the saved patch.
    if let Some(old) = old
        && (old.map_post_processing.is_some()
            || old.bundle_selected.0 != BundleSelected::default().0)
    {
        let data = stack.data_mut();
        data.map_post_processing = old.map_post_processing;
        data.bundle_selected = old.bundle_selected;
    }
    true
}

/// The scale `potion_duration_scale()` falls back to with no patch entry:
/// the vanilla per-item default, whatever a pack prototype says.
pub(super) fn vanilla_potion_duration_scale(item: &str) -> f32 {
    match item {
        "minecraft:tipped_arrow" => 0.125,
        "minecraft:lingering_potion" => 0.25,
        _ => 1.0,
    }
}
pub(super) fn potion_scale_differs_from_vanilla(item: &str, value: &Tag) -> bool {
    crate::properties::component_float(value)
        .is_some_and(|f| f.to_bits() != vanilla_potion_duration_scale(item).to_bits())
}
fn potion_scale_to_keep(item: &str, patch: &horizon_core::nbt::Compound) -> Option<Tag> {
    patch
        .get(&JavaString::from("minecraft:potion_duration_scale"))
        .filter(|value| potion_scale_differs_from_vanilla(item, value))
        .cloned()
}
/// [`prototype_patch`] for one item, keeping an explicit
/// `potion_duration_scale` that differs from the vanilla fallback: a pack
/// prototype may carry that same value, but the reader restores the
/// vanilla fallback, not the pack's, when the patch entry is gone.
pub(crate) fn prototype_patch_for_item(
    item: &str,
    patch: &mut horizon_core::nbt::Compound,
    prototype: &horizon_core::nbt::Compound,
) -> bool {
    let before = patch.clone();
    let keep = potion_scale_to_keep(item, patch);
    prototype_patch(patch, prototype);
    if let Some(value) = keep {
        patch.insert(JavaString::from("minecraft:potion_duration_scale"), value);
    }
    *patch != before
}

/// The `applyPatch` rule on a saved patch: drop each value equal to the
/// prototype's, and each removal of a component the prototype lacks. True
/// when something was dropped.
pub fn prototype_patch(
    patch: &mut horizon_core::nbt::Compound,
    prototype: &horizon_core::nbt::Compound,
) -> bool {
    let before = patch.len();
    patch.retain(|key, value| keep_patch_entry(key, value, Some(prototype)));
    patch.len() != before
}

fn keep_patch_entry(
    key: &JavaString,
    value: &Tag,
    prototype: Option<&horizon_core::nbt::Compound>,
) -> bool {
    let id = key.to_string_lossy();
    if let Some(removed) = id.strip_prefix('!') {
        return prototype.is_some_and(|p| p.contains_key(&JavaString::from(removed)));
    }
    prototype
        .and_then(|p| p.get(key))
        .is_none_or(|default| !same_component_value(&id, value, default))
}

/// `ItemStack.applyComponentsAndValidate`: commit a patch only when the
/// resulting components and the original count pass `validateStrict`. True when it did.
pub fn apply_components_and_validate(
    stack: &mut ItemStack,
    patch: &horizon_core::nbt::Compound,
    items: &crate::items::Items,
) -> bool {
    let Ok(patch) = component_values::decode_live_patch(patch, &items.component_registry) else {
        return false;
    };
    let prototype = items.component_defaults.get(&*stack.item);
    let mut merged = match components_tag(stack.damage, stack.data()) {
        Some(Tag::Compound(components)) => components,
        _ => Default::default(),
    };
    let replaces_bundle = patch.contains_key(&JavaString::from("minecraft:bundle_contents"))
        || patch.contains_key(&JavaString::from("!minecraft:bundle_contents"));
    let replaces_post_processing = patch
        .contains_key(&JavaString::from("minecraft:map_post_processing"))
        || patch.contains_key(&JavaString::from("!minecraft:map_post_processing"));
    for (key, value) in patch {
        let id = key.to_string_lossy();
        let opposite = match id.strip_prefix('!') {
            Some(id) => JavaString::from(id),
            None => JavaString::from(format!("!{id}").as_str()),
        };
        merged.remove(&opposite);
        if keep_patch_entry(&key, &value, prototype)
            || (id == "minecraft:potion_duration_scale"
                && potion_scale_differs_from_vanilla(&stack.item, &value))
        {
            merged.insert(key, value);
        } else {
            merged.remove(&key);
        }
    }
    let tag = Tag::Compound(merged);
    let (damage, extra) = decode_components_for_item(&stack.item, Some(&tag));
    let mut candidate = ItemStack {
        item: stack.item.clone(),
        count: stack.count,
        damage,
        extra,
        stack_id: stack.stack_id,
    };
    if let Some(old) = stack.data() {
        if let Some(post_processing) = old.map_post_processing
            && !replaces_post_processing
        {
            candidate.data_mut().map_post_processing = Some(post_processing);
        }
        if old.bundle_selected.0 != BundleSelected::default().0 && !replaces_bundle {
            candidate.data_mut().bundle_selected = old.bundle_selected;
        }
    }
    let valid = validate_strict(&candidate, items);
    if valid {
        *stack = candidate;
    }
    valid
}

/// `ItemStack.validateComponents`' contained-stack rules, in vanilla's
/// order: `minecraft:container` sizes (in slot order, as
/// `ItemContainerContents.nonEmptyItems` iterates them),
/// `minecraft:bundle_contents` sizes then its weight,
/// `minecraft:charged_projectiles` sizes. The message is vanilla's
/// (`ItemStack.validateContainedItemSizes`, and
/// `BundleContents.computeContentWeight`'s overflow error). Only the
/// immediate templates are checked: `ItemStackTemplate.create` validates
/// a child when the template becomes a stack.
pub fn strict_contained_violation(
    stack: &ItemStack,
    items: &crate::items::Items,
) -> Option<String> {
    let data = stack.data()?;
    let oversized = |child: &ItemStack| {
        let max = child.max_stack_size(items);
        (child.count > max).then(|| {
            format!(
                "Item stack with count of {} was larger than maximum: {}",
                child.count, max
            )
        })
    };
    let mut slots: Vec<&(u8, ItemStack)> = data.container.iter().collect();
    slots.sort_by_key(|(slot, _)| *slot);
    for (_, child) in slots {
        if let Some(message) = oversized(child) {
            return Some(message);
        }
    }
    for child in &data.bundle_contents {
        if let Some(message) = oversized(child) {
            return Some(message);
        }
    }
    if !crate::bundle::valid_contents_weight(items, &data.bundle_contents) {
        return Some("Excessive total bundle weight".to_owned());
    }
    for child in &data.charged {
        if let Some(message) = oversized(child) {
            return Some(message);
        }
    }
    None
}

/// `ItemStack.validateStrict`: check the effective size, durability and
/// contained stacks before accepting an edited stack.
pub(super) fn validate_strict(stack: &ItemStack, items: &crate::items::Items) -> bool {
    let max = stack.max_stack_size(items);
    stack.count <= max
        && (max <= 1 || !stack.carries_component(items.get(&stack.item), "minecraft:max_damage"))
        && strict_contained_violation(stack, items).is_none()
}

/// Whether two values of component `key` are equal as its codec reads them.
/// The scalar number components decode with `Codec.INT` / `Codec.FLOAT`
/// (`Number.intValue`, `floatValue`): a loaded prototype keeps JSON's
/// narrowest tag (`250` is a short) and `250.5f` decodes to 250. The break
/// sound's registry reference accepts the default namespace and `use_effects`
/// compares decoded fields. Other components compare as their codecs save
/// them ([`canonical_component_value`]).
pub fn same_component_value(key: &str, a: &Tag, b: &Tag) -> bool {
    let int = |tag: &Tag| match tag {
        Tag::Byte(v) => Some(i32::from(*v)),
        Tag::Short(v) => Some(i32::from(*v)),
        Tag::Int(v) => Some(*v),
        // Java's `long.intValue` wraps; `(int)` of a float or double saturates.
        Tag::Long(v) => Some(*v as i32),
        Tag::Float(bits) => Some(f32::from_bits(*bits) as i32),
        Tag::Double(bits) => Some(f64::from_bits(*bits) as i32),
        _ => None,
    };
    let float = |tag: &Tag| match tag {
        Tag::Float(bits) => Some(f32::from_bits(*bits)),
        Tag::Double(bits) => Some(f64::from_bits(*bits) as f32),
        Tag::Long(v) => Some(*v as f32),
        _ => int(tag).map(|v| v as f32),
    };
    match key {
        "minecraft:damage"
        | "minecraft:max_damage"
        | "minecraft:max_stack_size"
        | "minecraft:repair_cost"
        | "minecraft:map_id"
        | "minecraft:ominous_bottle_amplifier" => {
            matches!((int(a), int(b)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:minimum_attack_charge" => {
            matches!((float(a), float(b)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:potion_duration_scale" => {
            a == b
                || matches!((float(a), float(b)), (Some(a), Some(b)) if a.to_bits() == b.to_bits())
        }
        "minecraft:food"
        | "minecraft:use_cooldown"
        | "minecraft:tool"
        | "minecraft:attribute_modifiers"
        | "minecraft:potion_contents" => {
            if a == b {
                return true;
            }
            let (mut a, mut b) = (a.clone(), b.clone());
            canonical_nested_number_tags(key, &mut a);
            canonical_nested_number_tags(key, &mut b);
            a == b || canonical_component_value(key, &a) == canonical_component_value(key, &b)
        }
        "minecraft:break_sound" => a == b || component_values::identifier_equal(Some(a), Some(b)),
        "minecraft:use_effects" => matches!(
            (ingredient_components::use_effects(a), ingredient_components::use_effects(b)),
            (Ok(a), Ok(b)) if a == b
        ),
        // Equal as the codec reads them: a double where the prototype holds
        // a float, a spelled-out default, or a one-element holder list are
        // the same value once both sides save alike.
        _ => canonical_component_value(key, a) == canonical_component_value(key, b),
    }
}

/// The stack's effective components (`ItemStack.getComponents`): the
/// prototype with the stack's patch over it, its removals taken out.
pub fn effective_components(
    stack: &ItemStack,
    prototype: Option<&horizon_core::nbt::Compound>,
) -> horizon_core::nbt::Compound {
    let mut components = prototype.cloned().unwrap_or_default();
    if let Some(Tag::Compound(patch)) = encode_components(stack) {
        for (key, value) in patch {
            match key.to_string_lossy().strip_prefix('!') {
                Some(removed) => {
                    components.remove(&JavaString::from(removed));
                }
                None => {
                    components.insert(key, value);
                }
            }
        }
    }
    components
}

/// `PatchedDataComponentMap.applyPatch` leaves a component out of the patch
/// when it equals the item prototype. `Items.FIREWORK_ROCKET` carries
/// `Fireworks(1, [])`, so that exact value is the prototype's, not the
/// stack's; the same value on any other item is the stack's own component.
pub(crate) fn elide_prototype_fireworks(item: &str, data: &mut StackData) {
    if item == "minecraft:firework_rocket" && data.fireworks == Some((1, Vec::new())) {
        data.fireworks = None;
    }
}

/// The `[id=value,...]` component list of an item argument (`ItemParser`)
/// as a `components` compound, retaining `!id` removal patches.
pub fn command_components(text: &str) -> Result<Tag, String> {
    let inner = text
        .strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'))
        .ok_or("expected '['")?;
    let mut entries = horizon_core::nbt::Compound::new();
    let mut rest = inner.trim_start();
    while !rest.is_empty() {
        let end = rest.find(['=', ',']).unwrap_or(rest.len());
        let key = rest[..end].trim();
        rest = &rest[end..];
        if let Some(value) = rest.strip_prefix('=') {
            let (tag, used) = horizon_core::nbt::parse_snbt(value)?;
            let id = horizon_world::datafix::dynamic::namespaced(key);
            entries.insert(JavaString::from(id.as_str()), tag);
            rest = &value[used..];
        } else if let Some(key) = key.strip_prefix('!') {
            let id = format!("!{}", horizon_world::datafix::dynamic::namespaced(key));
            entries.insert(
                JavaString::from(id.as_str()),
                Tag::compound([] as [(&str, Tag); 0]),
            );
        } else {
            return Err("expected '='".to_string());
        }
        rest = rest.trim_start();
        rest = rest.strip_prefix(',').unwrap_or(rest).trim_start();
    }
    Ok(Tag::Compound(entries))
}
