//! The permanent modifier of a mob's Absorption effect.
use super::{Calculation, Mob, finalize};
use crate::living_attributes::saved_modifiers;
use horizon_client_core::nbt_value::float;
use horizon_world::attributes::{
    Definition, Instance, Modifier, Operation, Packed, entity::EntityAttributes,
};

pub(super) const ATTRIBUTE: &str = "minecraft:max_absorption";
const EFFECT: &str = "minecraft:effect.absorption";

/// Effects can be granted before a command or a save has created a map.
/// The live record then holds the modifier, also for the next world save.
fn pending(mob: &Mob) -> Option<Packed> {
    let entry = mob.extra.live.saved_entry(ATTRIBUTE)?;
    Some(Packed {
        base: float(entry.get("base")).unwrap_or(0.0),
        modifiers: saved_modifiers(entry),
    })
}

pub(super) fn seed(mob: &Mob, map: &mut EntityAttributes) {
    let Some(key) = map.catalog().id(ATTRIBUTE) else {
        return;
    };
    let Some(packed) = pending(mob) else { return };
    if map.instance(key).is_none() {
        map.edit(key, |a, o| a.apply(&packed, o));
    } else if !map.has_modifier(key, EFFECT)
        && let Some(modifier) = packed.modifiers.into_iter().find(|m| m.id() == EFFECT)
    {
        // A record from an older build can have restored the effect's
        // missing modifier during decode, after the raw attribute list.
        map.edit(key, |a, o| a.add_permanent(modifier, o));
    }
}

pub(in crate::mobs) fn has_modifier(mob: &Mob) -> bool {
    pending(mob).is_some_and(|p| p.modifiers.iter().any(|m| m.id() == EFFECT))
}

/// `MobEffect.addAttributeModifiers` replaces the id on grant or promotion.
/// Loading an active effect alone does not grant it a second time.
pub(in crate::mobs) fn set_modifier(mob: &mut Mob, amplifier: Option<i32>) {
    let modifier = amplifier
        .map(|amp| Modifier::new(EFFECT, 4.0 * f64::from(amp + 1), Operation::AddValue).unwrap());
    if let Some(map) = mob.extra.armor_attributes.as_mut()
        && let Some(key) = map.catalog().id(ATTRIBUTE)
    {
        map.edit(key, |value, observer| {
            value.remove(EFFECT, observer).unwrap();
            if let Some(m) = &modifier {
                value.add_permanent(m.clone(), observer).unwrap();
            }
        });
        if let Some(value) = map.instance(key) {
            mob.extra.live.remember_instance(ATTRIBUTE, value);
        }
    } else {
        let mut value = Instance::new(Definition::basic(default(mob)));
        if let Some(packed) = pending(mob) {
            value.apply(&packed, &mut Calculation).unwrap();
        }
        value.remove(EFFECT, &mut Calculation).unwrap();
        if let Some(m) = &modifier {
            value.add_permanent(m.clone(), &mut Calculation).unwrap();
        }
        mob.extra.live.remember_instance(ATTRIBUTE, &value);
    }
    mob.extra.live.keep_transient(ATTRIBUTE, EFFECT, None);
    mob.extra.live.set_permanent(ATTRIBUTE, EFFECT, modifier);
    finalize::mark_max_absorption_dirty(mob);
}

fn default(mob: &Mob) -> f64 {
    mob.kind
        .attributes
        .get(ATTRIBUTE)
        .copied()
        .unwrap_or_default()
}

pub(super) fn maximum(mob: &Mob) -> f32 {
    let base = default(mob);
    if let Some(live) = mob.extra.live.built()
        && let Some(maximum) = super::effective_live(live, ATTRIBUTE, base, 0.0)
    {
        return maximum as f32;
    }
    if let Some(map) = mob.extra.armor_attributes.as_deref()
        && let Some(key) = map.catalog().id(ATTRIBUTE)
        && let Some(value) = map.instance(key)
    {
        return value.value() as f32;
    }
    let raw = pending(mob).map_or(base, |packed| {
        let mut value = Instance::new(Definition::basic(base));
        value.apply(&packed, &mut Calculation).unwrap();
        value.value()
    });
    mob.kind.attribute_bounds.sanitize_max_absorption(raw) as f32
}
