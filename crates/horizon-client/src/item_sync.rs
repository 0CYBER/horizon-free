//! Item stacks on the wire (`ItemStack.OPTIONAL_STREAM_CODEC`): the component
//! patch read back as vanilla's `components` compound, so the decoder the saved
//! and command item NBT use fills every field. Both sides use it: a client for
//! what its server sends, a server for a creative client's
//! `SetCreativeModeSlot`. The other direction is `lan::guest::stack_to_network`.
use crate::items::{ConsumeEffect, ItemStack};
use horizon_core::nbt::Tag;
use horizon_protocol::buf::Reader;
use horizon_protocol::item::{Component, Stack, component};
use horizon_protocol::registry::{Builtin, Dynamic};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub(crate) mod attribute_modifiers;
pub(crate) mod codec;
mod component_tags;
mod components_tag;
pub(crate) mod kinetic;
#[cfg(test)]
use component_tags::consumable_tag;
use component_tags::{consume_effect_tag, use_animation};
use components_tag::components_tag;
pub(crate) use components_tag::valid_profile;
#[cfg(test)]
use horizon_core::use_animation::UseAnimation;
#[cfg(test)]
use horizon_protocol::buf::Codec;
use horizon_world::consumable::Consumable;
pub type ItemConsumable = Consumable<String, ConsumeEffect>;

/// A stack from the wire: its item by the built-in registry's id, its
/// components by the synced registries' (enchantments, trims).
/// Unknown ids, air, and non-positive counts normalise to the empty stack.
pub fn from_network(s: &Stack, builtin: &Builtin, synced: &Dynamic) -> ItemStack {
    decode_stack(s, builtin, synced, None).unwrap_or_else(|| ItemStack::new("minecraft:air", 0))
}

/// A creative edit must fail as a whole if a described component fails validation.
#[derive(Clone, Copy)]
pub(crate) struct Creative<'a> {
    pub blocks: Option<&'a horizon_world::registry::BlockRegistry>,
}

pub(crate) fn creative_stack(
    s: &Stack,
    builtin: &Builtin,
    synced: &Dynamic,
    blocks: Option<&horizon_world::registry::BlockRegistry>,
) -> Option<ItemStack> {
    decode_stack(s, builtin, synced, Some(Creative { blocks }))
}

fn decode_stack(
    s: &Stack,
    builtin: &Builtin,
    synced: &Dynamic,
    creative: Option<Creative<'_>>,
) -> Option<ItemStack> {
    let Some(name) = resolve_item_name(builtin, s.item).filter(|&name| name != "minecraft:air")
    else {
        return Some(ItemStack::new("minecraft:air", 0));
    };
    if s.count <= 0 {
        return Some(ItemStack::new("minecraft:air", 0));
    }
    let mut out = ItemStack::new(name, s.count as u32);
    let components = components_tag(s, builtin, synced, creative)?;
    let (damage, data) = crate::item_data::decode_components(Some(&components));
    out.damage = damage;
    if let Some(data) = data {
        *out.data_mut() = Arc::unwrap_or_clone(data);
    }
    out.tidy();
    // What it decoded to, to send the server's own patch back if that holds.
    if let Some(patch) = &s.wire.0 {
        let decoded = out.clone();
        out.data_mut().wire = crate::item_data::Wire::new(decoded, patch.clone());
    }
    Some(out)
}

/// `LivingEntity.canGlideUsing`: `stack`, worn in equipment slot `slot`
/// (`EquipmentSlot`'s serialized name), has `glider`, its `equippable` slot is
/// that one, and its next damage won't break it. Any item can glide this way:
/// a server or a command may give a chestplate both components.
pub fn can_glide_using(stack: &ItemStack, slot: &str, items: &crate::items::Items) -> bool {
    let Some(info) = items.get(&stack.item) else {
        return false;
    };
    let max_damage = items.stack_max_damage(stack);
    if max_damage != 0 && stack.damage.saturating_add(1) >= max_damage {
        return false;
    }
    // Asked every tick for each slot: a stack with no components of its own
    // answers from its item, with nothing to copy or decode.
    if stack.data().is_none() {
        return info.glider && info.equip_slot.as_deref() == Some(slot);
    }
    let (glider, equip_slot) = glider_and_slot(stack, info.glider, info.equip_slot.clone());
    glider && equip_slot.as_deref() == Some(slot)
}

