//! Item stacks on the wire (`ItemStack.OPTIONAL_STREAM_CODEC`): the component
//! patch read back as vanilla's `components` compound, so the decoder the saved
//! and command item NBT use fills every field. Both sides use it: a client for
//! what its server sends, a server for a creative client's
//! `SetCreativeModeSlot`. The other direction is `lan::guest::stack_to_network`.
use crate::items::{ConsumeEffect, ItemStack};
use horizon_core::nbt::Tag;
use horizon_protocol::buf::{Codec, Reader};
use horizon_protocol::item::{Component, Profile, Stack, Template, component};
use horizon_protocol::registry::{Builtin, Dynamic};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub(crate) mod attribute_modifiers;
pub(crate) mod kinetic;
use horizon_core::use_animation::UseAnimation;
use horizon_world::consumable::Consumable;
pub type ItemConsumable = Consumable<String, ConsumeEffect>;

/// A stack from the wire: its item by the built-in registry's id, its
/// components by the synced registries' (enchantments, trims).
/// Unknown ids, air, and non-positive counts normalise to the empty stack.
pub fn from_network(s: &Stack, builtin: &Builtin, synced: &Dynamic) -> ItemStack {
    let Some(name) = resolve_item_name(builtin, s.item).filter(|&name| name != "minecraft:air")
    else {
        return ItemStack::new("minecraft:air", 0);
    };
    if s.count <= 0 {
        return ItemStack::new("minecraft:air", 0);
    }
    let mut out = ItemStack {
        stack_id: horizon_core::provenance::StackId::NONE,
        item: Arc::from(name),
        count: s.count as u32,
        damage: 0,
        extra: None,
    };
    let components = components_tag(s, builtin, synced);
    let (damage, data) = crate::item_data::decode_components(components.as_ref());
    out.damage = damage;
    if let Some(data) = data {
        *out.data_mut() = std::sync::Arc::unwrap_or_clone(data);
    }
    out.tidy();
    // What it decoded to, to send the server's own patch back if that holds.
    if let Some(patch) = &s.wire.0 {
        let decoded = out.clone();
        out.data_mut().wire = crate::item_data::Wire::new(decoded, patch.clone());
    }
    out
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
        .and_then(|p| horizon_protocol::item::WirePatch::decode(p).ok())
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
        .and_then(|p| horizon_protocol::item::WirePatch::decode(p).ok())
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
/// `UseRemainder` from the stack's `use_remainder` component.
pub fn use_remainder(stack: &ItemStack, default: Option<String>) -> Option<String> {
    let data = stack.data();
    if data.is_some_and(|d| d.other("!minecraft:use_remainder").is_some()) {
        return None;
    }
    if let Some(remainder) = data.and_then(|d| d.other("minecraft:use_remainder")) {
        return match remainder.get("id") {
            Some(Tag::String(id)) => Some(id.to_string_lossy()),
            _ => None,
        };
    }
    default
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
        .and_then(|p| horizon_protocol::item::WirePatch::decode(p).ok())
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
    let mut allows =
        crate::mobs::equip::equippable(items, stack).is_none_or(|e| e.allows(entity, tags));
    let Some((added, _)) = stack
        .data()
        .and_then(|data| data.wire.patch())
        .and_then(|p| horizon_protocol::item::WirePatch::decode(p).ok())
    else {
        return allows;
    };
    for (kind, c) in &added {
        if let (component::EQUIPPABLE, Component::Raw(bytes)) = (*kind, c) {
            allows = match decode_equippable(bytes).and_then(|(_, allowed)| allowed) {
                None => true,
                Some(AllowedEntities::Tag(tag)) => tags
                    .get(&tag)
                    .is_some_and(|members| members.contains(entity)),
                // An empty set allows nobody, with or without a registry to name ids.
                Some(AllowedEntities::Ids(ids)) => {
                    !ids.is_empty()
                        && builtin
                            .and_then(|b| b.get("minecraft:entity_type"))
                            .is_none_or(|types| {
                                ids.iter().any(|&id| types.name(id) == Some(entity))
                            })
                }
            };
        }
    }
    allows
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
        .and_then(|p| horizon_protocol::item::WirePatch::decode(p).ok())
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

/// The item's patched components as vanilla's `components` compound.
fn components_tag(s: &Stack, builtin: &Builtin, synced: &Dynamic) -> Option<Tag> {
    let name = |id: i32| {
        builtin
            .get("minecraft:data_component_type")
            .and_then(|types| types.name(id))
            .or_else(|| {
                synced
                    .custom_components
                    .then(|| horizon_protocol::item::custom::name(id))
                    .flatten()
            })
    };
    let mut entries: Vec<(&str, Tag)> = Vec::new();
    for (kind, c) in &s.added {
        let Some(key) = name(*kind) else {
            continue;
        };
        let value = match c {
            // `ItemContainerContents`: a shulker box's items, for its tooltip.
            Component::Raw(bytes) if *kind == component::CONTAINER => {
                let Some(slots) = container_tag(bytes, builtin, synced) else {
                    continue;
                };
                slots
            }
            // `TypedEntityData`: a block item's block entity, which the op
            // warning and a spawner's tooltip read.
            Component::Raw(bytes) if *kind == component::BLOCK_ENTITY_DATA => {
                let Some(data) = block_entity_data_tag(bytes, builtin) else {
                    continue;
                };
                data
            }
            // `SignText`: a copied sign's text, which this client's own placement
            // puts on the sign it predicts (#8102).
            Component::Raw(bytes)
                if matches!(
                    *kind,
                    component::SIGN_TEXT_FRONT | component::SIGN_TEXT_BACK
                ) =>
            {
                let Some(text) = sign_text_tag(bytes) else {
                    continue;
                };
                text
            }
            Component::Raw(bytes) if *kind == component::KINETIC_WEAPON => {
                let Some(kinetic) = kinetic::decode(bytes, builtin) else {
                    continue;
                };
                kinetic
            }
            // `ItemAttributeModifiers`: what the stack grants where it is worn or
            // held, which its tooltip and its wearer's attributes read in place
            // of its item type's (`item_attributes`).
            Component::Raw(bytes) if *kind == component::ATTRIBUTE_MODIFIERS => {
                let Some(modifiers) = attribute_modifiers::decode(bytes, builtin) else {
                    continue;
                };
                modifiers
            }
            // `DeathProtection`: the effects a stack runs when it saves its
            // holder. The activation animation's hand lookup reads them, and
            // an item like an apple with the component keeps its own look
            // instead of a plain totem's (#12632).
            Component::Raw(bytes) if *kind == component::DEATH_PROTECTION => {
                let Some(protection) = death_protection_tag(bytes, builtin) else {
                    continue;
                };
                protection
            }
            // AdventureModePredicate: the blocks an adventure player may break
            // or place on, which this client matches as the server does.
            Component::Raw(bytes) if matches!(*kind, component::CAN_BREAK | CAN_PLACE_ON) => {
                let Some(predicate) = adventure_predicate_tag(bytes, builtin) else {
                    continue;
                };
                predicate
            }
            // `Tool`: the stack's own mining rules, which this client's mining
            // prediction reads as the server does (#14641).
            Component::Raw(bytes) if *kind == component::TOOL => {
                let Some(tool) = tool_tag(bytes, builtin) else {
                    continue;
                };
                tool
            }
            // `ItemAttributeModifiers`: the stack's own modifiers, for its
            // tooltip (#14641).
            Component::Raw(bytes) if *kind == component::ATTRIBUTE_MODIFIERS => {
                let Some(modifiers) = attribute_modifiers_tag(bytes, builtin) else {
                    continue;
                };
                modifiers
            }
            Component::TrimDirect { material, pattern } => {
                use horizon_protocol::item::TrimHolder;
                let material = match material {
                    TrimHolder::Id(id) => {
                        let Some(name) = synced.name("minecraft:trim_material", *id) else {
                            continue;
                        };
                        Tag::String(name.into())
                    }
                    TrimHolder::Direct(value) => Tag::compound([
                        ("palette_id", Tag::String(value.palette_id.as_str().into())),
                        ("description", value.description.clone()),
                    ]),
                };
                let pattern = match pattern {
                    TrimHolder::Id(id) => {
                        let Some(name) = synced.name("minecraft:trim_pattern", *id) else {
                            continue;
                        };
                        Tag::String(name.into())
                    }
                    TrimHolder::Direct(value) => Tag::compound([
                        ("asset_id", Tag::String(value.asset_id.as_str().into())),
                        ("description", value.description.clone()),
                        ("decal", Tag::Byte(i8::from(value.decal))),
                    ]),
                };
                Tag::compound([("material", material), ("pattern", pattern)])
            }
            // `Bees`: a hive item's occupants, which its tooltip, its bundle
            // weight and whether it stacks read.
            Component::Raw(bytes) if *kind == component::BEES => {
                let Some(bees) = bees_tag(bytes, builtin) else {
                    continue;
                };
                bees
            }
            // `BlockItemStateProperties`: a hive's honey level, which its
            // tooltip and whether it stacks read, or a statue's pose.
            Component::Raw(bytes) if *kind == component::BLOCK_STATE => {
                let Some(state) = block_state_tag(bytes) else {
                    continue;
                };
                state
            }
            Component::Raw(bytes) if *kind == component::EQUIPPABLE => {
                let Some(tag) = equippable_tag(bytes, builtin) else {
                    continue;
                };
                tag
            }
            Component::Raw(bytes) if *kind == component::CONSUMABLE => {
                let Some(tag) = consumable_tag(bytes, builtin) else {
                    continue;
                };
                tag
            }
            // Read past, not decoded: the item keeps its prototype's value.
            Component::Raw(_) => continue,
            // Trim materials and patterns are synced registries, as enchantments are.
            Component::Trim { material, pattern } => {
                let (Some(material), Some(pattern)) = (
                    synced.name("minecraft:trim_material", *material),
                    synced.name("minecraft:trim_pattern", *pattern),
                ) else {
                    continue;
                };
                Tag::compound([
                    ("material", Tag::String(material.into())),
                    ("pattern", Tag::String(pattern.into())),
                ])
            }
            // Instruments are a synced registry: a goat horn names its own.
            Component::Instrument(id) => match synced.name("minecraft:instrument", *id) {
                Some(name) => Tag::String(name.into()),
                None => continue,
            },
            // BannerPatternLayers: each layer's pattern is a synced registry entry.
            Component::BannerPatterns(layers) => {
                let layers: Option<Vec<Tag>> = layers
                    .iter()
                    .map(|(pattern, color)| {
                        let pattern = synced.name("minecraft:banner_pattern", *pattern)?;
                        Some(Tag::compound([
                            ("pattern", Tag::String(pattern.into())),
                            ("color", Tag::String(dye_name(*color).into())),
                        ]))
                    })
                    .collect();
                let Some(layers) = layers else {
                    continue;
                };
                Tag::List(layers)
            }
            // `painting/variant`: a synced registry entry, as trims are.
            Component::PaintingVariant(id) => {
                let Some(name) = synced.name("minecraft:painting_variant", *id) else {
                    continue;
                };
                Tag::String(name.into())
            }
            // A shield's `base_color`: the dye's id.
            Component::Int(v) if *kind == component::BASE_COLOR => Tag::String(dye_name(*v).into()),
            Component::Int(v) if *kind == component::RARITY => {
                let rarity = ["common", "uncommon", "rare", "epic"];
                Tag::String(rarity.get(*v as usize).copied().unwrap_or("common").into())
            }
            Component::Int(v) => Tag::Int(*v),
            Component::Unit => Tag::Compound(Default::default()),
            Component::Bool(v) => Tag::Byte(i8::from(*v)),
            Component::Text(t) | Component::Nbt(t) => t.clone(),
            Component::Ident(v) => Tag::String(v.as_str().into()),
            Component::Lore(lines) => Tag::List(lines.clone()),
            // `Filterable.codec`'s record form, as `WritableBookContent`
            // saves: `{raw: ..}`, with `filtered` when the page has one.
            Component::WritableBook { pages, filtered } => Tag::compound([(
                "pages",
                Tag::List(
                    pages
                        .iter()
                        .enumerate()
                        .map(|(i, p)| match filtered.get(i).and_then(Option::as_ref) {
                            Some(f) => Tag::compound([
                                ("raw", Tag::String(p.as_str().into())),
                                ("filtered", Tag::String(f.as_str().into())),
                            ]),
                            None => Tag::compound([("raw", Tag::String(p.as_str().into()))]),
                        })
                        .collect(),
                ),
            )]),
            Component::WrittenBook(b) => Tag::compound([
                ("title", Tag::String(b.title.as_str().into())),
                ("author", Tag::String(b.author.as_str().into())),
                ("generation", Tag::Int(b.generation)),
                ("pages", Tag::List(b.pages.clone())),
                ("resolved", Tag::Byte(i8::from(b.resolved))),
            ]),
            Component::Fireworks { flight, explosions } => Tag::compound([
                ("flight_duration", Tag::Byte(*flight as i8)),
                (
                    "explosions",
                    Tag::List(explosions.iter().map(fireworks_tag).collect()),
                ),
            ]),
            Component::FireworkExplosion(e) => fireworks_tag(e),
            Component::LodestoneTracker { target, tracked } => {
                let mut entries = Vec::new();
                if let Some((dimension, pos)) = target {
                    entries.push((
                        "target",
                        Tag::compound([
                            ("dimension", Tag::String(dimension.as_str().into())),
                            ("pos", Tag::IntArray(pos.to_vec())),
                        ]),
                    ));
                }
                if !tracked {
                    entries.push(("tracked", Tag::Byte(0)));
                }
                Tag::compound(entries)
            }
            Component::Enchantments(list) => {
                // Enchantments are a synced (data-driven) registry: the
                // ids index the server's RegistryData, not the builtin
                // report, so a datapack enchantment names correctly.
                let levels = list.iter().filter_map(|(id, level)| {
                    let name = synced.name("minecraft:enchantment", *id)?;
                    Some((name, Tag::Int(*level)))
                });
                Tag::compound(levels)
            }
            // `AttackRange.CODEC`'s six names, in its order (vanilla 26.3):
            // the middle two are the creative reach, not a momentum.
            Component::AttackRange(v) => Tag::compound([
                ("min_reach", Tag::Float(v[0].to_bits())),
                ("max_reach", Tag::Float(v[1].to_bits())),
                ("min_creative_reach", Tag::Float(v[2].to_bits())),
                ("max_creative_reach", Tag::Float(v[3].to_bits())),
                ("hitbox_margin", Tag::Float(v[4].to_bits())),
                ("mob_factor", Tag::Float(v[5].to_bits())),
            ]),
            Component::Profile(p) => profile_tag(p),
            // SuspiciousStewEffects' NBT: each effect by name and its duration.
            Component::StewEffects(list) => Tag::List(
                list.iter()
                    .filter_map(|(id, duration)| {
                        let name = builtin.get("minecraft:mob_effect")?.name(*id)?;
                        Some(Tag::compound([
                            ("id", Tag::String(name.into())),
                            ("duration", Tag::Int(*duration)),
                        ]))
                    })
                    .collect(),
            ),
            // PotionContents' NBT: the potion by name, the custom colour,
            // custom effects and custom name.
            Component::Potion {
                potion,
                color,
                rest,
            } => {
                let potion = potion.and_then(|id| builtin.get("minecraft:potion")?.name(id));
                let (effects, name) = potion_effects_and_name(rest, builtin);
                Tag::compound(
                    potion
                        .map(|name| ("potion", Tag::String(name.into())))
                        .into_iter()
                        .chain(color.map(|c| ("custom_color", Tag::Int(c))))
                        .chain(
                            (!effects.is_empty()).then_some(("custom_effects", Tag::List(effects))),
                        )
                        .chain(name.map(|n| ("custom_name", Tag::String(n.as_str().into())))),
                )
            }
            // ItemStackTemplate.CODEC: id, count and components.
            Component::Stacks(stacks) => Tag::List(
                stacks
                    .iter()
                    .filter_map(|t| template_tag(t, builtin, synced))
                    .collect(),
            ),
            Component::CustomModelData {
                floats,
                flags,
                strings,
                colors,
            } => Tag::compound([
                (
                    "floats",
                    Tag::List(floats.iter().map(|f| Tag::Float(f.to_bits())).collect()),
                ),
                (
                    "flags",
                    Tag::List(flags.iter().map(|b| Tag::Byte(i8::from(*b))).collect()),
                ),
                (
                    "strings",
                    Tag::List(
                        strings
                            .iter()
                            .map(|s| Tag::String(s.as_str().into()))
                            .collect(),
                    ),
                ),
                (
                    "colors",
                    Tag::List(colors.iter().map(|c| Tag::Int(*c)).collect()),
                ),
            ]),
            Component::TooltipDisplay {
                split,
                hide,
                hidden,
            } => {
                let hidden = hidden
                    .iter()
                    .filter_map(|id| Some(Tag::String(name(*id)?.into())));
                // As `OptionalFieldCodec`, the saved form leaves default-valued
                // `split_lines` and `hide_tooltip` out.
                let mut entries = vec![("hidden_components", Tag::List(hidden.collect()))];
                if !*split {
                    entries.push(("split_lines", Tag::Byte(0)));
                }
                if *hide {
                    entries.push(("hide_tooltip", Tag::Byte(1)));
                }
                Tag::compound(entries)
            }
        };
        entries.push((key, value));
    }
    let mut out = Tag::compound(entries);
    if let Tag::Compound(map) = &mut out {
        for id in &s.removed {
            // A removed `attribute_modifiers` grants nothing, not its item type's.
            if matches!(
                *id,
                component::MAX_STACK_SIZE
                    | component::KINETIC_WEAPON
                    | component::ATTRIBUTE_MODIFIERS
            ) && let Some(name) = name(*id)
            {
                map.insert(
                    format!("!{name}").as_str().into(),
                    Tag::Compound(Default::default()),
                );
            }
            // A removal the item's own prototype would otherwise provide:
            // `totem_of_undying[!death_protection]` must not keep protecting,
            // `bundle[!bundle_contents]` must not act as a bundle, a removed
            // `tooltip_style` must not fall back to the item's default, and
            // `golden_sword[!minecraft:tool]` must not pose an aggressive
            // piglin as holding a melee weapon. A disc without
            // `jukebox_playable` must not show its default song.
            if matches!(
                *id,
                component::DEATH_PROTECTION
                    | component::BUNDLE_CONTENTS
                    | component::JUKEBOX_PLAYABLE
                    | component::TOOLTIP_STYLE
                    | component::EQUIPPABLE
                    | component::TOOL
            ) && let Some(name) = name(*id)
            {
                map.insert(
                    format!("!{name}").as_str().into(),
                    Tag::Compound(Default::default()),
                );
            }
            if synced.custom_components
                && let Some(name) = horizon_protocol::item::custom::name(*id)
            {
                map.insert(
                    format!("!{name}").as_str().into(),
                    Tag::Compound(Default::default()),
                );
            }
        }
    }
    Some(out)
}

/// An `ItemStackTemplate` as its NBT codec writes it: id, count and components.
fn template_tag(t: &Stack, builtin: &Builtin, synced: &Dynamic) -> Option<Tag> {
    let name = resolve_item_name(builtin, t.item).filter(|&name| name != "minecraft:air")?;
    if t.count <= 0 {
        return None;
    }
    let mut entries = vec![
        ("id", Tag::String(name.into())),
        ("count", Tag::Int(t.count)),
    ];
    if let Some(c) = components_tag(t, builtin, synced) {
        entries.push(("components", c));
    }
    Some(Tag::compound(entries))
}

/// `TypedEntityData.streamCodec` of a block entity: its type's registry id,
/// then its data without the id, which the saved component keeps.
fn block_entity_data_tag(bytes: &[u8], builtin: &Builtin) -> Option<Tag> {
    let mut r = Reader::new(bytes);
    let id = r.varint().ok()?;
    let kind = builtin.get("minecraft:block_entity_type")?.name(id)?;
    let Tag::Compound(mut data) = r.nbt().ok()? else {
        return None;
    };
    data.insert("id".into(), Tag::String(kind.into()));
    Some(Tag::Compound(data))
}

/// `Bees.STREAM_CODEC` as `Bees.CODEC` saves it: each `Occupant`'s
/// `TypedEntityData` (the entity type's registry id, then its data, which the
/// saved form keeps with the id), `ticks_in_hive` and `min_ticks_in_hive`.
fn bees_tag(bytes: &[u8], builtin: &Builtin) -> Option<Tag> {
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
fn block_state_tag(bytes: &[u8]) -> Option<Tag> {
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
const CAN_PLACE_ON: i32 = 14;

/// `AdventureModePredicate.STREAM_CODEC` (a list of `BlockPredicate`s) as
/// `AdventureModePredicate.CODEC` saves it: one predicate, or a list of them
/// (`ExtraCodecs.compactListCodec`). Each keeps its `blocks` (a `#tag`, one
/// block id or a list), `state` and `nbt`; `DataComponentMatchers` are read
/// past (`BlockPredicate.matches(BlockInWorld)` does not test them), and a
/// predicate with exact components, whose values this side cannot read, gives
/// up on the whole component.
fn adventure_predicate_tag(bytes: &[u8], builtin: &Builtin) -> Option<Tag> {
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
fn tool_tag(bytes: &[u8], builtin: &Builtin) -> Option<Tag> {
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
fn attribute_modifiers_tag(bytes: &[u8], builtin: &Builtin) -> Option<Tag> {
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
fn sign_text_tag(bytes: &[u8]) -> Option<Tag> {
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
fn death_protection_tag(bytes: &[u8], builtin: &Builtin) -> Option<Tag> {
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
fn use_animation(id: i32) -> UseAnimation {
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
fn consumable_tag(bytes: &[u8], builtin: &Builtin) -> Option<Tag> {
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
fn consume_effect_tag(r: &mut Reader, builtin: &Builtin, depth: u32) -> Option<Tag> {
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
fn potion_effects_and_name(rest: &[u8], builtin: &Builtin) -> (Vec<Tag>, Option<String>) {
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
fn equippable_tag(bytes: &[u8], builtin: &Builtin) -> Option<Tag> {
    let mut r = Reader::new(bytes);
    let slot = equipment_slot_name(r.varint().ok()?)?;
    let mut fields = vec![
        ("slot", Tag::String(slot.into())),
        ("equip_sound", sound_tag(&mut r, builtin)?),
    ];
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
    fields.push(("shearing_sound", sound_tag(&mut r, builtin)?));
    Some(Tag::compound(fields))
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

/// `ItemContainerContents.STREAM_CODEC`, one optional template per slot, as
/// the saved `container` lists the slots that hold one.
fn container_tag(bytes: &[u8], builtin: &Builtin, synced: &Dynamic) -> Option<Tag> {
    let mut r = Reader::new(bytes);
    let mut slots = Vec::new();
    for slot in 0..r.count(256).ok()? {
        if r.bool().ok()? {
            let stack = Template::read(&mut r).ok()?;
            if let Some(item) = template_tag(&stack, builtin, synced) {
                slots.push(Tag::compound([
                    ("slot", Tag::Int(slot as i32)),
                    ("item", item),
                ]));
            }
        }
    }
    Some(Tag::List(slots))
}

/// A wire `FireworkExplosion` as vanilla's NBT codec writes it
/// (`FireworkExplosion.Shape`'s BY_ID order).
fn fireworks_tag(e: &horizon_protocol::item::FireworkExplosion) -> Tag {
    const SHAPES: [&str; 5] = ["small_ball", "large_ball", "star", "creeper", "burst"];
    let ints = |c: &[i32]| Tag::List(c.iter().map(|c| Tag::Int(*c)).collect());
    Tag::compound([
        (
            "shape",
            Tag::String(
                SHAPES
                    .get(e.shape.max(0) as usize)
                    .copied()
                    .unwrap_or("small_ball")
                    .into(),
            ),
        ),
        ("colors", ints(&e.colors)),
        ("fade_colors", ints(&e.fade)),
        ("has_trail", Tag::Byte(i8::from(e.trail))),
        ("has_twinkle", Tag::Byte(i8::from(e.twinkle))),
    ])
}

/// A `minecraft:profile` component as the item data JSON the model reads.
fn profile_tag(p: &Profile) -> Tag {
    let properties = p
        .properties
        .iter()
        .map(|(name, value, signature)| {
            let mut entries: Vec<(&'static str, Tag)> = vec![
                ("name", Tag::String(name.as_str().into())),
                ("value", Tag::String(value.as_str().into())),
            ];
            if let Some(signature) = signature {
                entries.push(("signature", Tag::String(signature.as_str().into())));
            }
            Tag::compound(entries)
        })
        .collect::<Vec<_>>();
    let mut entries: Vec<(&'static str, Tag)> = Vec::new();
    if let Some(name) = &p.name {
        entries.push(("name", Tag::String(name.as_str().into())));
    }
    if let Some(id) = p.id {
        entries.push((
            "id",
            Tag::IntArray(vec![
                (id >> 96) as i32,
                (id >> 64) as i32,
                (id >> 32) as i32,
                id as i32,
            ]),
        ));
    }
    entries.push(("properties", Tag::List(properties)));
    Tag::compound(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_protocol::buf::Writer;
    use horizon_protocol::registry::Ids;
    use std::path::Path;

    /// `Equippable.equipSound` is the stack's component's own: a replaced
    /// component without one plays the generic sound, a removed one none.
    #[test]
    fn equippable_equip_sound_comes_from_the_stack() {
        let mut stack = ItemStack::new("minecraft:golden_helmet", 1);
        stack.data_mut().set_other(
            "minecraft:equippable",
            Some(Tag::compound([("slot", Tag::String("head".into()))])),
        );
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("items.json").exists() {
            return;
        }
        let defaults = horizon_world::item_defaults::shared(&root).unwrap();
        let items = crate::items::Items::tags_only(
            &root,
            &horizon_world::loot::PackOverlay::NONE,
            &defaults,
        )
        .unwrap();
        assert_eq!(equip_sound(&stack, &items), None);
        stack.data_mut().set_other(
            "minecraft:equippable",
            Some(Tag::compound([
                ("slot", Tag::String("head".into())),
                (
                    "equip_sound",
                    Tag::String("minecraft:item.armor.equip_gold".into()),
                ),
            ])),
        );
        assert_eq!(
            equip_sound(&stack, &items).as_deref(),
            Some("minecraft:item.armor.equip_gold")
        );
        stack.data_mut().set_other(
            "!minecraft:equippable",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert_eq!(equip_sound(&stack, &items), None);
    }
    /// `Equippable.damageOnHurt` is the stack's component's own: true when a
    /// replaced component leaves it out, false when the component is removed.
    #[test]
    fn equippable_damage_on_hurt_comes_from_the_stack() {
        let mut stack = ItemStack::new("minecraft:golden_helmet", 1);
        assert!(damage_on_hurt(&stack, true));
        stack.data_mut().set_other(
            "minecraft:equippable",
            Some(Tag::compound([
                ("slot", Tag::String("head".into())),
                ("damage_on_hurt", Tag::Byte(0)),
            ])),
        );
        assert!(!damage_on_hurt(&stack, true));
        assert!(!damage_on_hurt(&stack, false));
        assert!(!damage_on_hurt(
            &ItemStack::new("minecraft:golden_helmet", 1),
            false
        ));
        stack.data_mut().set_other(
            "!minecraft:equippable",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert!(!damage_on_hurt(&stack, true));
    }
    /// A chestplate a server made a glider: its patch adds `glider` and an
    /// `equippable` for the chest, or takes `glider` away again.
    #[test]
    fn a_servers_patch_makes_any_item_a_glider() {
        let with_patch = |patch: &[u8]| {
            let mut stack = ItemStack::new("minecraft:diamond_chestplate", 1);
            stack.data_mut().wire =
                crate::item_data::Wire::new(stack.clone(), Arc::from(patch.to_vec()));
            stack
        };
        // Equippable: slot 3 (chest), a present sound reference, no asset,
        // overlay or allowed entities, its five flags, a present shearing sound.
        let equippable = [3, 1, 1, 0, 0, 0, 1, 1, 1, 0, 0, 1, 1];
        let mut adds = vec![
            2,
            0,
            component::GLIDER as u8,
            0,
            component::EQUIPPABLE as u8,
        ];
        adds.push(equippable.len() as u8);
        adds.extend(equippable);
        assert_eq!(
            glider_and_slot(&with_patch(&adds), false, Some("head".into())),
            (true, Some("chest".into()))
        );
        let removes = [0, 1, component::GLIDER as u8];
        assert_eq!(
            glider_and_slot(&with_patch(&removes), true, Some("chest".into())),
            (false, Some("chest".into()))
        );
        // No data: the item's own.
        let plain = ItemStack::new("minecraft:elytra", 1);
        assert_eq!(
            glider_and_slot(&plain, true, Some("chest".into())),
            (true, Some("chest".into()))
        );
    }

    /// A command's chestplate (`/give @s diamond_chestplate[glider={},
    /// equippable={slot:"chest"}]`) keeps both as saved components.
    #[test]
    fn saved_components_make_any_item_a_glider() {
        let mut stack = ItemStack::new("minecraft:diamond_chestplate", 1);
        stack.data_mut().other = vec![
            ("minecraft:glider".into(), Tag::Compound(Default::default())),
            (
                "minecraft:equippable".into(),
                Tag::compound([("slot", Tag::String("chest".into()))]),
            ),
        ];
        assert_eq!(
            glider_and_slot(&stack, false, Some("chest".into())),
            (true, Some("chest".into()))
        );
        stack.data_mut().other = vec![(
            "!minecraft:equippable".into(),
            Tag::Compound(Default::default()),
        )];
        assert_eq!(glider_and_slot(&stack, true, Some("chest".into())).1, None);
    }

    /// A command's stick (`/give @s stick[consumable={}]`) gains consumable behaviour.
    #[test]
    fn saved_components_make_any_item_consumable() {
        let items = crate::items::Items::for_tests(Default::default());
        let mut stack = ItemStack::new("minecraft:stick", 1);
        assert!(consumable(&stack, &items).is_none());

        // /give @s stick[consumable={}]
        stack.data_mut().set_other(
            "minecraft:consumable",
            Some(Tag::Compound(Default::default())),
        );
        let c = consumable(&stack, &items).expect("stick has consumable component");
        assert_eq!(c.seconds, 1.6);
        assert_eq!(c.ticks(), 32);
        assert_eq!(c.animation, UseAnimation::Eat);
        assert_eq!(c.sound, None);
        assert!(c.particles);

        // /give @s stick[consumable={consume_seconds:3.0f,animation:"drink",sound:"minecraft:entity.generic.drink"}]
        stack.data_mut().set_other(
            "minecraft:consumable",
            Some(Tag::compound([
                ("consume_seconds", Tag::Float(3.0f32.to_bits())),
                ("animation", Tag::String("drink".into())),
                (
                    "sound",
                    Tag::String("minecraft:entity.generic.drink".into()),
                ),
                ("has_consume_particles", Tag::Byte(0)),
            ])),
        );
        let c = consumable(&stack, &items).expect("custom drink stick");
        assert_eq!(c.seconds, 3.0);
        assert_eq!(c.ticks(), 60);
        assert_eq!(c.animation, UseAnimation::Drink);
        assert_eq!(c.sound.as_deref(), Some("minecraft:entity.generic.drink"));
        assert!(!c.particles);

        // removal !minecraft:consumable
        stack.data_mut().other = vec![(
            "!minecraft:consumable".into(),
            Tag::Compound(Default::default()),
        )];
        assert!(consumable(&stack, &items).is_none());
    }

    /// `ItemUseAnimation.STREAM_CODEC` is the ordinal, not eat-or-drink.
    #[test]
    fn every_use_animation_id_is_read_back() {
        use horizon_protocol::buf::Writer;
        for (id, animation) in [
            (0, UseAnimation::None),
            (8, UseAnimation::TootHorn),
            (11, UseAnimation::Spear),
        ] {
            let mut w = Writer::new();
            w.f32(1.6);
            w.varint(id);
            w.bool(true);
            w.varint(0);
            w.string("minecraft:entity.generic.eat");
            w.bool(false);
            w.bool(true);
            w.varint(0);
            assert_eq!(
                decode_consumable_bytes(&w.data).unwrap().animation,
                animation
            );
        }
    }

    /// `ItemUseAnimation.STREAM_CODEC` uses `ByIdMap.OutOfBoundsStrategy.ZERO`:
    /// invalid wire IDs decode as none, unlike an omitted saved animation's eat.
    #[test]
    fn invalid_use_animation_ids_decode_as_none() {
        use horizon_protocol::buf::Writer;
        for id in [i32::MIN, -1, 12, i32::MAX] {
            let mut w = Writer::new();
            w.f32(1.6);
            w.varint(id);
            w.bool(true);
            w.varint(0);
            w.string("minecraft:entity.generic.eat");
            w.bool(false);
            w.bool(true);
            w.varint(0);
            assert_eq!(
                decode_consumable_bytes(&w.data).unwrap().animation,
                UseAnimation::None,
                "wire animation ID {id}"
            );
            let tag = consumable_tag(&w.data, &Builtin::default()).unwrap();
            assert_eq!(
                tag.get("animation"),
                Some(&Tag::String("none".into())),
                "saved animation for wire ID {id}"
            );
        }
    }

    /// A server's component patch adding or removing consumable.
    #[test]
    fn server_patch_makes_any_item_consumable() {
        let items = crate::items::Items::for_tests(Default::default());
        let with_patch = |patch: &[u8]| {
            let mut stack = ItemStack::new("minecraft:stick", 1);
            stack.data_mut().wire =
                crate::item_data::Wire::new(stack.clone(), Arc::from(patch.to_vec()));
            stack
        };

        let mut r = horizon_protocol::buf::Writer::new();
        r.f32(2.0);
        r.varint(2); // Drink
        r.bool(true); // A sound (optional since 26.4)
        r.varint(0); // Direct sound
        r.string("minecraft:custom_drink");
        r.bool(false); // No fixed sound range
        r.bool(true); // particles
        r.varint(0); // 0 effects
        let consumable_bytes = r.data;

        let mut adds = vec![
            1, // 1 added
            0, // 0 removed
            component::CONSUMABLE as u8,
        ];
        adds.push(consumable_bytes.len() as u8);
        adds.extend(consumable_bytes);

        let stack = with_patch(&adds);
        let c = consumable(&stack, &items).expect("wire patch consumable");
        assert_eq!(c.seconds, 2.0);
        assert_eq!(c.animation, UseAnimation::Drink);
        assert_eq!(c.sound.as_deref(), Some("minecraft:custom_drink"));
        assert!(c.particles);

        // Removal
        let removes = [0, 1, component::CONSUMABLE as u8];
        let stack_removed = with_patch(&removes);
        assert!(consumable(&stack_removed, &items).is_none());

        // Wire patch with on_consume_effects and registered sound holder
        let mut r = horizon_protocol::buf::Writer::new();
        r.f32(1.6);
        r.varint(2); // Drink
        r.bool(true); // a sound (26.4: optional)
        r.varint(1); // Registered sound holder (id 0 + 1)
        r.bool(true); // particles
        r.varint(2); // 2 effects
        r.varint(2); // ClearAllEffects (type 2)
        r.varint(1); // RemoveEffects (type 1)
        r.varint(2); // holder set of 1 entry
        r.varint(0); // mob effect id 0
        let consumable_bytes = r.data;

        // Not the honey bottle's own sound, so a fallback to the prototype shows.
        let sounds = horizon_protocol::registry::Ids::from_names(vec![
            "minecraft:entity.generic.drink".into(),
        ]);
        let mob_effects =
            horizon_protocol::registry::Ids::from_names(vec!["minecraft:poison".into()]);
        let item_ids =
            horizon_protocol::registry::Ids::from_names(vec!["minecraft:honey_bottle".into()]);
        let mut comp_names = vec![String::new(); component::CONSUMABLE as usize + 1];
        comp_names[component::CONSUMABLE as usize] = "minecraft:consumable".into();
        let comp_ids = horizon_protocol::registry::Ids::from_names(comp_names);
        let mut registries = std::collections::HashMap::new();
        registries.insert("minecraft:sound_event".into(), sounds);
        registries.insert("minecraft:mob_effect".into(), mob_effects);
        registries.insert("minecraft:item".into(), item_ids);
        registries.insert("minecraft:data_component_type".into(), comp_ids);
        let builtin = Builtin { registries };

        let decoded = decode_consumable_bytes_with(&consumable_bytes, Some(&builtin))
            .expect("decoded with builtin");
        assert_eq!(decoded.animation, UseAnimation::Drink);
        assert_eq!(
            decoded.sound.as_deref(),
            Some("minecraft:entity.generic.drink")
        );
        let effects = vec![
            ConsumeEffect::ClearAllEffects,
            ConsumeEffect::RemoveEffects(vec!["minecraft:poison".into()]),
        ];
        assert_eq!(decoded.effects, effects);

        // Creative client / network stack via from_network & components_tag
        let mut s = horizon_protocol::item::Stack::new(0, 1);
        s.added.push((
            component::CONSUMABLE,
            horizon_protocol::item::Component::Raw(consumable_bytes),
        ));
        let synced = horizon_protocol::registry::Dynamic::default();
        let net_stack = from_network(&s, &builtin, &synced);
        let net_c = consumable(&net_stack, &items).expect("network stack consumable");
        assert_eq!(net_c.animation, UseAnimation::Drink);
        assert_eq!(
            net_c.sound.as_deref(),
            Some("minecraft:entity.generic.drink")
        );
        assert_eq!(net_c.effects, effects);
    }

    #[test]
    fn food_can_always_eat_comes_from_the_stack() {
        let mut stack = ItemStack::new("minecraft:apple", 1);
        stack.data_mut().set_other(
            "minecraft:food",
            Some(Tag::compound([("can_always_eat", Tag::Byte(1))])),
        );
        assert!(can_always_eat(&stack, false));
        assert!(!can_always_eat(
            &ItemStack::new("minecraft:apple", 1),
            false
        ));
        stack.data_mut().set_other(
            "!minecraft:food",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert!(!can_always_eat(&stack, true));
    }

    #[test]
    fn consumable_seconds_come_from_the_stack() {
        let mut stack = ItemStack::new("minecraft:apple", 1);
        stack.data_mut().set_other(
            "minecraft:consumable",
            Some(Tag::compound([(
                "consume_seconds",
                Tag::Float(0.5f32.to_bits()),
            )])),
        );
        assert_eq!(stack.consumable(None).map(|c| c.seconds), Some(0.5));
        stack.data_mut().set_other(
            "!minecraft:consumable",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert_eq!(stack.consumable(None).map(|c| c.seconds), None);
    }

    #[test]
    fn use_remainder_comes_from_the_stack() {
        let mut stack = ItemStack::new("minecraft:mushroom_stew", 1);
        stack.data_mut().set_other(
            "minecraft:use_remainder",
            Some(Tag::compound([(
                "id",
                Tag::String("minecraft:bowl".into()),
            )])),
        );
        assert_eq!(
            use_remainder(&stack, None).as_deref(),
            Some("minecraft:bowl")
        );
        stack.data_mut().set_other(
            "!minecraft:use_remainder",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert_eq!(
            use_remainder(&stack, Some("minecraft:glass_bottle".into())),
            None
        );
    }

    #[test]
    fn dispensable_comes_from_the_stack() {
        let mut stack = ItemStack::new("minecraft:golden_helmet", 1);
        stack.data_mut().set_other(
            "minecraft:equippable",
            Some(Tag::compound([
                ("slot", Tag::String("head".into())),
                ("dispensable", Tag::Byte(0)),
            ])),
        );
        assert!(!dispensable(&stack, true));
        stack.data_mut().set_other(
            "!minecraft:equippable",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert!(!dispensable(&stack, true));
    }

    #[test]
    fn food_nutrition_comes_from_the_stack() {
        let mut stack = ItemStack::new("minecraft:apple", 1);
        stack.data_mut().set_other(
            "minecraft:food",
            Some(Tag::compound([
                ("nutrition", Tag::Int(9)),
                ("saturation", Tag::Float(4.5f32.to_bits())),
            ])),
        );
        assert_eq!(food(&stack, Some((4, 2.4))), Some((9, 4.5)));
        stack.data_mut().set_other(
            "!minecraft:food",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert_eq!(food(&stack, Some((4, 2.4))), None);
    }

    #[test]
    fn consumable_animation_comes_from_the_stack() {
        let mut stack = ItemStack::new("minecraft:apple", 1);
        stack.data_mut().set_other(
            "minecraft:consumable",
            Some(Tag::compound([("animation", Tag::String("drink".into()))])),
        );
        assert_eq!(
            stack.consumable(None).map(|c| c.animation),
            Some(UseAnimation::Drink)
        );
        for name in ["none", "unknown_animation"] {
            stack.data_mut().set_other(
                "minecraft:consumable",
                Some(Tag::compound([("animation", Tag::String(name.into()))])),
            );
            assert_eq!(
                stack.consumable(None).map(|c| c.animation),
                Some(UseAnimation::None)
            );
        }
        stack.data_mut().set_other(
            "!minecraft:consumable",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert_eq!(stack.consumable(None).map(|c| c.animation), None);
    }

    #[test]
    fn consumable_sound_comes_from_the_stack() {
        let mut stack = ItemStack::new("minecraft:apple", 1);
        stack.data_mut().set_other(
            "minecraft:consumable",
            Some(Tag::compound([(
                "sound",
                Tag::String("minecraft:entity.generic.drink".into()),
            )])),
        );
        assert_eq!(
            stack.consumable(None).and_then(|c| c.sound.clone()),
            Some("minecraft:entity.generic.drink".to_owned())
        );
        stack.data_mut().set_other(
            "!minecraft:consumable",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert!(stack.consumable(None).is_none());
    }

    #[test]
    fn consumable_particles_come_from_the_stack() {
        let mut stack = ItemStack::new("minecraft:apple", 1);
        stack.data_mut().set_other(
            "minecraft:consumable",
            Some(Tag::compound([("has_consume_particles", Tag::Byte(0))])),
        );
        assert_eq!(stack.consumable(None).map(|c| c.particles), Some(false));
        stack.data_mut().set_other(
            "!minecraft:consumable",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert_eq!(stack.consumable(None).map(|c| c.particles), None);
    }

    /// Replacing a saved consumable uses codec defaults, not previous fields or effects.
    #[test]
    fn a_stacks_consumable_takes_the_codecs_defaults() {
        use horizon_core::use_animation::UseAnimation;
        let mut stack = ItemStack::new("minecraft:honey_bottle", 1);
        assert!(stack.consumable(None).is_none());
        stack.data_mut().set_other(
            "minecraft:consumable",
            Some(Tag::compound([
                ("consume_seconds", Tag::Float(2.0f32.to_bits())),
                ("animation", Tag::String("drink".into())),
                (
                    "sound",
                    Tag::String("minecraft:item.honey_bottle.drink".into()),
                ),
                ("has_consume_particles", Tag::Byte(0)),
                (
                    "on_consume_effects",
                    Tag::List(vec![Tag::compound([(
                        "type",
                        Tag::String("minecraft:clear_all_effects".into()),
                    )])]),
                ),
            ])),
        );
        let previous = stack.consumable(None).unwrap();
        assert_eq!(previous.seconds, 2.0);
        assert_eq!(previous.animation, UseAnimation::Drink);
        assert_eq!(
            previous.sound.as_deref(),
            Some("minecraft:item.honey_bottle.drink")
        );
        assert!(!previous.particles);
        assert_eq!(previous.effects, [ConsumeEffect::ClearAllEffects]);
        stack.data_mut().set_other(
            "minecraft:consumable",
            Some(Tag::compound([(
                "sound",
                Tag::compound([(
                    "sound_id",
                    Tag::String("minecraft:entity.generic.drink".into()),
                )]),
            )])),
        );
        let c = stack.consumable(None).expect("saved consumable");
        assert_eq!(c.seconds, 1.6);
        assert_eq!(c.animation, UseAnimation::Eat);
        assert_eq!(c.sound.as_deref(), Some("minecraft:entity.generic.drink"));
        assert!(c.particles);
        assert!(c.effects.is_empty(), "replacement removes previous effects");
        stack.data_mut().set_other(
            "!minecraft:consumable",
            Some(Tag::Compound(Default::default())),
        );
        assert!(stack.consumable(None).is_none());
    }

    #[test]
    fn merchant_water_cost_survives_the_offer_packet() {
        use horizon_protocol::{
            buf::{Codec, Reader, Writer},
            packets::play::{NetOffer, Offers},
        };
        let mut components = vec![String::new(); component::POTION_CONTENTS as usize + 1];
        components[component::POTION_CONTENTS as usize] = "minecraft:potion_contents".into();
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".into(),
                    Ids::from_names(vec!["minecraft:potion".into(), "minecraft:emerald".into()]),
                ),
                (
                    "minecraft:potion".into(),
                    Ids::from_names(vec!["minecraft:water".into()]),
                ),
                (
                    "minecraft:data_component_type".into(),
                    Ids::from_names(components),
                ),
            ]
            .into(),
        };
        let dynamic = Dynamic::default();
        let water = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water");
        let wire = crate::lan::guest::stack_to_network(
            |name| builtin.get("minecraft:item").unwrap().id(name).unwrap(),
            |registry, name| builtin.get(registry)?.id(name),
            &Some(water.clone()),
        )
        .unwrap();
        let offers = vec![NetOffer {
            cost_a: wire.into(),
            result: Stack::new(1, 1),
            cost_b: Some(Stack::new(1, 2).into()),
            out_of_stock: false,
            uses: 0,
            max_uses: 2,
            xp: 0,
            special_price: 0,
            price_multiplier: 0.05,
            demand: 0,
        }];
        let mut w = Writer::new();
        Offers::write(&offers, &mut w);
        let mut r = Reader::new(&w.data);
        let decoded = Offers::read(&mut r).unwrap();
        assert_eq!(r.remaining(), 0);
        let cost = crate::merchant::ItemCost {
            stack: from_network(&decoded[0].cost_a.clone().into(), &builtin, &dynamic),
        };
        assert_eq!(cost.stack, water);
        assert_eq!(cost.stack.potion(), Some("minecraft:water"));
        let authoritative = crate::merchant::ItemCost {
            stack: water.clone(),
        };
        for payment in [
            water,
            ItemStack::new("minecraft:potion", 1).with_potion("minecraft:swiftness"),
            ItemStack::new("minecraft:potion", 1),
        ] {
            assert_eq!(cost.test(&payment), authoritative.test(&payment));
        }
        assert!(cost.test(&ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water")));
        assert!(
            !cost.test(&ItemStack::new("minecraft:potion", 1).with_potion("minecraft:swiftness"))
        );
        let emerald = crate::merchant::ItemCost {
            stack: from_network(
                &decoded[0].cost_b.clone().unwrap().into(),
                &builtin,
                &dynamic,
            ),
        };
        assert!(emerald.test(&ItemStack::new("minecraft:emerald", 2)));
    }

    /// An `attack_range` patch keeps vanilla's field names across the wire: the
    /// creative reach is `min_creative_reach`/`max_creative_reach`, not an
    /// invented momentum, so predicates and `/data` read what the server sent.
    #[test]
    fn an_attack_range_patch_keeps_vanillas_field_names() {
        use horizon_protocol::buf::{Reader, Writer};
        use horizon_protocol::item::{Component, Slot, Stack};
        let mut components = vec![String::new(); component::ATTACK_RANGE as usize + 1];
        components[component::ATTACK_RANGE as usize] = "minecraft:attack_range".into();
        let items = ["minecraft:air", "minecraft:diamond_spear"];
        let names = |names: &[&str]| Ids::from_names(names.iter().map(|s| s.to_string()).collect());
        let builtin = Builtin {
            registries: [
                ("minecraft:item".to_owned(), names(&items)),
                (
                    "minecraft:data_component_type".to_owned(),
                    Ids::from_names(components),
                ),
            ]
            .into(),
        };
        let mut wire = Stack::new(1, 1);
        wire.added.push((
            component::ATTACK_RANGE,
            Component::AttackRange([1.0, 6.5, 2.0, 6.0, 0.5, 1.5]),
        ));
        let mut w = Writer::new();
        Slot::write(&Some(wire), &mut w);
        let wire = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
        let back = from_network(&wire, &builtin, &Dynamic::default());
        let tag = back
            .data()
            .and_then(|d| d.other("minecraft:attack_range"))
            .cloned()
            .expect("the component is kept");
        let field = |name: &str| tag.get(name).cloned();
        assert_eq!(
            field("min_creative_reach"),
            Some(Tag::Float(2.0f32.to_bits()))
        );
        assert_eq!(
            field("max_creative_reach"),
            Some(Tag::Float(6.0f32.to_bits()))
        );
        assert_eq!(field("hitbox_margin"), Some(Tag::Float(0.5f32.to_bits())));
        assert_eq!(field("min_attack_momentum"), None);
        assert_eq!(field("max_attack_momentum"), None);
    }

    /// A potion with no type, a colour, a name and a custom effect keeps all
    /// of them across the wire (`PotionContents.STREAM_CODEC`), so the client
    /// colours the bottle from the effect and lists it.
    #[test]
    fn custom_potion_contents_survive_the_wire() {
        use horizon_protocol::buf::{Reader, Writer};
        use horizon_protocol::item::Slot;
        let mut components = vec![String::new(); component::POTION_CONTENTS as usize + 1];
        components[component::POTION_CONTENTS as usize] = "minecraft:potion_contents".into();
        let items = ["minecraft:air", "minecraft:potion"];
        let names = |names: &[&str]| Ids::from_names(names.iter().map(|s| s.to_string()).collect());
        let builtin = Builtin {
            registries: [
                ("minecraft:item".to_owned(), names(&items)),
                (
                    "minecraft:data_component_type".to_owned(),
                    Ids::from_names(components),
                ),
                (
                    "minecraft:mob_effect".to_owned(),
                    names(&["minecraft:speed", "minecraft:slowness"]),
                ),
            ]
            .into(),
        };

        let dynamic = Dynamic::default();
        let effect = Tag::compound([
            ("id", Tag::String("minecraft:slowness".into())),
            ("amplifier", Tag::Int(2)),
            ("duration", Tag::Int(600)),
            ("ambient", Tag::Byte(1)),
            ("show_particles", Tag::Byte(0)),
            (
                "hidden_effect",
                Tag::compound([("amplifier", Tag::Int(1)), ("duration", Tag::Int(100))]),
            ),
        ]);
        let mut potion = ItemStack::new("minecraft:potion", 1);
        potion.data_mut().potion_extra = vec![
            ("custom_color".into(), Tag::Int(0x00FF_8800)),
            ("custom_effects".into(), Tag::List(vec![effect])),
            ("custom_name".into(), Tag::String("tea".into())),
        ];
        let wire = crate::lan::guest::stack_to_network(
            |name| items.iter().position(|i| *i == name).unwrap_or(0) as i32,
            |registry, name| builtin.get(registry)?.id(name),
            &Some(potion),
        );
        let mut w = Writer::new();
        Slot::write(&wire, &mut w);
        let wire = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
        let back = from_network(&wire, &builtin, &dynamic);
        assert_eq!(back.potion(), None);
        assert_eq!(
            back.custom_potion_effects(),
            [("minecraft:slowness".to_owned(), 600, 2)]
        );
        let instances = crate::brewing::contents_instances(&back);
        assert_eq!(instances.len(), 1);
        assert!(instances[0].ambient && !instances[0].visible);
        let extra = |key: &str| {
            back.data()
                .and_then(|d| d.potion_extra.iter().find(|(k, _)| k == key))
                .map(|(_, v)| v.clone())
        };
        let Some(Tag::List(effects)) = extra("custom_effects") else {
            panic!("no custom effects");
        };
        // The icon follows the particles when the saved effect has no flag.
        assert_eq!(effects[0].get("show_icon"), Some(&Tag::Byte(0)));
        let hidden = effects[0].get("hidden_effect").unwrap();
        assert_eq!(hidden.get("duration"), Some(&Tag::Int(100)));
        assert_eq!(extra("custom_color"), Some(Tag::Int(0x00FF_8800)));
        assert_eq!(extra("custom_name"), Some(Tag::String("tea".into())));
    }

    /// A bundle's contents cross the wire, so a server's client can draw
    /// its tooltip (BundleContents' stream codec: a list of templates).
    #[test]
    fn a_bundle_keeps_its_contents_across_the_wire() {
        let mut components = vec![String::new(); 60];
        components[component::BUNDLE_CONTENTS as usize] = "minecraft:bundle_contents".into();
        let items = ["minecraft:air", "minecraft:bundle", "minecraft:stone"];
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".to_owned(),
                    Ids::from_names(items.iter().map(|s| s.to_string()).collect()),
                ),
                (
                    "minecraft:data_component_type".to_owned(),
                    Ids::from_names(components),
                ),
            ]
            .into(),
        };
        let dynamic = Dynamic {
            registries: Default::default(),
            ..Default::default()
        };
        let mut bundle = ItemStack::new("minecraft:bundle", 1);
        bundle.data_mut().bundle_contents = vec![ItemStack::new("minecraft:stone", 32)];
        let wire = crate::lan::guest::stack_to_network(
            |name| items.iter().position(|i| *i == name).unwrap_or(0) as i32,
            |_, _| None,
            &Some(bundle),
        )
        .unwrap();
        let back = from_network(&wire, &builtin, &dynamic);
        let contents = &back.data().expect("components").bundle_contents;
        assert_eq!(contents.len(), 1);
        assert_eq!(
            (&*contents[0].item, contents[0].count),
            ("minecraft:stone", 32)
        );
    }

    /// `custom_model_data` and `item_model` reach the client, whose item
    /// model reads them (#4916): single player's window gets its stacks this way.
    #[test]
    fn model_components_cross_the_wire() {
        let mut components = vec![String::new(); 60];
        components[component::ITEM_MODEL as usize] = "minecraft:item_model".into();
        components[component::CUSTOM_MODEL_DATA as usize] = "minecraft:custom_model_data".into();
        let items = ["minecraft:air", "minecraft:stick"];
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".to_owned(),
                    Ids::from_names(items.iter().map(|s| s.to_string()).collect()),
                ),
                (
                    "minecraft:data_component_type".to_owned(),
                    Ids::from_names(components),
                ),
            ]
            .into(),
        };
        let given = crate::item_data::command_components(
            "[item_model='minecraft:emerald',custom_model_data={floats:[0.5f],flags:[1b],\
             strings:['gold'],colors:[16711680,[0.0f,1.0f,0.0f]]}]",
        )
        .unwrap();
        let (damage, extra) = crate::item_data::decode_components(Some(&given));
        let stick = ItemStack {
            damage,
            extra,
            ..ItemStack::new("minecraft:stick", 1)
        };
        let wire = crate::lan::guest::stack_to_network(
            |name| items.iter().position(|i| *i == name).unwrap_or(0) as i32,
            |_, _| None,
            &Some(stick),
        )
        .unwrap();
        let back = from_network(&wire, &builtin, &Dynamic::default());
        let data = back.data().expect("components");
        assert_eq!(
            crate::save::text(data.other("minecraft:item_model")).as_deref(),
            Some("minecraft:emerald")
        );
        let cmd = data
            .other("minecraft:custom_model_data")
            .expect("custom_model_data");
        let list = |key: &str| match cmd.get(key) {
            Some(Tag::List(l)) => l.clone(),
            other => panic!("{key}: {other:?}"),
        };
        assert_eq!(list("floats"), [Tag::Float(0.5f32.to_bits())]);
        assert_eq!(list("flags"), [Tag::Byte(1)]);
        assert_eq!(list("strings"), [Tag::String("gold".into())]);
        // The float triple arrives as the opaque int vanilla's codec makes of it.
        assert_eq!(
            list("colors"),
            [Tag::Int(16711680), Tag::Int(0xFF00FF00u32 as i32)]
        );
    }

    /// Both effective kinetic replacements and removals reach the client through
    /// the inventory stream, including fields that do not affect the pose.
    #[test]
    fn kinetic_patches_survive_inventory_bytes() {
        use horizon_protocol::{buf::Writer, item::Slot, registry::SyncedNames};
        let mut components = vec![String::new(); component::KINETIC_WEAPON as usize + 1];
        components[component::KINETIC_WEAPON as usize] = "minecraft:kinetic_weapon".into();
        let mut sounds = vec![String::new(); 703];
        sounds[702] = "minecraft:entity.generic.eat".into();
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".into(),
                    Ids::from_names(vec!["minecraft:air".into(), "minecraft:iron_spear".into()]),
                ),
                (
                    "minecraft:data_component_type".into(),
                    Ids::from_names(components),
                ),
                ("minecraft:sound_event".into(), Ids::from_names(sounds)),
            ]
            .into(),
        };
        // Payloads and component hashes from the real 26.3 KineticWeapon codec.
        for (patch, payload, hash) in [
            ("{}", "0a00000000000000003f8000000000", -982207288),
            (
                "{contact_cooldown_ticks:7,delay_ticks:40.0d,dismount_conditions:{max_duration_ticks:200.0f,min_speed:14.0f},knockback_conditions:{max_duration_ticks:400,min_relative_speed:5.0f},damage_conditions:{max_duration_ticks:600},forward_movement:0.5f,damage_multiplier:2.0f,sound:'minecraft:entity.generic.eat',hit_sound:{sound_id:'test:hit',range:12.0f}}",
                "072801c80141600000000000000190030000000040a0000001d80400000000000000003f0000004000000001bf05010008746573743a6869740141400000",
                -2132767252,
            ),
            (
                "{delay_ticks:40,sound:'entity.generic.eat'}",
                "0a28000000000000003f80000001bf0500",
                211783960,
            ),
            (
                "{delay_ticks:40,sound:{sound_id:'entity.generic.eat'}}",
                "0a28000000000000003f80000001001c6d696e6563726166743a656e746974792e67656e657269632e6561740000",
                -607516834,
            ),
            (
                "{delay_ticks:40,sound:{sound_id:'minecraft:entity.generic.eat',range:'oops'}}",
                "0a28000000000000003f80000001001c6d696e6563726166743a656e746974792e67656e657269632e6561740000",
                -607516834,
            ),
            (
                "{delay_ticks:40,hit_sound:'entity.generic.eat'}",
                "0a28000000000000003f8000000001bf05",
                -1337610829,
            ),
            (
                "{delay_ticks:40,hit_sound:{sound_id:'entity.generic.eat'}}",
                "0a28000000000000003f8000000001001c6d696e6563726166743a656e746974792e67656e657269632e65617400",
                -1544992499,
            ),
            (
                "{delay_ticks:40,hit_sound:{sound_id:'minecraft:entity.generic.eat',range:'oops'}}",
                "0a28000000000000003f8000000001001c6d696e6563726166743a656e746974792e67656e657269632e65617400",
                -1544992499,
            ),
        ] {
            let component = horizon_core::nbt::parse_snbt(patch).unwrap().0;
            for removed in [false, true] {
                let key = if removed {
                    "!minecraft:kinetic_weapon"
                } else {
                    "minecraft:kinetic_weapon"
                };
                let (_, extra) = crate::item_data::decode_components(Some(&Tag::compound([(
                    key,
                    component.clone(),
                )])));
                let source = ItemStack {
                    extra,
                    ..ItemStack::new("minecraft:iron_spear", 1)
                };
                let sent = crate::lan::guest::stack_to_network(
                    |_| 1,
                    |registry, name| builtin.get(registry)?.id(name),
                    &Some(source),
                );
                let mut w = Writer::new();
                Slot::write(&sent, &mut w);
                let mut r = Reader::new(&w.data);
                let received = Slot::read(&mut r).unwrap().unwrap();
                assert_eq!(r.remaining(), 0);
                let back = from_network(&received, &builtin, &Dynamic::default());
                let value = back.data().unwrap().other(key).unwrap();
                if removed {
                    assert!(received.removed.contains(&component::KINETIC_WEAPON));
                } else {
                    let ticks = |key| horizon_world::datafix::dynamic::as_int(value.get(key), -1);
                    assert_eq!(ticks("delay_ticks"), if patch == "{}" { 0 } else { 40 });
                    let kinetic = received.component(component::KINETIC_WEAPON).unwrap();
                    let Component::Raw(bytes) = kinetic else {
                        panic!("kinetic stream payload")
                    };
                    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                    assert_eq!(hex, payload);
                    let dynamic = Dynamic::default();
                    let names = SyncedNames {
                        builtin: &builtin,
                        dynamic: &dynamic,
                    };
                    assert_eq!(kinetic.hash(component::KINETIC_WEAPON, &names), Some(hash));
                    let full = patch.starts_with("{contact_cooldown_ticks");
                    assert_eq!(ticks("contact_cooldown_ticks"), if full { 7 } else { 10 });
                    if full {
                        assert_eq!(
                            value
                                .get("dismount_conditions")
                                .unwrap()
                                .get("max_duration_ticks"),
                            Some(&Tag::Int(200))
                        );
                        assert_eq!(
                            value
                                .get("knockback_conditions")
                                .unwrap()
                                .get("min_relative_speed"),
                            Some(&Tag::Float(5.0f32.to_bits()))
                        );
                        assert_eq!(
                            value
                                .get("damage_conditions")
                                .unwrap()
                                .get("max_duration_ticks"),
                            Some(&Tag::Int(600))
                        );
                        assert_eq!(value.get("sound"), component.get("sound"));
                        assert_eq!(value.get("hit_sound"), component.get("hit_sound"));
                        assert_eq!(
                            value.get("forward_movement"),
                            component.get("forward_movement")
                        );
                        assert_eq!(
                            value.get("damage_multiplier"),
                            component.get("damage_multiplier")
                        );
                    }
                    // Re-encoding the decoded saved component must reproduce the
                    // actual stream bytes, including every non-pose field.
                    let sent_again = crate::lan::guest::stack_to_network(
                        |_| 1,
                        |registry, name| builtin.get(registry)?.id(name),
                        &Some(back),
                    );
                    let mut again = Writer::new();
                    Slot::write(&sent_again, &mut again);
                    assert_eq!(again.data, w.data);
                }
            }
        }
    }

    /// An unbreakable damaged stack must keep both components through inventory
    /// sync, including the integrated server's window (#5721).
    #[test]
    fn unbreakable_survives_inventory_sync() {
        use horizon_protocol::buf::{Codec, Reader, Writer};
        use horizon_protocol::item::Slot;
        let mut components = vec![String::new(); component::UNBREAKABLE as usize + 1];
        components[component::DAMAGE as usize] = "minecraft:damage".into();
        components[component::UNBREAKABLE as usize] = "minecraft:unbreakable".into();
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".into(),
                    Ids::from_names(vec!["minecraft:air".into(), "minecraft:diamond_hoe".into()]),
                ),
                (
                    "minecraft:data_component_type".into(),
                    Ids::from_names(components),
                ),
            ]
            .into(),
        };
        for unbreakable in [false, true] {
            let mut hoe = ItemStack::new("minecraft:diamond_hoe", 1);
            hoe.damage = 58;
            let marker = Tag::Compound(Default::default());
            if unbreakable {
                hoe.data_mut()
                    .set_other("minecraft:unbreakable", Some(marker.clone()));
            }
            let sent = crate::lan::guest::stack_to_network(|_| 1, |_, _| None, &Some(hoe));
            let mut w = Writer::new();
            Slot::write(&sent, &mut w);
            let mut r = Reader::new(&w.data);
            let received = Slot::read(&mut r).unwrap().unwrap();
            assert_eq!(r.remaining(), 0);
            assert_eq!(
                received.component(component::UNBREAKABLE),
                unbreakable.then_some(&Component::Unit)
            );
            let back = from_network(&received, &builtin, &Dynamic::default());
            assert_eq!(
                (&*back.item, back.count, back.damage),
                ("minecraft:diamond_hoe", 1, 58)
            );
            assert_eq!(
                back.data().and_then(|d| d.other("minecraft:unbreakable")),
                unbreakable.then_some(&marker)
            );
        }
    }

    /// A silk-touched hive's bees and honey level reach the client, which reads
    /// them for the hive's tooltip, its bundle weight and whether it stacks; an
    /// empty hive sends neither, its item's defaults.
    #[test]
    fn hive_bees_and_honey_survive_inventory_sync() {
        use horizon_protocol::buf::{Codec, Reader, Writer};
        use horizon_protocol::item::Slot;
        let mut components = vec![String::new(); component::BEES as usize + 1];
        components[component::BEES as usize] = "minecraft:bees".into();
        components[component::BLOCK_STATE as usize] = "minecraft:block_state".into();
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".into(),
                    Ids::from_names(vec!["minecraft:air".into(), "minecraft:beehive".into()]),
                ),
                (
                    "minecraft:entity_type".into(),
                    Ids::from_names(vec!["minecraft:allay".into(), "minecraft:bee".into()]),
                ),
                (
                    "minecraft:data_component_type".into(),
                    Ids::from_names(components),
                ),
            ]
            .into(),
        };
        let ids = |registry: &str, name: &str| {
            (registry == "minecraft:entity_type" && name == "minecraft:bee").then_some(1)
        };
        let bee = |ticks: i32, min_ticks: i32, age: i32| {
            Tag::compound([
                (
                    "entity_data",
                    Tag::compound([
                        ("id", Tag::String("minecraft:bee".into())),
                        ("Age", Tag::Int(age)),
                    ]),
                ),
                ("ticks_in_hive", Tag::Int(ticks)),
                ("min_ticks_in_hive", Tag::Int(min_ticks)),
            ])
        };
        let sync = |hive: ItemStack| {
            let sent = crate::lan::guest::stack_to_network(|_| 1, ids, &Some(hive));
            let mut w = Writer::new();
            Slot::write(&sent, &mut w);
            let mut r = Reader::new(&w.data);
            let received = Slot::read(&mut r).unwrap().unwrap();
            assert_eq!(r.remaining(), 0);
            let carried = [component::BEES, component::BLOCK_STATE]
                .map(|kind| received.component(kind).is_some());
            (
                carried,
                from_network(&received, &builtin, &Dynamic::default()),
            )
        };
        let other =
            |stack: &ItemStack, name: &str| stack.data().and_then(|d| d.other(name)).cloned();

        let bees = Tag::List(vec![bee(120, 600, 0), bee(0, 2400, -24000)]);
        let honey = Tag::compound([("honey_level", Tag::String("3".into()))]);
        let mut full = ItemStack::new("minecraft:beehive", 1);
        full.data_mut()
            .set_other("minecraft:bees", Some(bees.clone()));
        full.data_mut()
            .set_other("minecraft:block_state", Some(honey.clone()));
        let (carried, back) = sync(full);
        assert_eq!(carried, [true, true]);
        assert_eq!(&*back.item, "minecraft:beehive");
        assert_eq!(other(&back, "minecraft:bees"), Some(bees));
        assert_eq!(other(&back, "minecraft:block_state"), Some(honey));

        let (carried, back) = sync(ItemStack::new("minecraft:beehive", 1));
        assert_eq!(carried, [false, false]);
        assert_eq!(other(&back, "minecraft:bees"), None);
        assert_eq!(other(&back, "minecraft:block_state"), None);
    }

    /// A stack's own `tool` and `attribute_modifiers` reach the client in
    /// vanilla's stream layout (`Tool.STREAM_CODEC`,
    /// `ItemAttributeModifiers.STREAM_CODEC`) and come back as their codecs
    /// save them, so the client predicts mining and shows the tooltip from
    /// the stack, not from its item (#14641). A removed one stays removed.
    #[test]
    fn a_stacks_tool_and_attribute_modifiers_cross_the_wire() {
        use horizon_protocol::buf::{Codec, Reader, Writer};
        use horizon_protocol::item::Slot;
        let mut components = vec![String::new(); component::TOOL as usize + 1];
        components[component::ATTRIBUTE_MODIFIERS as usize] =
            "minecraft:attribute_modifiers".into();
        components[component::TOOL as usize] = "minecraft:tool".into();
        let names = |n: &[&str]| Ids::from_names(n.iter().map(|s| s.to_string()).collect());
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".into(),
                    names(&["minecraft:air", "minecraft:iron_pickaxe"]),
                ),
                (
                    "minecraft:block".into(),
                    names(&["minecraft:air", "minecraft:stone"]),
                ),
                // 26.3's first attribute ids: armor 1, attack_damage 3.
                (
                    "minecraft:attribute".into(),
                    names(&[
                        "minecraft:air_drag_modifier",
                        "minecraft:armor",
                        "minecraft:armor_toughness",
                        "minecraft:attack_damage",
                    ]),
                ),
                (
                    "minecraft:data_component_type".into(),
                    Ids::from_names(components),
                ),
            ]
            .into(),
        };
        let ids = |registry: &str, name: &str| builtin.get(registry)?.id(name);
        let s = |v: &str| Tag::String(v.into());
        let f = |v: f32| Tag::Float(v.to_bits());
        let d = |v: f64| Tag::Double(v.to_bits());
        let mut pickaxe = ItemStack::new("minecraft:iron_pickaxe", 1);
        // As `/give` parses it: doubles, a short block id.
        pickaxe.data_mut().set_other(
            "minecraft:tool",
            Some(Tag::compound([
                (
                    "rules",
                    Tag::List(vec![
                        Tag::compound([
                            ("blocks", s("#minecraft:mineable/pickaxe")),
                            ("speed", d(50.0)),
                            ("correct_for_drops", Tag::Byte(1)),
                        ]),
                        Tag::compound([
                            ("blocks", Tag::List(vec![s("stone")])),
                            ("correct_for_drops", Tag::Byte(0)),
                        ]),
                    ]),
                ),
                ("default_mining_speed", d(2.5)),
                ("can_destroy_blocks_in_creative", Tag::Byte(0)),
            ])),
        );
        pickaxe.data_mut().set_other(
            "minecraft:attribute_modifiers",
            Some(Tag::List(vec![
                Tag::compound([
                    ("type", s("attack_damage")),
                    ("id", s("base_attack_damage")),
                    ("amount", d(20.0)),
                    ("operation", s("add_value")),
                    ("slot", s("mainhand")),
                ]),
                Tag::compound([
                    ("type", s("minecraft:armor")),
                    ("id", s("minecraft:x")),
                    ("amount", Tag::Int(2)),
                    ("operation", s("add_multiplied_total")),
                    ("display", Tag::compound([("type", s("hidden"))])),
                ]),
            ])),
        );
        let sent = crate::lan::guest::stack_to_network(|_| 1, ids, &Some(pickaxe.clone()));
        let mut w = Writer::new();
        Slot::write(&sent, &mut w);
        let mut r = Reader::new(&w.data);
        let received = Slot::read(&mut r).unwrap().unwrap();
        assert_eq!(r.remaining(), 0);
        // Tool.STREAM_CODEC: two rules (a tag; one direct block), then the
        // default speed, the wear per block (1 by default) and creative breaking.
        let mut tool = Writer::new();
        tool.varint(2);
        tool.varint(0);
        tool.string("minecraft:mineable/pickaxe");
        tool.bool(true);
        tool.f32(50.0);
        tool.bool(true);
        tool.bool(true);
        tool.varint(2);
        tool.varint(1);
        tool.bool(false);
        tool.bool(true);
        tool.bool(false);
        tool.f32(2.5);
        tool.varint(1);
        tool.bool(false);
        assert_eq!(
            received.component(component::TOOL),
            Some(&Component::Raw(tool.data))
        );
        // Entry.STREAM_CODEC: attribute id, modifier id, amount, operation
        // (add_value 0, add_multiplied_total 2), slot group (any 0, mainhand
        // 1), display (default 0, hidden 1).
        let mut modifiers = Writer::new();
        modifiers.varint(2);
        for (attribute, id, amount, operation, slot, display) in [
            (3, "minecraft:base_attack_damage", 20.0, 0, 1, 0),
            (1, "minecraft:x", 2.0, 2, 0, 1),
        ] {
            modifiers.varint(attribute);
            modifiers.string(id);
            modifiers.f64(amount);
            modifiers.varint(operation);
            modifiers.varint(slot);
            modifiers.varint(display);
        }
        assert_eq!(
            received.component(component::ATTRIBUTE_MODIFIERS),
            Some(&Component::Raw(modifiers.data))
        );
        let back = from_network(&received, &builtin, &Dynamic::default());
        let other = |key: &str| back.data().and_then(|d| d.other(key)).cloned();
        // The host applies the stack's strings as they are, and an attribute it
        // cannot find is skipped: the bare `attack_damage` the stack was given
        // must already be `minecraft:attack_damage` there (`Identifier.CODEC`
        // reads a bare name as `minecraft:`'s), as it is on the wire.
        let items = horizon_items::items::Items::for_tests(Default::default());
        let host = pickaxe.default_attribute_modifiers(&items);
        assert_eq!(
            host.iter()
                .map(|m| (m.attribute.as_str(), m.id.as_str()))
                .collect::<Vec<_>>(),
            [
                ("minecraft:attack_damage", "minecraft:base_attack_damage"),
                ("minecraft:armor", "minecraft:x"),
            ]
        );
        assert_eq!(host, back.default_attribute_modifiers(&items));
        assert_eq!(
            other("minecraft:tool"),
            Some(Tag::compound([
                (
                    "rules",
                    Tag::List(vec![
                        Tag::compound([
                            ("blocks", s("#minecraft:mineable/pickaxe")),
                            ("speed", f(50.0)),
                            ("correct_for_drops", Tag::Byte(1)),
                        ]),
                        Tag::compound([
                            ("blocks", s("minecraft:stone")),
                            ("correct_for_drops", Tag::Byte(0)),
                        ]),
                    ]),
                ),
                ("default_mining_speed", f(2.5)),
                ("can_destroy_blocks_in_creative", Tag::Byte(0)),
            ]))
        );
        assert_eq!(
            other("minecraft:attribute_modifiers"),
            Some(Tag::List(vec![
                Tag::compound([
                    ("type", s("minecraft:attack_damage")),
                    ("id", s("minecraft:base_attack_damage")),
                    ("amount", d(20.0)),
                    ("operation", s("add_value")),
                    ("slot", s("mainhand")),
                ]),
                Tag::compound([
                    ("type", s("minecraft:armor")),
                    ("id", s("minecraft:x")),
                    ("amount", d(2.0)),
                    ("operation", s("add_multiplied_total")),
                    ("display", Tag::compound([("type", s("hidden"))])),
                ]),
            ]))
        );

        let mut plain = ItemStack::new("minecraft:iron_pickaxe", 1);
        plain
            .data_mut()
            .set_other("!minecraft:tool", Some(Tag::Compound(Default::default())));
        let sent = crate::lan::guest::stack_to_network(|_| 1, ids, &Some(plain)).unwrap();
        assert_eq!(sent.removed, [component::TOOL]);
        assert!(sent.added.is_empty());
    }

    /// An ominous bottle's `ominous_bottle_amplifier` reaches the client
    /// through the packet's bytes, so its tooltip names the Bad Omen level.
    #[test]
    fn an_ominous_bottle_keeps_its_amplifier_across_the_wire() {
        use horizon_protocol::buf::{Codec, Reader, Writer};
        use horizon_protocol::item::Slot;
        let mut components = vec![String::new(); 80];
        components[component::OMINOUS_BOTTLE_AMPLIFIER as usize] =
            "minecraft:ominous_bottle_amplifier".into();
        let items = ["minecraft:air", "minecraft:ominous_bottle"];
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".to_owned(),
                    Ids::from_names(items.iter().map(|s| s.to_string()).collect()),
                ),
                (
                    "minecraft:data_component_type".to_owned(),
                    Ids::from_names(components),
                ),
            ]
            .into(),
        };
        let dynamic = Dynamic {
            registries: Default::default(),
            ..Default::default()
        };
        for amplifier in [None, Some(0), Some(3)] {
            let mut bottle = ItemStack::new("minecraft:ominous_bottle", 1);
            if let Some(a) = amplifier {
                bottle.data_mut().ominous_amplifier = Some(a);
            }
            let wire = crate::lan::guest::stack_to_network(
                |name| items.iter().position(|i| *i == name).unwrap_or(0) as i32,
                |_, _| None,
                &Some(bottle),
            );
            let mut w = Writer::new();
            Slot::write(&wire, &mut w);
            let mut r = Reader::new(&w.data);
            let read = Slot::read(&mut r).unwrap().unwrap();
            assert_eq!(r.remaining(), 0);
            let back = from_network(&read, &builtin, &dynamic);
            assert_eq!(
                back.data().and_then(|d| d.ominous_amplifier),
                amplifier,
                "{amplifier:?}"
            );
        }
    }

    #[test]
    fn direct_trim_uses_actual_model_on_both_sides_without_cached_wire() {
        let source = horizon_core::nbt::parse_snbt(r#"{id:"minecraft:diamond_chestplate",count:1,components:{"minecraft:trim":{material:{palette_id:"minecraft:gold",description:"Inline material"},pattern:{asset_id:"minecraft:coast",description:"Inline pattern",decal:0b}},"minecraft:custom_data":{keep:284}}}"#).unwrap().0;
        let modeled = crate::save::item_from_nbt(&source).unwrap();
        let network =
            crate::lan::guest::stack_to_network(|_| 1, |_, _| None, &Some(modeled.clone()))
                .unwrap();
        assert!(matches!(
            network.component(component::TRIM),
            Some(Component::TrimDirect { .. })
        ));
        let mut writer = horizon_protocol::buf::Writer::new();
        horizon_protocol::item::Slot::write(&Some(network), &mut writer);
        let mut reader = Reader::new(&writer.data);
        let decoded = horizon_protocol::item::Slot::read(&mut reader)
            .unwrap()
            .unwrap();
        assert_eq!(reader.remaining(), 0);
        let mut names = vec![String::new(); component::TRIM as usize + 1];
        names[component::TRIM as usize] = "minecraft:trim".into();
        names[component::CUSTOM_DATA as usize] = "minecraft:custom_data".into();
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".into(),
                    Ids::from_names(vec![
                        "minecraft:air".into(),
                        "minecraft:diamond_chestplate".into(),
                    ]),
                ),
                (
                    "minecraft:data_component_type".into(),
                    Ids::from_names(names),
                ),
            ]
            .into(),
        };
        let mut back = from_network(&decoded, &builtin, &Dynamic::default());
        back.data_mut().wire = Default::default();
        assert_eq!(back, modeled);
        assert_eq!(crate::save::item_to_nbt(&back), source);
        let again = crate::lan::guest::stack_to_network(|_| 1, |_, _| None, &Some(back)).unwrap();
        assert!(matches!(
            again.component(component::TRIM),
            Some(Component::TrimDirect { .. })
        ));
    }

    /// What a creative client sends (`stack_to_network`) comes back whole on
    /// the server: damage, both enchantment lists, repair cost, name, trim,
    /// potion and stew effects.
    #[test]
    fn a_creative_stack_keeps_its_components_across_the_wire() {
        let mut components = vec![String::new(); 60];
        for (id, name) in [
            (component::MAX_DAMAGE, "minecraft:max_damage"),
            (component::DAMAGE, "minecraft:damage"),
            (component::CUSTOM_NAME, "minecraft:custom_name"),
            (component::ITEM_NAME, "minecraft:item_name"),
            (component::ENCHANTMENTS, "minecraft:enchantments"),
            (component::POTION_CONTENTS, "minecraft:potion_contents"),
            (component::REPAIR_COST, "minecraft:repair_cost"),
            (
                component::STORED_ENCHANTMENTS,
                "minecraft:stored_enchantments",
            ),
            (component::TRIM, "minecraft:trim"),
            (
                component::SUSPICIOUS_STEW_EFFECTS,
                "minecraft:suspicious_stew_effects",
            ),
        ] {
            components[id as usize] = name.to_owned();
        }
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".to_owned(),
                    Ids::from_names(names(&[
                        "minecraft:air",
                        "minecraft:diamond_chestplate",
                        "minecraft:splash_potion",
                        "minecraft:suspicious_stew",
                    ])),
                ),
                (
                    "minecraft:data_component_type".to_owned(),
                    Ids::from_names(components),
                ),
                (
                    "minecraft:potion".to_owned(),
                    Ids::from_names(names(&["minecraft:water", "minecraft:swiftness"])),
                ),
                (
                    "minecraft:mob_effect".to_owned(),
                    Ids::from_names(names(&["minecraft:speed", "minecraft:fire_resistance"])),
                ),
            ]
            .into(),
        };
        let synced = |n: &[&str]| n.iter().map(|s| (s.to_string(), None)).collect::<Vec<_>>();
        let dynamic = Dynamic {
            registries: [
                (
                    "minecraft:enchantment".to_owned(),
                    synced(&["minecraft:protection", "minecraft:sharpness"]),
                ),
                (
                    "minecraft:trim_material".to_owned(),
                    synced(&["minecraft:gold"]),
                ),
                (
                    "minecraft:trim_pattern".to_owned(),
                    synced(&["minecraft:sentry"]),
                ),
            ]
            .into(),
            ..Default::default()
        };
        let mut stack = ItemStack::new("minecraft:diamond_chestplate", 1);
        stack.damage = 5;
        stack.enchant("minecraft:protection", 4);
        let d = stack.data_mut();
        d.set_other("minecraft:max_damage", Some(Tag::Int(500)));
        d.stored_enchantments
            .push((Arc::from("minecraft:sharpness"), 2));
        d.repair_cost = 9;
        d.custom_name = Some(Tag::String("Keeper".into()));
        // A translatable item name reaches the client as the same component.
        let item_name = Tag::compound([("translate", Tag::String("filled_map.monument".into()))]);
        d.other
            .push(("minecraft:item_name".into(), item_name.clone()));
        d.trim = Some(("minecraft:gold".into(), "minecraft:sentry".into()));
        let id = |registry: &str, name: &str| {
            builtin
                .get(registry)
                .and_then(|ids| ids.id(name))
                .or_else(|| dynamic.id(registry, name))
        };
        let wire = crate::lan::guest::stack_to_network(
            |name| {
                builtin
                    .get("minecraft:item")
                    .and_then(|i| i.id(name))
                    .unwrap_or(0)
            },
            id,
            &Some(stack.clone()),
        )
        .unwrap();
        let back = from_network(&wire, &builtin, &dynamic);
        assert_eq!(back.item, stack.item);
        assert_eq!(back.damage, 5);
        let d = back.data().expect("components");
        assert_eq!(d.other("minecraft:max_damage"), Some(&Tag::Int(500)));
        assert_eq!(d.enchantments, vec![(Arc::from("minecraft:protection"), 4)]);
        assert_eq!(
            d.stored_enchantments,
            vec![(Arc::from("minecraft:sharpness"), 2)]
        );
        assert_eq!(d.repair_cost, 9);
        assert_eq!(d.custom_name_plain().as_deref(), Some("Keeper"));
        assert_eq!(d.other("minecraft:item_name"), Some(&item_name));
        assert_eq!(
            d.trim,
            Some(("minecraft:gold".into(), "minecraft:sentry".into()))
        );
        // PotionContents: the potion is a built-in registry, as a hub's
        // `SyncData::id` treats it, so the id has to come from there.
        let potion = ItemStack::new("minecraft:splash_potion", 1).with_potion("swiftness");
        let wire = crate::lan::guest::stack_to_network(
            |name| id("minecraft:item", name).unwrap_or(0),
            id,
            &Some(potion),
        )
        .unwrap();
        assert_eq!(
            from_network(&wire, &builtin, &dynamic).potion(),
            Some("minecraft:swiftness")
        );
        // SuspiciousStewEffects, as a creative tab's stew has them: without
        // them the server's stew gives no effect when eaten (#3137).
        let mut stew = ItemStack::new("minecraft:suspicious_stew", 1);
        stew.data_mut()
            .stew_effects
            .push((Arc::from("minecraft:fire_resistance"), 60));
        let wire = crate::lan::guest::stack_to_network(
            |name| id("minecraft:item", name).unwrap_or(0),
            id,
            &Some(stew),
        )
        .unwrap();
        let back = from_network(&wire, &builtin, &dynamic);
        assert_eq!(
            back.data().map(|d| d.stew_effects.clone()),
            Some(vec![(Arc::from("minecraft:fire_resistance"), 60)])
        );
    }

    /// The raid captain's banner keeps the name, rarity and hidden pattern
    /// layers `Raid.getBannerComponentPatch` gives it, so a guest's copy reads
    /// as the ominous banner rather than a white one (#12530).
    #[test]
    fn an_ominous_banner_keeps_its_name_across_the_wire() {
        use horizon_protocol::buf::{Codec, Reader, Writer};
        use horizon_protocol::item::Slot;
        let mut components = vec![String::new(); component::BANNER_PATTERNS as usize + 1];
        for (id, name) in [
            (component::ITEM_NAME, "minecraft:item_name"),
            (component::RARITY, "minecraft:rarity"),
            (component::TOOLTIP_DISPLAY, "minecraft:tooltip_display"),
            (component::BANNER_PATTERNS, "minecraft:banner_patterns"),
        ] {
            components[id as usize] = name.to_owned();
        }
        let items = ["minecraft:air", "minecraft:white_banner"];
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".to_owned(),
                    Ids::from_names(items.iter().map(|s| s.to_string()).collect()),
                ),
                (
                    "minecraft:data_component_type".to_owned(),
                    Ids::from_names(components),
                ),
            ]
            .into(),
        };
        let layers = crate::item_data::OMINOUS_LAYERS;
        let dynamic = Dynamic {
            registries: [(
                "minecraft:banner_pattern".to_owned(),
                layers
                    .iter()
                    .map(|(pattern, _)| (format!("minecraft:{pattern}"), None))
                    .collect(),
            )]
            .into(),
            ..Default::default()
        };
        let id = |registry: &str, name: &str| {
            builtin
                .get(registry)
                .and_then(|ids| ids.id(name))
                .or_else(|| dynamic.id(registry, name))
        };
        let wire = crate::lan::guest::stack_to_network(
            |name| id("minecraft:item", name).unwrap_or(0),
            id,
            &Some(crate::mobs::raider::ominous_banner()),
        );
        // Read it as a peer does: the slot codec, then the components.
        let mut w = Writer::new();
        Slot::write(&wire, &mut w);
        let mut r = Reader::new(&w.data);
        let read = Slot::read(&mut r).unwrap().unwrap();
        assert_eq!(r.remaining(), 0);
        let back = from_network(&read, &builtin, &dynamic);
        let d = back.data().expect("components");
        assert!(d.ominous_banner, "the name reads as the ominous banner");
        assert_eq!(d.banner_patterns.len(), layers.len());
        // The modelled parts are not duplicated into `other`.
        assert_eq!(d.other("minecraft:item_name"), None);
        assert_eq!(d.other("minecraft:rarity"), None);
        assert_eq!(d.other("minecraft:tooltip_display"), None);
    }

    /// A painting's `painting/variant` (a `painting_variant` holder, id 110)
    /// crosses the wire both ways: a server's creative slot gets the variant
    /// its client picked, and a client's tooltip names the server's.
    #[test]
    fn a_painting_keeps_its_variant_across_the_wire() {
        use horizon_protocol::buf::{Codec, Reader, Writer};
        use horizon_protocol::item::Slot;
        let mut components = vec![String::new(); 111];
        components[110] = "minecraft:painting/variant".into();
        let items = ["minecraft:air", "minecraft:painting"];
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".to_owned(),
                    Ids::from_names(items.iter().map(|s| s.to_string()).collect()),
                ),
                (
                    "minecraft:data_component_type".to_owned(),
                    Ids::from_names(components),
                ),
            ]
            .into(),
        };
        let variants = ["minecraft:alban", "minecraft:kebab"];
        let dynamic = Dynamic {
            registries: [(
                "minecraft:painting_variant".to_owned(),
                variants.iter().map(|v| (v.to_string(), None)).collect(),
            )]
            .into(),
            ..Default::default()
        };
        // ItemStack.OPTIONAL_STREAM_CODEC: count 1, the painting, one added
        // component (110: the reference to kebab, its id plus one), none removed.
        let vanilla = [1u8, 1, 1, 0, 110, 2];
        let stack = Slot::read(&mut Reader::new(&vanilla)).unwrap().unwrap();
        let back = from_network(&stack, &builtin, &dynamic);
        let variant = |s: &ItemStack| {
            s.data()
                .and_then(|d| d.other("minecraft:painting/variant"))
                .cloned()
        };
        assert_eq!(variant(&back), Some(Tag::String("minecraft:kebab".into())));
        let mut alban = ItemStack::new("minecraft:painting", 1);
        alban.data_mut().set_other(
            "minecraft:painting/variant",
            Some(Tag::String("minecraft:alban".into())),
        );
        let wire = crate::lan::guest::stack_to_network(
            |name| items.iter().position(|i| *i == name).unwrap_or(0) as i32,
            |registry, name| dynamic.id(registry, name),
            &Some(alban.clone()),
        );
        let mut w = Writer::new();
        Slot::write(&wire, &mut w);
        assert_eq!(w.data, [1, 1, 1, 0, 110, 1]);
        let wire = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
        assert_eq!(
            variant(&from_network(&wire, &builtin, &dynamic)),
            variant(&alban)
        );
    }

    /// A stack's own `attribute_modifiers` (id 16) cross the wire both ways: a
    /// server's patch reaches the client's stack as the list its attributes and
    /// tooltip read in place of the item type's, a patch that removes the
    /// component leaves it none, and a host sends both on as they came.
    #[test]
    fn a_stacks_own_attribute_modifiers_cross_the_wire() {
        use horizon_items::item_data::ModifierRow;
        use horizon_protocol::buf::{Codec, Reader, Writer};
        use horizon_protocol::item::Slot;
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut components = vec![String::new(); 17];
        components[component::ATTRIBUTE_MODIFIERS as usize] =
            "minecraft:attribute_modifiers".into();
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".to_owned(),
                    Ids::from_names(names(&["minecraft:air", "minecraft:diamond_helmet"])),
                ),
                (
                    "minecraft:data_component_type".to_owned(),
                    Ids::from_names(components),
                ),
                (
                    "minecraft:attribute".to_owned(),
                    Ids::from_names(names(&[
                        "minecraft:armor",
                        "minecraft:armor_toughness",
                        "minecraft:luck",
                    ])),
                ),
            ]
            .into(),
        };
        let dynamic = Dynamic::default();
        let id = |registry: &str, name: &str| builtin.get(registry)?.id(name);
        let sent_on = |stack: ItemStack| {
            let wire = crate::lan::guest::stack_to_network(
                |name| id("minecraft:item", name).unwrap_or(0),
                id,
                &Some(stack),
            );
            let mut w = Writer::new();
            Slot::write(&wire, &mut w);
            w.data
        };
        let helmet = [ModifierRow::new(
            "minecraft:armor",
            "minecraft:armor.helmet",
            3.0,
            "add_value",
            "head",
        )];
        // ItemStack.OPTIONAL_STREAM_CODEC: one diamond helmet, one component
        // added: one entry, luck (id 2), `test:charm`, 1.5, add_value (0), the
        // head slot group (7) and the default display (0).
        let mut vanilla = Writer::new();
        for v in [1, 1, 1, 0, component::ATTRIBUTE_MODIFIERS, 1, 2] {
            vanilla.varint(v);
        }
        vanilla.string("test:charm");
        vanilla.f64(1.5);
        for v in [0, 7, 0] {
            vanilla.varint(v);
        }
        let stack = Slot::read(&mut Reader::new(&vanilla.data))
            .unwrap()
            .unwrap();
        let back = from_network(&stack, &builtin, &dynamic);
        assert_eq!(
            &*back.default_attribute_modifiers_or(&helmet),
            [ModifierRow::new(
                "minecraft:luck",
                "test:charm",
                1.5,
                "add_value",
                "head"
            )]
        );
        assert_eq!(sent_on(back), vanilla.data);
        // The same helmet with the component removed: no modifiers at all.
        let removed = [1, 1, 0, 1, component::ATTRIBUTE_MODIFIERS as u8];
        let stack = Slot::read(&mut Reader::new(&removed)).unwrap().unwrap();
        let back = from_network(&stack, &builtin, &dynamic);
        assert!(back.default_attribute_modifiers_or(&helmet).is_empty());
        assert_eq!(sent_on(back), removed);
    }

    /// A sign picked with its data (`SignBlockEntity.collectImplicitComponents`)
    /// keeps its text across the wire both ways: `sign_text_front` and
    /// `sign_text_back` (ids 119 and 120, `SignText.STREAM_CODEC`) reach the
    /// client's stack, whose own placement puts the text on the sign (#8102).
    #[test]
    fn a_signs_text_crosses_the_wire() {
        use horizon_protocol::buf::{Reader, Writer};
        use horizon_protocol::item::Slot;
        let mut components = vec![String::new(); 121];
        components[119] = "minecraft:sign_text_front".into();
        components[120] = "minecraft:sign_text_back".into();
        let items = ["minecraft:air", "minecraft:oak_sign"];
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".to_owned(),
                    Ids::from_names(items.iter().map(|s| s.to_string()).collect()),
                ),
                (
                    "minecraft:data_component_type".to_owned(),
                    Ids::from_names(components),
                ),
            ]
            .into(),
        };
        let dynamic = Dynamic::default();
        let line = |s: &str| Tag::String(s.into());
        let text = |lines: [&str; 4], color: &str, glowing: i8| {
            Tag::compound([
                ("messages", Tag::List(lines.map(line).to_vec())),
                ("color", Tag::String(color.into())),
                ("has_glowing_text", Tag::Byte(glowing)),
            ])
        };
        let front = text(["Line one", "Line two", "", "Line four"], "black", 0);
        let back = text(["", "back", "", ""], "red", 1);
        let mut sign = ItemStack::new("minecraft:oak_sign", 1);
        sign.data_mut()
            .set_other("minecraft:sign_text_front", Some(front.clone()));
        sign.data_mut()
            .set_other("minecraft:sign_text_back", Some(back.clone()));
        let wire = crate::lan::guest::stack_to_network(
            |name| items.iter().position(|i| *i == name).unwrap_or(0) as i32,
            |_, _| None,
            &Some(sign),
        );
        let mut w = Writer::new();
        Slot::write(&wire, &mut w);
        let wire = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
        let client = from_network(&wire, &builtin, &dynamic);
        let data = client.data().expect("the sign's components");
        assert_eq!(data.other("minecraft:sign_text_front"), Some(&front));
        assert_eq!(data.other("minecraft:sign_text_back"), Some(&back));
    }

    /// `minecraft:custom_data` and `minecraft:custom_model_data` are part of
    /// vanilla's DataComponentPatch, so they must cross integrated-server/LAN
    /// inventory sync like any other component (item models read them back:
    /// `item_model.rs`'s `custom_data_at`).
    #[test]
    fn custom_data_and_custom_model_data_survive_lan_sync() {
        use horizon_protocol::buf::{Reader, Writer};
        use horizon_protocol::item::Slot;
        let mut components = vec![String::new(); component::CUSTOM_MODEL_DATA as usize + 1];
        components[component::CUSTOM_DATA as usize] = "minecraft:custom_data".into();
        components[component::CUSTOM_MODEL_DATA as usize] = "minecraft:custom_model_data".into();
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".into(),
                    Ids::from_names(vec!["minecraft:air".into(), "minecraft:stick".into()]),
                ),
                (
                    "minecraft:data_component_type".into(),
                    Ids::from_names(components),
                ),
            ]
            .into(),
        };
        let dynamic = Dynamic::default();
        let mut item = ItemStack::new("minecraft:stick", 1);
        item.data_mut().set_other(
            "minecraft:custom_data",
            Some(Tag::compound([(
                "mymod_material",
                Tag::String("ruby".into()),
            )])),
        );
        item.data_mut().set_other(
            "minecraft:custom_model_data",
            Some(Tag::compound([
                ("colors", Tag::List(vec![Tag::Int(0x00a0_a0a0)])),
                ("flags", Tag::List(vec![Tag::Byte(1)])),
                ("floats", Tag::List(vec![Tag::Float(1.0f32.to_bits())])),
                ("strings", Tag::List(vec![Tag::String("mymod:ruby".into())])),
            ])),
        );
        let wire = crate::lan::guest::stack_to_network(
            |name| builtin.get("minecraft:item").unwrap().id(name).unwrap(),
            |_, _| None,
            &Some(item.clone()),
        );
        let mut w = Writer::new();
        Slot::write(&wire, &mut w);
        let received = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
        let back = from_network(&received, &builtin, &dynamic);
        let other = |s: &ItemStack, id: &str| s.data().and_then(|d| d.other(id)).cloned();
        assert_eq!(
            other(&back, "minecraft:custom_data"),
            other(&item, "minecraft:custom_data")
        );
        assert_eq!(
            other(&back, "minecraft:custom_model_data"),
            other(&item, "minecraft:custom_model_data")
        );
    }

    #[test]
    fn rarity_survives_lan_sync_and_enchantment_upgrade() {
        use horizon_protocol::buf::{Reader, Writer};
        use horizon_protocol::item::Slot;
        use horizon_protocol::registry::Ids;
        let mut components = vec![String::new(); component::RARITY as usize + 1];
        components[component::RARITY as usize] = "minecraft:rarity".into();
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".into(),
                    Ids::from_names(vec!["minecraft:air".into(), "minecraft:stick".into()]),
                ),
                (
                    "minecraft:data_component_type".into(),
                    Ids::from_names(components),
                ),
            ]
            .into(),
        };
        let dynamic = Dynamic::default();
        let mut item = ItemStack::new("minecraft:stick", 1);
        item.data_mut()
            .set_other("minecraft:rarity", Some(Tag::String("epic".into())));
        item.enchant("minecraft:aqua_affinity", 1);

        let wire = crate::lan::guest::stack_to_network(
            |name| builtin.get("minecraft:item").unwrap().id(name).unwrap(),
            |_, _| None,
            &Some(item.clone()),
        );
        let mut w = Writer::new();
        Slot::write(&wire, &mut w);
        let received = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
        assert_eq!(
            received.component(component::RARITY),
            Some(&Component::Int(3))
        );

        let back = from_network(&received, &builtin, &dynamic);
        assert_eq!(
            back.data().and_then(|d| d.other("minecraft:rarity")),
            Some(&Tag::String("epic".into()))
        );
        assert_eq!(crate::item_tooltip::rarity(&back, "common"), "epic");
    }

    /// A cobblestone stack of 20 whose own limit is 16, plus a custom-data
    /// marker, comes back with the same count, limit and marker. Removing the
    /// component is a `!minecraft:max_stack_size` patch.
    #[test]
    fn a_stack_keeps_its_max_stack_size_across_the_wire() {
        use horizon_protocol::buf::{Reader, Writer};
        use horizon_protocol::item::Slot;
        let mut components = vec![String::new(); 2];
        components[component::CUSTOM_DATA as usize] = "minecraft:custom_data".into();
        components[component::MAX_STACK_SIZE as usize] = "minecraft:max_stack_size".into();
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".into(),
                    Ids::from_names(vec!["minecraft:air".into(), "minecraft:cobblestone".into()]),
                ),
                (
                    "minecraft:data_component_type".into(),
                    Ids::from_names(components),
                ),
            ]
            .into(),
        };
        let dynamic = Dynamic::default();
        let marker = Tag::compound([("marker", Tag::Byte(1))]);
        let mut item = ItemStack::new("minecraft:cobblestone", 20);
        item.data_mut()
            .set_other("minecraft:max_stack_size", Some(Tag::Int(16)));
        item.data_mut()
            .set_other("minecraft:custom_data", Some(marker.clone()));
        let wire = crate::lan::guest::stack_to_network(
            |name| builtin.get("minecraft:item").unwrap().id(name).unwrap(),
            |_, _| None,
            &Some(item),
        )
        .unwrap();
        let mut w = Writer::new();
        Slot::write(&Some(wire), &mut w);
        let received = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
        assert_eq!(received.count, 20);
        assert_eq!(
            received.component(component::MAX_STACK_SIZE),
            Some(&Component::Int(16))
        );
        let back = from_network(&received, &builtin, &dynamic);
        assert_eq!(back.count, 20);
        assert_eq!(
            back.data()
                .and_then(|d| d.other("minecraft:max_stack_size")),
            Some(&Tag::Int(16))
        );
        assert_eq!(
            back.data().and_then(|d| d.other("minecraft:custom_data")),
            Some(&marker)
        );

        let mut cleared = ItemStack::new("minecraft:cobblestone", 1);
        cleared.data_mut().set_other(
            "!minecraft:max_stack_size",
            Some(Tag::Compound(Default::default())),
        );
        let wire = crate::lan::guest::stack_to_network(
            |name| builtin.get("minecraft:item").unwrap().id(name).unwrap(),
            |_, _| None,
            &Some(cleared),
        )
        .unwrap();
        assert!(wire.removed.contains(&component::MAX_STACK_SIZE));
        let back = from_network(&wire, &builtin, &dynamic);
        assert!(
            back.data()
                .is_some_and(|d| d.other("!minecraft:max_stack_size").is_some())
        );
    }

    #[test]
    fn a_network_disc_without_jukebox_playable_omits_the_song_tooltip() {
        use crate::item_tooltip::{jukebox_line, name_line, tooltip_display};
        use horizon_protocol::item::Slot;

        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".into(),
                    Ids::from_names(vec![
                        "minecraft:air".into(),
                        "minecraft:music_disc_13".into(),
                    ]),
                ),
                (
                    "minecraft:data_component_type".into(),
                    Ids::from_names(component::NAMES.iter().map(|s| s.to_string()).collect()),
                ),
            ]
            .into(),
        };
        let disc = crate::items::ItemInfo {
            jukebox_song: Some("minecraft:13".into()),
            ..Default::default()
        };
        let song = |wire: Stack| {
            let mut w = Writer::new();
            Slot::write(&Some(wire), &mut w);
            let received = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
            let stack = from_network(&received, &builtin, &Dynamic::default());
            assert_eq!(name_line(&stack, &|_| None), "Test");
            jukebox_line(&stack, Some(&disc), &tooltip_display(&stack), &|_| None)
        };
        let mut wire = Stack::new(1, 1);
        wire.added.push((
            component::ITEM_NAME,
            Component::Text(Tag::String("Test".into())),
        ));
        assert_eq!(
            song(wire.clone()).as_deref(),
            Some("jukebox_song.minecraft.13")
        );
        wire.removed.push(component::JUKEBOX_PLAYABLE);
        assert_eq!(song(wire), None);
    }

    /// A server-sent `golden_sword[!minecraft:tool]` patch decodes to a
    /// `!minecraft:tool` marker, so readers that gate on the tool component
    /// (mining, and the piglin arm pose) see the removal instead of the
    /// sword's prototype default.
    #[test]
    fn a_network_tool_removal_reaches_the_decoded_stack() {
        let mut components = vec![String::new(); component::TOOL as usize + 1];
        components[component::TOOL as usize] = "minecraft:tool".into();
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".into(),
                    Ids::from_names(vec![
                        "minecraft:air".into(),
                        "minecraft:golden_sword".into(),
                    ]),
                ),
                (
                    "minecraft:data_component_type".into(),
                    Ids::from_names(components),
                ),
            ]
            .into(),
        };
        let dynamic = Dynamic::default();
        let mut wire = Stack::new(1, 1);
        wire.removed.push(component::TOOL);
        let back = from_network(&wire, &builtin, &dynamic);
        assert_eq!(&*back.item, "minecraft:golden_sword");
        assert!(
            back.data()
                .is_some_and(|d| d.other("!minecraft:tool").is_some()),
            "{back:?}"
        );
    }

    #[test]
    fn from_network_normalises_unknown_air_and_empty_stacks_to_empty() {
        let builtin = Builtin {
            registries: [(
                "minecraft:item".into(),
                horizon_protocol::registry::Ids::from_names(vec![
                    "minecraft:air".into(),
                    "minecraft:stone".into(),
                ]),
            )]
            .into(),
        };
        let dynamic = Dynamic::default();
        let mut unknown = Stack::new(999, 7);
        unknown.wire = horizon_protocol::item::WirePatch(Some(Arc::from([0u8, 0])));
        for wire in [
            unknown,
            Stack::new(0, 5),
            Stack::new(1, 0),
            Stack::new(1, -2),
        ] {
            let decoded = from_network(&wire, &builtin, &dynamic);
            assert_eq!(decoded, ItemStack::new("minecraft:air", 0));
            assert!(decoded.extra.is_none());
        }

        let stone = from_network(&Stack::new(1, 3), &builtin, &dynamic);
        assert_eq!(stone, ItemStack::new("minecraft:stone", 3));
    }

    /// `Equippable.swappable` comes from the stack's component, saved or the
    /// server's patch, and its slot does too.
    #[test]
    fn equippable_swappable_comes_from_the_stack() {
        let items = crate::items::Items::for_tests(Default::default());
        let mut helmet = ItemStack::new("minecraft:iron_helmet", 1);
        helmet.data_mut().set_other(
            "minecraft:equippable",
            Some(Tag::compound([("slot", Tag::String("head".into()))])),
        );
        assert_eq!(equippable_slot(&helmet, &items).as_deref(), Some("head"));
        assert!(equippable(&helmet, &items).unwrap().swappable);

        helmet.data_mut().set_other(
            "minecraft:equippable",
            Some(Tag::compound([
                ("slot", Tag::String("head".into())),
                ("swappable", Tag::Byte(0)),
            ])),
        );
        assert_eq!(equippable_slot(&helmet, &items).as_deref(), Some("head"));
        assert!(!equippable(&helmet, &items).unwrap().swappable);

        // The server's patch: slot 4 (head), a registry sound (26.4: present, then the holder), no asset id,
        // camera overlay or allowed entities, dispensable and swappable false,
        // then the fields this reader doesn't keep (damageOnHurt,
        // equipOnInteract and canBeSheared false, a registry shearing sound).
        // A patch carries the whole component, not just the prefix read here.
        // Both sounds are optional since 26.4, so each has its presence flag.
        let mut bytes = vec![4, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1];
        let mut patch = vec![1, 0, component::EQUIPPABLE as u8, bytes.len() as u8];
        patch.append(&mut bytes);
        let mut stick = ItemStack::new("minecraft:stick", 1);
        stick.data_mut().wire = crate::item_data::Wire::new(stick.clone(), Arc::from(patch));
        assert_eq!(equippable_slot(&stick, &items).as_deref(), Some("head"));
        assert!(!equippable(&stick, &items).unwrap().swappable);
    }

    /// A patch's `equippable` value: slot 4 (head), a registry sound, no asset
    /// id or camera overlay, `allowedEntities` appended by `entities`, then
    /// `dispensable` and `swappable` both false, then the fields after them.
    fn equippable_value(entities: impl FnOnce(&mut Writer)) -> Vec<u8> {
        let mut w = Writer::new();
        w.varint(4);
        w.bool(true); // the equip sound is optional since 26.4
        w.varint(1);
        w.bool(false);
        w.bool(false);
        w.bool(true);
        entities(&mut w);
        w.bool(false);
        w.bool(false);
        // damageOnHurt, equipOnInteract, canBeSheared and shearingSound are
        // part of the component even though this reader keeps none of them.
        w.bool(false);
        w.bool(false);
        w.bool(false);
        w.bool(true);
        w.varint(1);
        w.data
    }

    /// `Equippable.STREAM_CODEC` reads `allowedEntities` as a tag's id directly
    /// after the 0, or a count of one plus entity type ids, then `dispensable`
    /// and `swappable`: the extra int before the tag this reader once read
    /// misaligned it and lost the flags.
    #[test]
    fn an_equippable_patch_reads_its_allowed_entities() {
        let tag = "minecraft:can_equip_saddle";
        let value = equippable_value(|w| {
            w.varint(0);
            w.string(tag);
        });
        let (decoded, allowed) = decode_equippable(&value).unwrap();
        assert_eq!(decoded.slot, "head");
        assert!(!decoded.swappable);
        assert_eq!(allowed, Some(AllowedEntities::Tag(tag.into())));

        // The same value on a stack: the server's patch sets the slot and the
        // swappable flag rather than the component's default.
        let items = crate::items::Items::for_tests(Default::default());
        let mut patch = vec![1, 0, component::EQUIPPABLE as u8, value.len() as u8];
        patch.extend_from_slice(&value);
        let mut stick = ItemStack::new("minecraft:stick", 1);
        stick.data_mut().wire = crate::item_data::Wire::new(stick.clone(), Arc::from(patch));
        let decoded = equippable(&stick, &items).unwrap();
        assert_eq!(decoded.slot, "head");
        assert!(!decoded.swappable);

        // Two entity type ids: the count is one more than the ids it holds.
        let value = equippable_value(|w| {
            w.varint(3);
            w.varint(47);
            w.varint(100);
        });
        let (decoded, allowed) = decode_equippable(&value).unwrap();
        assert_eq!(decoded.slot, "head");
        assert!(!decoded.swappable);
        assert_eq!(allowed, Some(AllowedEntities::Ids(vec![47, 100])));
    }

    /// `Equippable.canBeEquippedBy` of a server's patch: its `#tag` holds the
    /// entity when the entity type tags do, its ids when the entity type
    /// registry names the entity by one of them (#20737).
    #[test]
    fn an_equippable_patch_allows_only_its_entities() {
        let items = crate::items::Items::for_tests(Default::default());
        let on_stick = |value: Vec<u8>| {
            let mut patch = vec![1, 0, component::EQUIPPABLE as u8, value.len() as u8];
            patch.extend_from_slice(&value);
            let mut stick = ItemStack::new("minecraft:stick", 1);
            stick.data_mut().wire = crate::item_data::Wire::new(stick.clone(), Arc::from(patch));
            stick
        };
        let tagged = on_stick(equippable_value(|w| {
            w.varint(0);
            w.string("minecraft:wearers");
        }));
        let tags = HashMap::from([(
            "minecraft:wearers".to_owned(),
            HashSet::from(["minecraft:zombie".to_owned()]),
        )]);
        let allows = |stack: &ItemStack, entity: &str, builtin: Option<&Builtin>| {
            equippable_allows(stack, &items, entity, &tags, builtin)
        };
        assert!(allows(&tagged, "minecraft:zombie", None));
        assert!(!allows(&tagged, "minecraft:player", None));
        // An empty id list (a count of one) allows nobody, even with no registry to name ids.
        let nobody = on_stick(equippable_value(|w| {
            w.varint(1);
        }));
        assert!(!allows(&nobody, "minecraft:player", None));

        let mut builtin = Builtin::default();
        builtin.registries.insert(
            "minecraft:entity_type".into(),
            Ids::from_names(vec!["minecraft:player".into(), "minecraft:zombie".into()]),
        );
        // One id: the count is one more than the ids it holds.
        let zombies = on_stick(equippable_value(|w| {
            w.varint(2);
            w.varint(1);
        }));
        assert!(allows(&zombies, "minecraft:zombie", Some(&builtin)));
        assert!(!allows(&zombies, "minecraft:player", Some(&builtin)));
    }

    /// A server's writable book keeps each page's filtered text through the
    /// wire conversion and the saved components: a `Filterable` page saves
    /// as `{raw: ..}`, with `filtered` when the page has one.
    #[test]
    fn a_servers_writable_book_keeps_its_filtered_pages() {
        let mut components = vec![String::new(); component::WRITABLE_BOOK_CONTENT as usize + 1];
        components[component::WRITABLE_BOOK_CONTENT as usize] =
            "minecraft:writable_book_content".into();
        let builtin = Builtin {
            registries: [
                (
                    "minecraft:item".into(),
                    Ids::from_names(vec![
                        "minecraft:air".into(),
                        "minecraft:writable_book".into(),
                    ]),
                ),
                (
                    "minecraft:data_component_type".into(),
                    Ids::from_names(components),
                ),
            ]
            .into(),
        };
        let mut wire = Stack::new(1, 1);
        wire.added.push((
            component::WRITABLE_BOOK_CONTENT,
            Component::WritableBook {
                pages: vec!["hi".into(), "plain".into()],
                filtered: vec![Some("**".into()), None],
            },
        ));
        let book = from_network(&wire, &builtin, &Dynamic::default());
        let data = book.data().expect("writable content");
        assert_eq!(data.writable_pages, ["hi", "plain"]);
        assert_eq!(
            data.writable_filtered(),
            [Some("**".to_string()), None].as_slice()
        );
        let saved = crate::item_data::components_tag(0, Some(data)).expect("saved components");
        assert_eq!(
            saved.get("minecraft:writable_book_content"),
            Some(&Tag::compound([(
                "pages",
                Tag::List(vec![
                    Tag::compound([
                        ("raw", Tag::String("hi".into())),
                        ("filtered", Tag::String("**".into())),
                    ]),
                    Tag::compound([("raw", Tag::String("plain".into()))]),
                ]),
            )])),
        );
    }
}

#[cfg(test)]
#[path = "item_sync/tooltip_style_tests.rs"]
mod tooltip_style_tests;
