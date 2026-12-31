//! Exact component equality (`=`, vanilla `Objects.equals` on decoded values).

use super::{
    PredicateEnv, f32_bits_key, f64_bits_key, float_of, optional_field,
    text::{NormComponent, norm_text_component, text_component_equal},
};
use horizon_client::{
    command::{
        item::{DECODED_COMPONENTS, decoded_component_value},
        snbt::parse_fully,
    },
    item_data::{
        component_bool, decode_components, ingredient_components::component_equal,
        same_component_value,
    },
    items::ItemStack,
    nbt_path::compare_nbt,
};
use horizon_core::nbt::{Compound, JavaString, Tag};
use horizon_items::properties::swing_animation::SwingAnimation;
use horizon_world::item_predicate::{
    MAX_NESTING_DEPTH, canonical_id, double_of, int_of, list_slice, tag_str, unsigned_byte_of,
};

// ---- Exact component equality (`=`, vanilla Objects.equals on decoded values) ----

pub(super) fn exact_component_equals(
    env: &PredicateEnv<'_>,
    id: &str,
    have: &Tag,
    want: &Tag,
    depth: usize,
) -> bool {
    if depth > MAX_NESTING_DEPTH {
        return false;
    }
    match id {
        // Raw NBT components: `CustomData.equals` compares `CompoundTag.equals`.
        "minecraft:custom_data" | "minecraft:bucket_entity_data" => {
            let norm = |tag: &Tag| match tag {
                Tag::Compound(_) => Some(tag.clone()),
                Tag::String(s) => match parse_fully(&s.to_string_lossy()) {
                    Ok(c @ Tag::Compound(_)) => Some(c),
                    _ => None,
                },
                _ => None,
            };
            matches!((norm(have), norm(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:entity_data" | "minecraft:block_entity_data" => {
            typed_entity_data_equal(have, want)
        }
        "minecraft:enchantments" | "minecraft:stored_enchantments" => {
            let norm = |tag: &Tag| -> Option<std::collections::BTreeMap<String, i32>> {
                let Tag::Compound(c) = tag else {
                    return None;
                };
                c.iter()
                    .map(|(k, v)| Some((canonical_id(&k.to_string_lossy()), int_of(v)? as i32)))
                    .collect()
            };
            matches!((norm(have), norm(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:custom_name" | "minecraft:item_name" => text_component_equal(have, want),
        "minecraft:lore" => {
            let (Some(a), Some(b)) = (list_slice(have), list_slice(want)) else {
                return false;
            };
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| text_component_equal(x, y))
        }
        "minecraft:fireworks" => {
            matches!((norm_fireworks(have), norm_fireworks(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:firework_explosion" => {
            matches!((norm_firework_explosion(have), norm_firework_explosion(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:writable_book_content" => {
            matches!((norm_writable_book(have), norm_writable_book(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:written_book_content" => written_book_equal(have, want),
        "minecraft:attribute_modifiers" => {
            matches!((norm_attribute_modifiers(have), norm_attribute_modifiers(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:death_protection" => death_protection_equal(have, want),
        "minecraft:consumable" => consumable_equal(have, want),
        "minecraft:equippable" => equippable_equal(have, want),
        "minecraft:tool" => tool_equal(have, want),
        "minecraft:potion_contents" => potion_contents_equal(have, want),
        "minecraft:suspicious_stew_effects" => {
            matches!((norm_stew_effects(have), norm_stew_effects(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:banner_patterns" => {
            matches!((norm_banner_patterns(have), norm_banner_patterns(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:pot_decorations" => pot_decorations_equal(env, have, want, depth + 1),
        "minecraft:trim" => trim_equal(have, want),
        "minecraft:break_sound" => sound_event_equal(have, want),
        "minecraft:jukebox_playable" => {
            matches!((tag_str(have), tag_str(want)), (Some(a), Some(b)) if canonical_id(&a) == canonical_id(&b))
        }
        "minecraft:instrument" => instrument_equal(have, want),
        "minecraft:map_color" => {
            matches!((int_of(have), int_of(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:interact_animation" => {
            matches!((SwingAnimation::decode(have), SwingAnimation::decode(want)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:repairable" => {
            matches!(
                (repairable_items(have), repairable_items(want)),
                (Some(a), Some(b)) if holder_set_equal(a, b)
            )
        }
        "minecraft:use_remainder" => item_template_equal(env, have, want, depth + 1),
        "minecraft:container" => container_equal(env, have, want, depth + 1),
        "minecraft:bundle_contents" | "minecraft:charged_projectiles" => {
            let (Some(a), Some(b)) = (list_slice(have), list_slice(want)) else {
                return false;
            };
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|(x, y)| item_template_equal(env, x, y, depth + 1))
        }
        "minecraft:bees" => bees_equal(have, want),
        _ => {
            // Shared decoded component codecs (covers all `DECODED_COMPONENTS`:
            // food, weapon, use_effects, use_cooldown, tooltip_display,
            // lodestone_tracker, container_loot, custom_model_data, damage,
            // max_damage, max_stack_size, repair_cost, dyed_color, etc.).
            if DECODED_COMPONENTS.contains(&id)
                && let (Ok(a), Ok(b)) = (
                    decoded_component_value(id, have, env.registries),
                    decoded_component_value(id, want, env.registries),
                )
            {
                if a == b {
                    return true;
                }
                let mk = |v: Tag| {
                    let mut c = Compound::new();
                    c.insert(JavaString::from(id), v);
                    let (damage, extra) = decode_components(Some(&Tag::Compound(c)));
                    ItemStack {
                        stack_id: horizon_core::provenance::StackId::NONE,
                        item: "minecraft:air".into(),
                        count: 1,
                        damage,
                        extra,
                    }
                };
                return component_equal(id, &mk(a), &mk(b));
            }
            (compare_nbt(want, Some(have)) && compare_nbt(have, Some(want)))
                || same_component_value(id, have, want)
        }
    }
}

fn repairable_items(tag: &Tag) -> Option<&Tag> {
    match tag {
        Tag::Compound(c) => c.get(&"items".into()),
        _ => None,
    }
}

#[derive(PartialEq, Eq)]
struct NormSoundEvent {
    id: String,
    range_bits: Option<u32>,
}

fn norm_sound_event(tag: &Tag) -> Option<NormSoundEvent> {
    match tag {
        Tag::String(s) => Some(NormSoundEvent {
            id: canonical_id(&s.to_string_lossy()),
            range_bits: None,
        }),
        Tag::Compound(c) => {
            let id = canonical_id(&tag_str(c.get(&"sound_id".into())?)?);
            let range_bits = match c.get(&"range".into()) {
                Some(v) => {
                    let f = float_of(v)?;
                    if !f.is_finite() {
                        return None;
                    }
                    Some(f32_bits_key(f))
                }
                None => None,
            };
            Some(NormSoundEvent { id, range_bits })
        }
        _ => None,
    }
}

fn sound_event_equal(a: &Tag, b: &Tag) -> bool {
    matches!((norm_sound_event(a), norm_sound_event(b)), (Some(x), Some(y)) if x == y)
}

fn instrument_equal(a: &Tag, b: &Tag) -> bool {
    match (a, b) {
        (Tag::String(sa), Tag::String(sb)) => {
            canonical_id(&sa.to_string_lossy()) == canonical_id(&sb.to_string_lossy())
        }
        (Tag::Compound(ca), Tag::Compound(cb)) => {
            let sound_ok = match (ca.get(&"sound_event".into()), cb.get(&"sound_event".into())) {
                (Some(sa), Some(sb)) => sound_event_equal(sa, sb),
                _ => false,
            };
            let dur_ok = match (
                ca.get(&"use_duration".into()).and_then(float_of),
                cb.get(&"use_duration".into()).and_then(float_of),
            ) {
                (Some(da), Some(db))
                    if da.is_finite() && da > 0.0 && db.is_finite() && db > 0.0 =>
                {
                    f32_bits_key(da) == f32_bits_key(db)
                }
                _ => false,
            };
            let range_ok = match (
                ca.get(&"range".into()).and_then(float_of),
                cb.get(&"range".into()).and_then(float_of),
            ) {
                (Some(ra), Some(rb))
                    if ra.is_finite() && ra > 0.0 && rb.is_finite() && rb > 0.0 =>
                {
                    f32_bits_key(ra) == f32_bits_key(rb)
                }
                _ => false,
            };
            let desc_ok = match (ca.get(&"description".into()), cb.get(&"description".into())) {
                (Some(da), Some(db)) => text_component_equal(da, db),
                _ => false,
            };
            sound_ok && dur_ok && range_ok && desc_ok
        }
        _ => false,
    }
}

fn typed_entity_data_equal(a: &Tag, b: &Tag) -> bool {
    let (Tag::Compound(ca), Tag::Compound(cb)) = (a, b) else {
        return false;
    };
    let norm = |c: &Compound| -> Option<Compound> {
        let id = tag_str(c.get(&"id".into())?)?;
        let mut out = c.clone();
        out.insert("id".into(), Tag::String(canonical_id(&id).as_str().into()));
        Some(out)
    };
    matches!((norm(ca), norm(cb)), (Some(x), Some(y)) if x == y)
}

#[derive(PartialEq, Eq)]
struct NormExplosion {
    shape: String,
    colors: Vec<i32>,
    fade_colors: Vec<i32>,
    has_trail: bool,
    has_twinkle: bool,
}

fn int_list(tag: &Tag) -> Option<Vec<i32>> {
    Some(match tag {
        Tag::IntArray(v) => v.clone(),
        Tag::ByteArray(v) => v.iter().map(|&b| i32::from(b as i8)).collect(),
        Tag::LongArray(v) => v.iter().map(|&l| l as i32).collect(),
        Tag::List(items) => items
            .iter()
            .map(|t| int_of(t).map(|n| n as i32))
            .collect::<Option<Vec<_>>>()?,
        _ => return None,
    })
}

fn norm_firework_explosion(tag: &Tag) -> Option<NormExplosion> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let shape = c.get(&"shape".into()).and_then(tag_str)?;
    if !matches!(
        shape.as_str(),
        "small_ball" | "large_ball" | "star" | "creeper" | "burst"
    ) {
        return None;
    }
    let colors = match c.get(&"colors".into()) {
        Some(v) => int_list(v)?,
        None => Vec::new(),
    };
    let fade_colors = match c.get(&"fade_colors".into()) {
        Some(v) => int_list(v)?,
        None => Vec::new(),
    };
    let has_trail = match c.get(&"has_trail".into()) {
        Some(v) => component_bool(v)?,
        None => false,
    };
    let has_twinkle = match c.get(&"has_twinkle".into()) {
        Some(v) => component_bool(v)?,
        None => false,
    };
    Some(NormExplosion {
        shape,
        colors,
        fade_colors,
        has_trail,
        has_twinkle,
    })
}

fn norm_fireworks(tag: &Tag) -> Option<(u8, Vec<NormExplosion>)> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let flight = match c.get(&"flight_duration".into()) {
        Some(v) => unsigned_byte_of(v)?,
        None => 0,
    };
    let explosions = match c.get(&"explosions".into()) {
        Some(v) => list_slice(v)?
            .iter()
            .map(norm_firework_explosion)
            .collect::<Option<Vec<_>>>()?,
        None => Vec::new(),
    };
    Some((flight, explosions))
}

fn norm_filterable_str(tag: &Tag) -> Option<(String, Option<String>)> {
    match tag {
        Tag::String(s) => Some((s.to_string_lossy(), None)),
        Tag::Compound(c) => {
            let raw = c.get(&"raw".into()).and_then(tag_str)?;
            let filtered = optional_field(c, "filtered", tag_str)?;
            Some((raw, filtered))
        }
        _ => None,
    }
}

fn norm_writable_book(tag: &Tag) -> Option<Vec<(String, Option<String>)>> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    match c.get(&"pages".into()) {
        Some(v) => list_slice(v)?
            .iter()
            .map(norm_filterable_str)
            .collect::<Option<Vec<_>>>(),
        None => Some(Vec::new()),
    }
}

#[derive(PartialEq, Eq)]
struct NormWrittenBook {
    title: (String, Option<String>),
    author: String,
    generation: i64,
    resolved: bool,
    pages: Vec<(NormComponent, Option<NormComponent>)>,
}

fn norm_written_book(tag: &Tag) -> Option<NormWrittenBook> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let title = norm_filterable_str(c.get(&"title".into())?)?;
    let author = tag_str(c.get(&"author".into())?)?;
    let generation = match c.get(&"generation".into()) {
        Some(v) => {
            let n = int_of(v)?;
            (0..=3).contains(&n).then_some(n)?
        }
        None => 0,
    };
    let resolved = match c.get(&"resolved".into()) {
        Some(v) => component_bool(v)?,
        None => false,
    };
    let pages = match c.get(&"pages".into()) {
        Some(v) => list_slice(v)?
            .iter()
            .map(|p| {
                if let Tag::Compound(pc) = p
                    && let Some(raw) = pc.get(&"raw".into())
                {
                    let raw_c = norm_text_component(raw, 0)?;
                    let filt_c = optional_field(pc, "filtered", |v| norm_text_component(v, 0))?;
                    Some((raw_c, filt_c))
                } else {
                    Some((norm_text_component(p, 0)?, None))
                }
            })
            .collect::<Option<Vec<_>>>()?,
        None => Vec::new(),
    };
    Some(NormWrittenBook {
        title,
        author,
        generation,
        resolved,
        pages,
    })
}

fn written_book_equal(a: &Tag, b: &Tag) -> bool {
    matches!((norm_written_book(a), norm_written_book(b)), (Some(x), Some(y)) if x == y)
}

#[derive(PartialEq, Eq)]
enum NormAttrDisplay {
    Default,
    Hidden,
    Override(Box<NormComponent>),
}

#[derive(PartialEq, Eq)]
struct NormAttrEntry {
    attr: String,
    id: String,
    amount_bits: u64,
    operation: String,
    slot: String,
    display: NormAttrDisplay,
}

fn norm_attribute_modifiers(tag: &Tag) -> Option<Vec<NormAttrEntry>> {
    let entries = match tag {
        Tag::Compound(c) => list_slice(c.get(&"modifiers".into())?)?,
        _ => list_slice(tag)?,
    };
    entries
        .iter()
        .map(|entry| {
            let Tag::Compound(c) = entry else {
                return None;
            };
            let attr = canonical_id(&c.get(&"type".into()).and_then(tag_str)?);
            let id = canonical_id(&c.get(&"id".into()).and_then(tag_str)?);
            let amount_bits = f64_bits_key(double_of(c.get(&"amount".into())?)?);
            let operation = c.get(&"operation".into()).and_then(tag_str)?;
            if !matches!(
                operation.as_str(),
                "add_value" | "add_multiplied_base" | "add_multiplied_total"
            ) {
                return None;
            }
            let slot = match c.get(&"slot".into()) {
                Some(v) => {
                    let s = tag_str(v)?;
                    if !matches!(
                        s.as_str(),
                        "any"
                            | "mainhand"
                            | "offhand"
                            | "hand"
                            | "feet"
                            | "legs"
                            | "chest"
                            | "head"
                            | "armor"
                            | "body"
                            | "saddle"
                    ) {
                        return None;
                    }
                    s
                }
                None => "any".to_owned(),
            };
            let display = match c.get(&"display".into()) {
                Some(Tag::Compound(dc)) => match tag_str(dc.get(&"type".into())?)?.as_str() {
                    "default" => NormAttrDisplay::Default,
                    "hidden" => NormAttrDisplay::Hidden,
                    "override" => NormAttrDisplay::Override(Box::new(norm_text_component(
                        dc.get(&"value".into())?,
                        0,
                    )?)),
                    _ => return None,
                },
                Some(_) => return None,
                None => NormAttrDisplay::Default,
            };
            Some(NormAttrEntry {
                attr,
                id,
                amount_bits,
                operation,
                slot,
                display,
            })
        })
        .collect()
}

#[derive(PartialEq, Eq)]
enum NormConsumeEffect {
    ApplyEffects {
        effects: Vec<NormMobEffect>,
        probability_bits: u32,
    },
    RemoveEffects(Vec<String>),
    ClearAllEffects,
    TeleportRandomly(u32),
    PlaySound(NormSoundEvent),
}

fn norm_consume_effect(tag: &Tag) -> Option<NormConsumeEffect> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let ty = canonical_id(&tag_str(c.get(&"type".into())?)?);
    match ty.as_str() {
        "minecraft:apply_effects" => {
            let effects = list_slice(c.get(&"effects".into())?)?
                .iter()
                .map(norm_mob_effect)
                .collect::<Option<Vec<_>>>()?;
            let prob = match c.get(&"probability".into()) {
                Some(v) => {
                    let p = float_of(v)?;
                    if p.is_sign_negative() || !(0.0..=1.0).contains(&p) {
                        return None;
                    }
                    p
                }
                None => 1.0_f32,
            };
            Some(NormConsumeEffect::ApplyEffects {
                effects,
                probability_bits: f32_bits_key(prob),
            })
        }
        "minecraft:remove_effects" => {
            let effects = norm_holder_set(c.get(&"effects".into())?)?;
            Some(NormConsumeEffect::RemoveEffects(effects))
        }
        "minecraft:clear_all_effects" => Some(NormConsumeEffect::ClearAllEffects),
        "minecraft:teleport_randomly" => {
            let diam = match c.get(&"diameter".into()) {
                Some(v) => {
                    let d = float_of(v)?;
                    if !d.is_finite() || d <= 0.0 {
                        return None;
                    }
                    d
                }
                None => 16.0_f32,
            };
            Some(NormConsumeEffect::TeleportRandomly(f32_bits_key(diam)))
        }
        "minecraft:play_sound" => {
            let sound = norm_sound_event(c.get(&"sound".into())?)?;
            Some(NormConsumeEffect::PlaySound(sound))
        }
        _ => None,
    }
}

fn death_protection_equal(a: &Tag, b: &Tag) -> bool {
    let norm = |tag: &Tag| -> Option<Vec<NormConsumeEffect>> {
        let Tag::Compound(c) = tag else {
            return None;
        };
        match c.get(&"death_effects".into()) {
            Some(v) => list_slice(v)?
                .iter()
                .map(norm_consume_effect)
                .collect::<Option<Vec<_>>>(),
            None => Some(Vec::new()),
        }
    };
    matches!((norm(a), norm(b)), (Some(x), Some(y)) if x == y)
}

#[derive(PartialEq, Eq)]
struct NormConsumable {
    seconds_bits: u32,
    animation: String,
    sound: NormSoundEvent,
    has_particles: bool,
    effects: Vec<NormConsumeEffect>,
}

fn norm_consumable(tag: &Tag) -> Option<NormConsumable> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let seconds = match c.get(&"consume_seconds".into()) {
        Some(v) => {
            let s = float_of(v)?;
            if !s.is_finite() || s.is_sign_negative() {
                return None;
            }
            s
        }
        None => 1.6_f32,
    };
    let animation = match c.get(&"animation".into()) {
        Some(v) => {
            let anim = tag_str(v)?;
            if !matches!(
                anim.as_str(),
                "none"
                    | "eat"
                    | "drink"
                    | "block"
                    | "bow"
                    | "trident"
                    | "crossbow"
                    | "spyglass"
                    | "toot_horn"
                    | "brush"
                    | "bundle"
                    | "spear"
            ) {
                return None;
            }
            anim
        }
        None => "eat".to_owned(),
    };
    let sound = match c.get(&"sound".into()) {
        Some(v) => norm_sound_event(v)?,
        None => NormSoundEvent {
            id: "minecraft:entity.generic.eat".to_owned(),
            range_bits: None,
        },
    };
    let has_particles = match c.get(&"has_consume_particles".into()) {
        Some(v) => component_bool(v)?,
        None => true,
    };
    let effects = match c.get(&"on_consume_effects".into()) {
        Some(v) => list_slice(v)?
            .iter()
            .map(norm_consume_effect)
            .collect::<Option<Vec<_>>>()?,
        None => Vec::new(),
    };
    Some(NormConsumable {
        seconds_bits: f32_bits_key(seconds),
        animation,
        sound,
        has_particles,
        effects,
    })
}

fn consumable_equal(a: &Tag, b: &Tag) -> bool {
    matches!((norm_consumable(a), norm_consumable(b)), (Some(x), Some(y)) if x == y)
}

#[derive(PartialEq, Eq)]
struct NormEquippable {
    slot: String,
    equip_sound: NormSoundEvent,
    shearing_sound: NormSoundEvent,
    asset_id: Option<String>,
    camera_overlay: Option<String>,
    allowed_entities: Option<Vec<String>>,
    flags: [bool; 5],
}

fn norm_equippable(tag: &Tag) -> Option<NormEquippable> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let slot = tag_str(c.get(&"slot".into())?)?;
    if !matches!(
        slot.as_str(),
        "mainhand" | "offhand" | "feet" | "legs" | "chest" | "head" | "body" | "saddle"
    ) {
        return None;
    }
    let equip_sound = match c.get(&"equip_sound".into()) {
        Some(v) => norm_sound_event(v)?,
        None => NormSoundEvent {
            id: "minecraft:item.armor.equip_generic".to_owned(),
            range_bits: None,
        },
    };
    let shearing_sound = match c.get(&"shearing_sound".into()) {
        Some(v) => norm_sound_event(v)?,
        None => NormSoundEvent {
            id: "minecraft:item.shears.snip".to_owned(),
            range_bits: None,
        },
    };
    let asset_id = optional_field(c, "asset_id", tag_str)?.map(|id| canonical_id(&id));
    let camera_overlay = optional_field(c, "camera_overlay", tag_str)?.map(|id| canonical_id(&id));
    let allowed_entities = optional_field(c, "allowed_entities", norm_holder_set)?;
    let mut flags = [true, true, true, false, false];
    for (slot_flag, (key, default)) in flags.iter_mut().zip([
        ("dispensable", true),
        ("swappable", true),
        ("damage_on_hurt", true),
        ("equip_on_interact", false),
        ("can_be_sheared", false),
    ]) {
        *slot_flag = match c.get(&JavaString::from(key)) {
            Some(v) => component_bool(v)?,
            None => default,
        };
    }
    Some(NormEquippable {
        slot,
        equip_sound,
        shearing_sound,
        asset_id,
        camera_overlay,
        allowed_entities,
        flags,
    })
}

fn equippable_equal(a: &Tag, b: &Tag) -> bool {
    matches!((norm_equippable(a), norm_equippable(b)), (Some(x), Some(y)) if x == y)
}

#[derive(PartialEq, Eq)]
struct NormToolRule {
    blocks: Vec<String>,
    speed_bits: Option<u32>,
    correct_for_drops: Option<bool>,
}

#[derive(PartialEq, Eq)]
struct NormTool {
    default_mining_speed_bits: u32,
    damage_per_block: i64,
    can_destroy_in_creative: bool,
    rules: Vec<NormToolRule>,
}

fn norm_tool(tag: &Tag) -> Option<NormTool> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let default_speed = match c.get(&"default_mining_speed".into()) {
        Some(v) => {
            let s = float_of(v)?;
            if !s.is_finite() {
                return None;
            }
            s
        }
        None => 1.0_f32,
    };
    let damage_per_block = match c.get(&"damage_per_block".into()) {
        Some(v) => {
            let n = int_of(v)?;
            (n >= 0).then_some(n)?
        }
        None => 1,
    };
    let can_destroy_in_creative = match c.get(&"can_destroy_blocks_in_creative".into()) {
        Some(v) => component_bool(v)?,
        None => true,
    };
    let rules = list_slice(c.get(&"rules".into())?)?
        .iter()
        .map(|entry| {
            let Tag::Compound(rc) = entry else {
                return None;
            };
            let blocks = norm_holder_set(rc.get(&"blocks".into())?)?;
            let speed_bits = match rc.get(&"speed".into()) {
                Some(v) => {
                    let s = float_of(v)?;
                    if !s.is_finite() || s <= 0.0 {
                        return None;
                    }
                    Some(f32_bits_key(s))
                }
                None => None,
            };
            let correct_for_drops = optional_field(rc, "correct_for_drops", component_bool)?;
            Some(NormToolRule {
                blocks,
                speed_bits,
                correct_for_drops,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(NormTool {
        default_mining_speed_bits: f32_bits_key(default_speed),
        damage_per_block,
        can_destroy_in_creative,
        rules,
    })
}

fn tool_equal(a: &Tag, b: &Tag) -> bool {
    matches!((norm_tool(a), norm_tool(b)), (Some(x), Some(y)) if x == y)
}

/// Vanilla `MobEffectInstance.equals`: compares effect, amplifier, duration,
/// ambient, visible (`show_particles`), and `show_icon` (which defaults to
/// `show_particles`), while ignoring `hidden_effect`.
#[derive(PartialEq, Eq)]
struct NormMobEffect {
    id: String,
    amplifier: u8,
    duration: i32,
    ambient: bool,
    show_particles: bool,
    show_icon: bool,
}

fn validate_mob_effect_details(tag: &Tag, depth: usize) -> Option<(u8, i32, bool, bool, bool)> {
    if depth > MAX_NESTING_DEPTH {
        return None;
    }
    let Tag::Compound(c) = tag else {
        return None;
    };
    let amplifier = match c.get(&"amplifier".into()) {
        Some(v) => unsigned_byte_of(v)?,
        None => 0,
    };
    let duration = match c.get(&"duration".into()) {
        Some(v) => int_of(v)? as i32,
        None => 0,
    };
    let ambient = match c.get(&"ambient".into()) {
        Some(v) => component_bool(v)?,
        None => false,
    };
    let show_particles = match c.get(&"show_particles".into()) {
        Some(v) => component_bool(v)?,
        None => true,
    };
    let show_icon = match c.get(&"show_icon".into()) {
        Some(v) => component_bool(v)?,
        None => show_particles,
    };
    if let Some(hidden) = c.get(&"hidden_effect".into()) {
        validate_mob_effect_details(hidden, depth + 1)?;
    }
    Some((amplifier, duration, ambient, show_particles, show_icon))
}

fn norm_mob_effect(tag: &Tag) -> Option<NormMobEffect> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let id = canonical_id(&tag_str(c.get(&"id".into())?)?);
    let (amplifier, duration, ambient, show_particles, show_icon) =
        validate_mob_effect_details(tag, 0)?;
    Some(NormMobEffect {
        id,
        amplifier,
        duration,
        ambient,
        show_particles,
        show_icon,
    })
}

#[derive(PartialEq, Eq)]
struct NormPotionContents {
    potion: Option<String>,
    custom_color: Option<i32>,
    custom_effects: Vec<NormMobEffect>,
    custom_name: Option<String>,
}

fn norm_potion_contents(tag: &Tag) -> Option<NormPotionContents> {
    match tag {
        Tag::String(s) => Some(NormPotionContents {
            potion: Some(canonical_id(&s.to_string_lossy())),
            custom_color: None,
            custom_effects: Vec::new(),
            custom_name: None,
        }),
        Tag::Compound(c) => {
            let potion = optional_field(c, "potion", tag_str)?.map(|id| canonical_id(&id));
            let custom_color = optional_field(c, "custom_color", int_of)?.map(|n| n as i32);
            let custom_effects = match c.get(&"custom_effects".into()) {
                Some(v) => list_slice(v)?
                    .iter()
                    .map(norm_mob_effect)
                    .collect::<Option<Vec<_>>>()?,
                None => Vec::new(),
            };
            let custom_name = optional_field(c, "custom_name", tag_str)?;
            Some(NormPotionContents {
                potion,
                custom_color,
                custom_effects,
                custom_name,
            })
        }
        _ => None,
    }
}

fn potion_contents_equal(a: &Tag, b: &Tag) -> bool {
    matches!(
        (norm_potion_contents(a), norm_potion_contents(b)),
        (Some(x), Some(y)) if x == y
    )
}

fn norm_stew_effects(tag: &Tag) -> Option<Vec<(String, i32)>> {
    list_slice(tag)?
        .iter()
        .map(|entry| {
            let Tag::Compound(c) = entry else {
                return None;
            };
            let id = canonical_id(&c.get(&"id".into()).and_then(tag_str)?);
            let dur = match c.get(&"duration".into()) {
                Some(v) => int_of(v)? as i32,
                None => 160,
            };
            Some((id, dur))
        })
        .collect()
}

fn norm_banner_patterns(tag: &Tag) -> Option<Vec<(Tag, String)>> {
    list_slice(tag)?
        .iter()
        .map(|entry| {
            let Tag::Compound(c) = entry else {
                return None;
            };
            let pattern = match c.get(&"pattern".into())? {
                Tag::String(s) => Tag::String(canonical_id(&s.to_string_lossy()).as_str().into()),
                Tag::Compound(pc) => Tag::compound([
                    (
                        "asset_id",
                        Tag::String(
                            canonical_id(&tag_str(pc.get(&"asset_id".into())?)?)
                                .as_str()
                                .into(),
                        ),
                    ),
                    (
                        "translation_key",
                        Tag::String(tag_str(pc.get(&"translation_key".into())?)?.as_str().into()),
                    ),
                ]),
                _ => return None,
            };
            let color = c.get(&"color".into()).and_then(tag_str)?;
            if !horizon_items::firework::DYE_FIREWORK_COLORS
                .iter()
                .any(|(name, _)| *name == color)
            {
                return None;
            }
            Some((pattern, color))
        })
        .collect()
}

#[derive(PartialEq, Eq)]
enum NormTrimMaterial {
    Named(String),
    Direct {
        palette_id: String,
        description: NormComponent,
    },
}

#[derive(PartialEq, Eq)]
enum NormTrimPattern {
    Named(String),
    Direct {
        asset_id: String,
        description: NormComponent,
        decal: bool,
    },
}

fn norm_trim_material(tag: &Tag) -> Option<NormTrimMaterial> {
    match tag {
        Tag::String(s) => Some(NormTrimMaterial::Named(canonical_id(&s.to_string_lossy()))),
        Tag::Compound(c) => Some(NormTrimMaterial::Direct {
            palette_id: canonical_id(&tag_str(c.get(&"palette_id".into())?)?),
            description: norm_text_component(c.get(&"description".into())?, 0)?,
        }),
        _ => None,
    }
}

fn norm_trim_pattern(tag: &Tag) -> Option<NormTrimPattern> {
    match tag {
        Tag::String(s) => Some(NormTrimPattern::Named(canonical_id(&s.to_string_lossy()))),
        Tag::Compound(c) => {
            let decal = match c.get(&"decal".into()) {
                Some(v) => component_bool(v)?,
                None => false,
            };
            Some(NormTrimPattern::Direct {
                asset_id: canonical_id(&tag_str(c.get(&"asset_id".into())?)?),
                description: norm_text_component(c.get(&"description".into())?, 0)?,
                decal,
            })
        }
        _ => None,
    }
}

fn trim_equal(a: &Tag, b: &Tag) -> bool {
    let norm = |tag: &Tag| -> Option<(NormTrimMaterial, NormTrimPattern)> {
        let Tag::Compound(c) = tag else {
            return None;
        };
        Some((
            norm_trim_material(c.get(&"material".into())?)?,
            norm_trim_pattern(c.get(&"pattern".into())?)?,
        ))
    };
    matches!((norm(a), norm(b)), (Some(x), Some(y)) if x == y)
}

fn pot_decorations_equal(env: &PredicateEnv<'_>, a: &Tag, b: &Tag, depth: usize) -> bool {
    let (Tag::Compound(ca), Tag::Compound(cb)) = (a, b) else {
        return false;
    };
    ["back", "left", "right", "front"].iter().all(|side| {
        let key = JavaString::from(*side);
        match (ca.get(&key), cb.get(&key)) {
            (None, None) => true,
            (Some(sa), Some(sb)) => item_template_equal(env, sa, sb, depth + 1),
            _ => false,
        }
    })
}

fn norm_holder_set(tag: &Tag) -> Option<Vec<String>> {
    match tag {
        Tag::String(s) => {
            let raw = s.to_string_lossy();
            if let Some(t) = raw.strip_prefix('#') {
                Some(vec![format!("#{}", canonical_id(t))])
            } else {
                Some(vec![canonical_id(&raw)])
            }
        }
        _ => list_slice(tag)?
            .iter()
            .map(|t| tag_str(t).map(|s| canonical_id(&s)))
            .collect::<Option<Vec<_>>>(),
    }
}

fn holder_set_equal(a: &Tag, b: &Tag) -> bool {
    matches!((norm_holder_set(a), norm_holder_set(b)), (Some(x), Some(y)) if x == y)
}

fn item_template_equal(env: &PredicateEnv<'_>, a: &Tag, b: &Tag, depth: usize) -> bool {
    let (Tag::Compound(ca), Tag::Compound(cb)) = (a, b) else {
        return false;
    };
    let (Some(id_a), Some(id_b)) = (
        ca.get(&"id".into())
            .and_then(tag_str)
            .map(|s| canonical_id(&s)),
        cb.get(&"id".into())
            .and_then(tag_str)
            .map(|s| canonical_id(&s)),
    ) else {
        return false;
    };
    if id_a != id_b {
        return false;
    }
    let read_count = |c: &Compound| -> Option<i64> {
        match c.get(&"count".into()) {
            Some(v) => {
                let n = int_of(v)?;
                (1..=99).contains(&n).then_some(n)
            }
            None => Some(1),
        }
    };
    let (Some(count_a), Some(count_b)) = (read_count(ca), read_count(cb)) else {
        return false;
    };
    if count_a != count_b {
        return false;
    }
    let proto = env.items.component_defaults.get(&id_a);
    let build_eff = |c: &Compound| -> Option<Compound> {
        let mut eff = proto.cloned().unwrap_or_default();
        if let Some(comps) = c.get(&"components".into()) {
            let Tag::Compound(patch) = comps else {
                return None;
            };
            for (k, v) in patch {
                let ks = k.to_string_lossy();
                if let Some(rem) = ks.strip_prefix('!') {
                    eff.remove(&JavaString::from(canonical_id(rem).as_str()));
                } else {
                    eff.insert(JavaString::from(canonical_id(&ks).as_str()), v.clone());
                }
            }
        }
        Some(eff)
    };
    let (Some(eff_a), Some(eff_b)) = (build_eff(ca), build_eff(cb)) else {
        return false;
    };
    if eff_a.len() != eff_b.len() {
        return false;
    }
    eff_a.iter().all(|(k, va)| {
        let ks = k.to_string_lossy();
        eff_b
            .get(k)
            .is_some_and(|vb| exact_component_equals(env, &ks, va, vb, depth + 1))
    })
}

fn extract_container_slots(list: &[Tag]) -> Option<std::collections::BTreeMap<i64, &Tag>> {
    let mut map = std::collections::BTreeMap::new();
    for entry in list {
        let Tag::Compound(c) = entry else {
            return None;
        };
        let slot = int_of(c.get(&"slot".into())?)?;
        if !(0..=255).contains(&slot) {
            return None;
        }
        let item = c.get(&"item".into())?;
        map.insert(slot, item);
    }
    Some(map)
}

fn container_equal(env: &PredicateEnv<'_>, a: &Tag, b: &Tag, depth: usize) -> bool {
    let (Some(la), Some(lb)) = (list_slice(a), list_slice(b)) else {
        return false;
    };
    let (Some(ma), Some(mb)) = (extract_container_slots(la), extract_container_slots(lb)) else {
        return false;
    };
    ma.len() == mb.len()
        && ma.iter().all(|(slot, ia)| {
            mb.get(slot)
                .is_some_and(|ib| item_template_equal(env, ia, ib, depth + 1))
        })
}

fn bees_equal(a: &Tag, b: &Tag) -> bool {
    let (Some(la), Some(lb)) = (list_slice(a), list_slice(b)) else {
        return false;
    };
    if la.len() != lb.len() {
        return false;
    }
    la.iter().zip(lb).all(|(x, y)| {
        let (Tag::Compound(cx), Tag::Compound(cy)) = (x, y) else {
            return false;
        };
        let entity_ok = match (cx.get(&"entity_data".into()), cy.get(&"entity_data".into())) {
            (Some(ex), Some(ey)) => typed_entity_data_equal(ex, ey),
            _ => false,
        };
        let ticks_ok = matches!(
            (
                cx.get(&"ticks_in_hive".into()).and_then(int_of),
                cy.get(&"ticks_in_hive".into()).and_then(int_of),
            ),
            (Some(ta), Some(tb)) if ta == tb
        );
        let min_ok = matches!(
            (
                cx.get(&"min_ticks_in_hive".into()).and_then(int_of),
                cy.get(&"min_ticks_in_hive".into()).and_then(int_of),
            ),
            (Some(ma), Some(mb)) if ma == mb
        );
        entity_ok && ticks_ok && min_ok
    })
}