/// The effective equippable slot after the stack's component patch.
pub fn equippable_slot(stack: &ItemStack, items: &crate::items::Items) -> Option<String> {
    equippable(stack, items).map(|equippable| equippable.slot)
}

/// The `glider` and `equippable` slot `stack` has, from its item's own: the
/// saved components (a command's, a save's) patch them, then the server's
/// patch, which may also remove them and whose `equippable` isn't kept as a
/// saved component.
fn glider_and_slot(
    stack: &ItemStack,
    mut glider: bool,
    mut slot: Option<String>,
) -> (bool, Option<String>) {
    let Some(data) = stack.data() else {
        return (glider, slot);
    };
    if data.other("!minecraft:glider").is_some() {
        glider = false;
    } else if data.other("minecraft:glider").is_some() {
        glider = true;
    }
    if data.other("!minecraft:equippable").is_some() {
        slot = None;
    } else if let Some(equippable) = data.other("minecraft:equippable") {
        slot = match equippable.get("slot") {
            Some(Tag::String(s)) => Some(s.to_string_lossy()),
            _ => None,
        };
    }
    let Some((added, removed)) = data
        .wire
        .patch()
        .and_then(|p| decode_patch_of(p, &[component::GLIDER, component::EQUIPPABLE]))
    else {
        return (glider, slot);
    };
    if removed.contains(&component::GLIDER) {
        glider = false;
    }
    if removed.contains(&component::EQUIPPABLE) {
        slot = None;
    }
    for (kind, c) in &added {
        match (*kind, c) {
            (component::GLIDER, _) => glider = true,
            // Equippable.STREAM_CODEC starts with its slot's id (EquipmentSlot.getId).
            (component::EQUIPPABLE, Component::Raw(bytes)) => {
                slot = Reader::new(bytes)
                    .varint()
                    .ok()
                    .and_then(equipment_slot_name)
                    .map(str::to_owned);
            }
            _ => {}
        }
    }
    (glider, slot)
}

/// The `consumable` and `blocks_attacks` the server's patch adds to `stack`,
/// components this client otherwise reads past (a server's sword made to
/// block, `diamond_sword[blocks_attacks={},consumable={...}]`): the added
/// consumable's `Consumable.consumeTicks` (`consumeSeconds * 20`), and
/// whether `blocks_attacks` is added.
pub fn patched_use(stack: &ItemStack) -> (Option<i32>, bool) {
    let Some((added, _)) = stack
        .data()
        .and_then(|d| d.wire.patch())
        .and_then(|p| decode_patch_of(p, &[component::CONSUMABLE, component::BLOCKS_ATTACKS]))
    else {
        return (None, false);
    };
    let mut out = (None, false);
    for (kind, c) in &added {
        match (*kind, c) {
            (component::CONSUMABLE, Component::Raw(bytes)) => {
                out.0 = Reader::new(bytes)
                    .f32()
                    .ok()
                    .map(|seconds| (seconds * 20.0) as i32);
            }
            (component::BLOCKS_ATTACKS, _) => out.1 = true,
            _ => {}
        }
    }
    out
}

/// `FoodProperties.canAlwaysEat` from the stack's `food` component.
pub fn can_always_eat(stack: &ItemStack, default: bool) -> bool {
    let data = stack.data();
    if data.is_some_and(|d| d.other("!minecraft:food").is_some()) {
        return false;
    }
    if let Some(food) = data.and_then(|d| d.other("minecraft:food")) {
        return horizon_world::datafix::dynamic::as_bool(food.get("can_always_eat"), false);
    }
    default
}
/// `UseRemainder.convertInto` as a new stack, from the stack's `use_remainder` component (else
/// `default`, the item's).
pub fn use_remainder(stack: &ItemStack, default: Option<String>) -> Option<ItemStack> {
    let data = stack.data();
    if data.is_some_and(|d| d.other("!minecraft:use_remainder").is_some()) {
        return None;
    }
    if let Some(remainder) = data.and_then(|d| d.other("minecraft:use_remainder")) {
        return crate::item_data::template_from(remainder);
    }
    default.map(|id| ItemStack::new(&id, 1))
}
/// `Equippable.dispensable` from the stack's `equippable` component.
pub fn dispensable(stack: &ItemStack, default: bool) -> bool {
    let data = stack.data();
    if data.is_some_and(|d| d.other("!minecraft:equippable").is_some()) {
        return false;
    }
    if let Some(equippable) = data.and_then(|d| d.other("minecraft:equippable")) {
        return horizon_world::datafix::dynamic::as_bool(equippable.get("dispensable"), true);
    }
    default
}
/// `FoodProperties.nutrition` and `saturation` from the stack's `food`
/// component, else the item's.
pub fn food(stack: &ItemStack, default: Option<(u32, f32)>) -> Option<(u32, f32)> {
    let data = stack.data();
    if data.is_some_and(|d| d.other("!minecraft:food").is_some()) {
        return None;
    }
    if let Some(food) = data.and_then(|d| d.other("minecraft:food")) {
        return Some((
            horizon_world::datafix::dynamic::as_int(food.get("nutrition"), 0).max(0) as u32,
            horizon_world::datafix::dynamic::as_float(food.get("saturation"), 0.0),
        ));
    }
    default
}
/// The parts of a stack's `equippable` component (`Equippable`) the client
/// draws with.
#[derive(Clone, Debug, PartialEq)]
pub struct Equippable {
    /// `slot`: `EquipmentSlot`'s serialized name.
    pub slot: String,
    /// `assetId`: the equipment asset drawn when worn (`minecraft:iron`).
    pub asset_id: Option<String>,
    /// `cameraOverlay`: the texture drawn over the screen when worn
    /// (`minecraft:misc/pumpkinblur`).
    pub camera_overlay: Option<String>,
    /// `swappable`: whether `Equippable.swapWithEquipmentSlot` may move it; a
    /// component which omits the field has it.
    pub swappable: bool,
}

/// A server's component patch decoded, when it sets or removes one of `kinds`. Drawing asks
/// these of every worn and held stack every frame, and a whole decode parses and allocates
/// every component the patch has.
fn decode_patch_of(patch: &[u8], kinds: &[i32]) -> Option<(Vec<(i32, Component)>, Vec<i32>)> {
    use horizon_protocol::item::WirePatch;
    WirePatch::mentions(patch, kinds)
        .then(|| WirePatch::decode(patch).ok())
        .flatten()
}

/// `stack.get(DataComponents.EQUIPPABLE)`: the item's own, replaced or removed
/// by the saved components (a command's, a save's), then by the server's patch.
pub fn equippable(stack: &ItemStack, items: &crate::items::Items) -> Option<Equippable> {
    let mut out = item_equippable(&stack.item, items);
    let Some(data) = stack.data() else {
        return out;
    };
    if data.other("!minecraft:equippable").is_some() {
        out = None;
    } else if let Some(e) = data.other("minecraft:equippable") {
        let string = |key: &str| match e.get(key) {
            Some(Tag::String(s)) => Some(s.to_string_lossy()),
            _ => None,
        };
        out = string("slot").map(|slot| Equippable {
            slot,
            asset_id: string("asset_id").map(namespaced),
            camera_overlay: string("camera_overlay").map(namespaced),
            swappable: e
                .get("swappable")
                .and_then(crate::item_data::component_bool)
                .unwrap_or(true),
        });
    }
    let Some((added, removed)) = data
        .wire
        .patch()
        .and_then(|p| decode_patch_of(p, &[component::EQUIPPABLE]))
    else {
        return out;
    };
    if removed.contains(&component::EQUIPPABLE) {
        out = None;
    }
    for (kind, c) in &added {
        if let (component::EQUIPPABLE, Component::Raw(bytes)) = (*kind, c) {
            out = decode_equippable(bytes).map(|(equippable, _)| equippable);
        }
    }
    out
}

/// `Equippable.canBeEquippedBy(entity)` of `stack.get(DataComponents.EQUIPPABLE)`, read in
/// [`equippable`]'s order: the item's default or the stack's saved component, then the server's
/// patch. A `#tag` is looked up in `tags` (the entity type tags); a patch's entity type ids are
/// named by `builtin`'s `minecraft:entity_type`, and allow while there is none to name them. A
/// stack without the component allows any entity: its missing slot is the caller's answer.
pub fn equippable_allows(
    stack: &ItemStack,
    items: &crate::items::Items,
    entity: &str,
    tags: &HashMap<String, HashSet<String>>,
    builtin: Option<&Builtin>,
) -> bool {
    wire_equippable_matches(stack, None, entity, builtin, |tag| {
        tags.get(tag)
            .is_some_and(|members| members.contains(entity))
    })
    .unwrap_or_else(|| {
        crate::mobs::equip::equippable(items, stack).is_none_or(|e| e.allows(entity, tags))
    })
}

/// Check both the slot (when requested) and allowed entities in one decode.
/// No answer means the wire patch leaves the saved or default component in force.
pub fn wire_equippable_matches(
    stack: &ItemStack,
    slot: Option<&str>,
    entity: &str,
    builtin: Option<&Builtin>,
    in_tag: impl Fn(&str) -> bool,
) -> Option<bool> {
    let patch = stack.data()?.wire.patch()?;
    let (added, removed) = decode_patch_of(patch, &[component::EQUIPPABLE])?;
    for (kind, c) in &added {
        if let (component::EQUIPPABLE, Component::Raw(bytes)) = (*kind, c) {
            let Some((equipment, allowed)) = decode_equippable(bytes) else {
                return Some(slot.is_none());
            };
            if slot.is_some_and(|slot| slot != equipment.slot) {
                return Some(false);
            }
            return Some(match allowed {
                None => true,
                Some(AllowedEntities::Tag(tag)) => in_tag(&tag),
                // An empty set allows nobody, with or without a registry to name ids.
                Some(AllowedEntities::Ids(ids)) => {
                    !ids.is_empty()
                        && builtin
                            .and_then(|b| b.get("minecraft:entity_type"))
                            .is_none_or(|types| {
                                ids.iter().any(|&id| types.name(id) == Some(entity))
                            })
                }
            });
        }
    }
    removed
        .contains(&component::EQUIPPABLE)
        .then_some(slot.is_none())
}

/// `Equippable.equipSound` from the stack's component, else the item's.
/// A present component without the field is the generic armour sound (None),
/// not the prototype's.
pub fn equip_sound(stack: &ItemStack, items: &crate::items::Items) -> Option<String> {
    let data = stack.data();
    if data.is_some_and(|d| d.other("!minecraft:equippable").is_some()) {
        return None;
    }
    if let Some(tag) = data.and_then(|d| d.other("minecraft:equippable")) {
        let sound = tag.get("equip_sound")?;
        return match sound.get("sound_id").unwrap_or(sound) {
            Tag::String(id) => Some(id.to_string_lossy()),
            _ => None,
        };
    }
    items.get(&stack.item).and_then(|i| i.equip_sound.clone())
}

/// The `SoundEvent.fixedRange` of an inline [`equip_sound`].
pub fn equip_sound_range(stack: &ItemStack) -> Option<f32> {
    let equippable = stack.data()?.other("minecraft:equippable")?;
    let range = equippable.get("equip_sound")?.get("range")?;
    horizon_items::properties::component_float(range)
}

/// `ItemStack.interactLivingEntity`: a replacement component defaults to false.
pub fn equip_on_interact(stack: &ItemStack, items: &crate::items::Items) -> bool {
    if let Some(data) = stack.data() {
        if data.other("!minecraft:equippable").is_some() {
            return false;
        }
        if let Some(tag) = data.other("minecraft:equippable") {
            return tag
                .get("equip_on_interact")
                .and_then(crate::item_data::component_bool)
                .unwrap_or(false);
        }
    }
    items.get(&stack.item).is_some_and(|i| i.equip_on_interact)
}

/// `Equippable.canBeSheared` of `stack` worn in `slot`, as `Mob.attemptToShearEquipment` asks it:
/// its `shearingSound` when shears take it off, else `None`.
pub fn sheared_from(stack: &ItemStack, slot: &str) -> Option<Option<String>> {
    let data = stack.data();
    if data.is_some_and(|d| d.other("!minecraft:equippable").is_some()) {
        return None;
    }
    if let Some(tag) = data.and_then(|d| d.other("minecraft:equippable")) {
        let on = tag
            .get("can_be_sheared")
            .and_then(crate::item_data::component_bool)
            .unwrap_or(false);
        let here = matches!(tag.get("slot"), Some(Tag::String(s)) if s.to_string_lossy() == slot);
        let sound = tag.get("shearing_sound").and_then(|sound| {
            match sound.get("sound_id").unwrap_or(sound) {
                Tag::String(id) => Some(id.to_string_lossy()),
                _ => None,
            }
        });
        return (on && here).then_some(sound);
    }
    // shortcut: the items' own fields by name, until the item table carries them.
    let item = &*stack.item;
    let sound = match slot {
        "saddle" if item == "minecraft:saddle" => "minecraft:item.saddle.unequip",
        "body" if item.ends_with("_horse_armor") => "minecraft:item.horse_armor.unequip",
        "body" if item.ends_with("_nautilus_armor") => "minecraft:item.armor.unequip_nautilus",
        "body" if item == "minecraft:wolf_armor" => "minecraft:item.armor.unequip_wolf",
        "body" if item.starts_with("minecraft:") && item.ends_with("_carpet") => {
            "minecraft:item.llama_carpet.unequip"
        }
        "body" if item.ends_with("_harness") => "minecraft:entity.happy_ghast.unequip",
        _ => return None,
    };
    Some(Some(sound.into()))
}

/// `Equippable.damageOnHurt`: a present component's field (default true),
/// a removed component false, else the item's prototype.
pub fn damage_on_hurt(stack: &ItemStack, default: bool) -> bool {
    let data = stack.data();
    if data.is_some_and(|d| d.other("!minecraft:equippable").is_some()) {
        return false;
    }
    if let Some(tag) = data.and_then(|d| d.other("minecraft:equippable")) {
        return tag
            .get("damage_on_hurt")
            .and_then(crate::item_data::component_bool)
            .unwrap_or(true);
    }
    default
}

/// `stack.get(DataComponents.CONSUMABLE)`: the item's own, replaced or removed
/// by the saved components (a command's, a save's), then by the server's patch.
pub fn consumable(stack: &ItemStack, items: &crate::items::Items) -> Option<ItemConsumable> {
    let mut out = items.get(&stack.item).and_then(|i| i.consumable.clone());
    let Some(data) = stack.data() else {
        return out;
    };
    // `from_network` already wrote the wire patch's consumable here, resolved
    // through the real registries: decoding the raw bytes again without them
    // would lose registered effects and sounds.
    let mut resolved = false;
    if data.other("!minecraft:consumable").is_some() {
        out = None;
    } else if let Some(tag) = data.other("minecraft:consumable")
        && let Some(c) = decode_consumable_tag(tag)
    {
        out = Some(c);
        resolved = true;
    }
    let Some((added, removed)) = data
        .wire
        .patch()
        .and_then(|p| decode_patch_of(p, &[component::CONSUMABLE]))
    else {
        return out;
    };
    if removed.contains(&component::CONSUMABLE) {
        out = None;
    }
    for (kind, c) in &added {
        if let (component::CONSUMABLE, Component::Raw(bytes)) = (*kind, c)
            && !resolved
            && let Some(mut c) = decode_consumable_bytes(bytes)
        {
            // A sound the patch names but this client cannot resolve without the
            // synced registry; a patch without one (26.4's empty `sound`) stays silent.
            if c.sound.is_none() && consumable_names_a_sound(bytes) {
                c.sound = items
                    .get(&stack.item)
                    .and_then(|i| i.consumable.as_ref())
                    .and_then(|proto| proto.sound.clone())
                    .or_else(|| Some("minecraft:entity.generic.eat".to_owned()));
            }
            out = Some(c);
        }
    }
    out
}

/// Decodes the `minecraft:consumable` component from its saved/NBT tag form.
pub fn decode_consumable_tag(tag: &Tag) -> Option<ItemConsumable> {
    let json = crate::item_render::tag_json(tag);
    let seconds = json["consume_seconds"].as_f64().map_or(1.6, |s| s as f32);
    let animation = crate::first_person::consumable_animation(&json);
    // 26.4's `optionalFieldOf("sound")` has no default: a consumable without one is silent.
    let sound = json["sound"]
        .as_str()
        .or_else(|| json["sound"]["sound_id"].as_str())
        .map(str::to_owned);
    let particles = tag
        .get("has_consume_particles")
        .and_then(crate::item_data::component_bool)
        .or_else(|| json["has_consume_particles"].as_bool())
        .unwrap_or(true);
    let mut effects = Vec::new();
    if let Some(arr) = json["on_consume_effects"].as_array() {
        for eff in arr {
            if let Some(parsed) = horizon_items::items::parse_consume_effect(eff) {
                effects.push(parsed);
            }
        }
    }
    Some(Consumable {
        seconds,
        animation,
        sound,
        particles,
        effects,
    })
}

/// Whether `Consumable.STREAM_CODEC` bytes carry a sound (26.4 made it optional).
fn consumable_names_a_sound(bytes: &[u8]) -> bool {
    let mut r = Reader::new(bytes);
    r.f32().is_ok() && r.varint().is_ok() && r.bool().unwrap_or(false)
}

/// Decodes the `minecraft:consumable` component from wire bytes.
pub fn decode_consumable_bytes(bytes: &[u8]) -> Option<ItemConsumable> {
    decode_consumable_bytes_with(bytes, None)
}

pub fn decode_consumable_bytes_with(
    bytes: &[u8],
    builtin: Option<&Builtin>,
) -> Option<ItemConsumable> {
    let mut r = Reader::new(bytes);
    let seconds = r.f32().ok()?;
    let animation_id = r.varint().ok()?;
    let animation = use_animation(animation_id);
    // 26.4: `Optional<Holder<SoundEvent>>`, absent for no sound.
    let sound = if r.bool().ok()? {
        match r.varint().ok()? {
            0 => {
                let s = r.string(32767).ok()?.to_owned();
                if r.bool().ok()? {
                    let _ = r.f32().ok();
                }
                Some(s)
            }
            n => builtin
                .and_then(|b| b.get("minecraft:sound_event"))
                .and_then(|ids| ids.name(n.checked_sub(1)?))
                .map(str::to_owned),
        }
    } else {
        None
    };
    let particles = r.bool().unwrap_or(true);
    let default_builtin = Builtin::default();
    let b = builtin.unwrap_or(&default_builtin);
    let n = r.count(r.remaining()).unwrap_or(0);
    let mut effects = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        if let Some(tag) = consume_effect_tag(&mut r, b, 0) {
            let json = crate::item_render::tag_json(&tag);
            if let Some(parsed) = horizon_items::items::parse_consume_effect(&json) {
                effects.push(parsed);
            }
        }
    }
    Some(Consumable {
        seconds,
        animation,
        sound,
        particles,
        effects,
    })
}

/// The `equippable` component `item`'s prototype has.
pub fn item_equippable(item: &str, items: &crate::items::Items) -> Option<Equippable> {
    let info = items.get(item)?;
    Some(Equippable {
        slot: info.equip_slot.clone()?,
        asset_id: info.equip_asset.clone(),
        camera_overlay: info.equip_camera_overlay.clone(),
        swappable: info.swappable,
    })
}

/// `Identifier.parse`: an id without a namespace is `minecraft`'s.
fn namespaced(id: String) -> String {
    if id.contains(':') {
        id
    } else {
        format!("minecraft:{id}")
    }
}

/// `Equippable.STREAM_CODEC` up to `swappable`: the slot, the equip sound, the
/// asset id, the camera overlay, the allowed entities and its flags. The set
/// comes back too, so a test can tell a tag from an id list.
fn decode_equippable(bytes: &[u8]) -> Option<(Equippable, Option<AllowedEntities>)> {
    let mut r = Reader::new(bytes);
    let slot = equipment_slot_name(r.varint().ok()?)?.to_owned();
    // The optional equip sound (26.4), SoundEvent.STREAM_CODEC
    // (ByteBufCodecs.holder): a registry id + 1, or 0 then the direct event,
    // its id and optional fixed range.
    if r.bool().ok()? && r.varint().ok()? == 0 {
        r.string(32767).ok()?;
        if r.bool().ok()? {
            r.f32().ok()?;
        }
    }
    let asset_id = if r.bool().ok()? {
        Some(r.string(32767).ok()?)
    } else {
        None
    };
    let camera_overlay = if r.bool().ok()? {
        Some(r.string(32767).ok()?)
    } else {
        None
    };
    // A layout the fields before this one leave in another shape keeps the
    // component's default (swappable) rather than losing the slot.
    let (allowed_entities, swappable) = read_swappable(&mut r).unwrap_or((None, true));
    Some((
        Equippable {
            slot,
            asset_id,
            camera_overlay,
            swappable,
        },
        allowed_entities,
    ))
}

/// `Equippable`'s `allowedEntities`: `HolderSet.STREAM_CODEC`, a tag's id
/// behind a 0, or a count of one plus entity type ids.
#[derive(Clone, Debug, PartialEq, Eq)]
enum AllowedEntities {
    Tag(String),
    Ids(Vec<i32>),
}

/// `Equippable`'s `allowedEntities` (`HolderSet.STREAM_CODEC`), then its
/// `dispensable` and `swappable` flags.
fn read_swappable(r: &mut Reader) -> Option<(Option<AllowedEntities>, bool)> {
    let allowed_entities = if r.bool().ok()? {
        Some(read_allowed_entities(r)?)
    } else {
        None
    };
    // `dispensable`, then `swappable`.
    r.bool().ok()?;
    Some((allowed_entities, r.bool().ok()?))
}

/// `HolderSet.STREAM_CODEC` (`ByteBufCodecs.holderSet`): a tag's id directly
/// behind a 0, or a count of one plus entity type ids.
fn read_allowed_entities(r: &mut Reader) -> Option<AllowedEntities> {
    Some(match r.varint().ok()? {
        0 => AllowedEntities::Tag(r.string(32767).ok()?),
        n => {
            let n = usize::try_from(n).ok()?.checked_sub(1)?;
            if n > r.remaining() {
                return None;
            }
            AllowedEntities::Ids((0..n).map(|_| r.varint().ok()).collect::<Option<_>>()?)
        }
    })
}

/// `EquipmentSlot.byId`'s serialized names.
fn equipment_slot_name(id: i32) -> Option<&'static str> {
    Some(match id {
        0 => "mainhand",
        1 => "feet",
        2 => "legs",
        3 => "chest",
        4 => "head",
        5 => "offhand",
        6 => "body",
        7 => "saddle",
        _ => return None,
    })
}

/// `EquipmentSlot.STREAM_CODEC`'s id of a serialized name.
pub(crate) fn equipment_slot_id(name: &str) -> Option<i32> {
    (0..8).find(|id| equipment_slot_name(*id) == Some(name))
}

/// `DyeColor.byId`: an unknown id is white (`OutOfBoundsStrategy.ZERO`).
fn dye_name(id: i32) -> &'static str {
    usize::try_from(id)
        .ok()
        .and_then(|i| crate::block_entity_render::DYES.get(i))
        .map_or("white", |d| d.0)
}

fn resolve_item_name(builtin: &Builtin, id: i32) -> Option<&str> {
    builtin.get("minecraft:item").and_then(|i| i.name(id))
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tooltip_style_tests;
