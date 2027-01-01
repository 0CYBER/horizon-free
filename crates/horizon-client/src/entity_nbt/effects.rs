use super::*;

pub(super) fn hidden_effect_nbt(effect: &crate::effects::EffectInstance) -> Tag {
    let mut fields = vec![("duration", Tag::Int(effect.duration))];
    if effect.amplifier != 0 {
        fields.push((
            "amplifier",
            Tag::Byte(effect.amplifier.clamp(0, 255) as u8 as i8),
        ));
    }
    if effect.ambient {
        fields.push(("ambient", Tag::Byte(1)));
    }
    if !effect.visible {
        fields.push(("show_particles", Tag::Byte(0)));
    }
    fields.push(("show_icon", Tag::Byte(i8::from(effect.show_icon))));
    if let Some(hidden) = &effect.hidden {
        fields.push(("hidden_effect", hidden_effect_nbt(hidden)));
    }
    Tag::compound(fields)
}
/// `LivingEntity.addAdditionalSaveData`'s `active_effects` list
/// (`MobEffectInstance.CODEC`): each active effect with its flags and modeled
/// weaker instance, as `mob_to_nbt` and `armor_stand_to_nbt` save it.
pub(super) fn effects_nbt(
    effects: &[crate::mobs::StoredEffect],
    chains: &[crate::effects::EffectInstance],
    hidden_effects: &[&'static str],
    ambient_effects: &[&'static str],
) -> Vec<Tag> {
    effects
        .iter()
        .map(|effect| {
            let show_icon = effect.show_icon;
            let (effect, duration, amplifier) = (effect.id, effect.duration, effect.amplifier);
            let shown = !hidden_effects.contains(&effect);
            let ambient = ambient_effects.contains(&effect);
            let mut e = vec![("id", string(crate::brewing::namespaced(effect)))];
            // The codec leaves out an amplifier of 0 (its default).
            if amplifier != 0 {
                e.push(("amplifier", Tag::Byte(amplifier.clamp(0, 255) as u8 as i8)));
            }
            e.push(("duration", Tag::Int(duration)));
            if ambient {
                e.push(("ambient", Tag::Byte(1)));
            }
            if !shown {
                e.push(("show_particles", Tag::Byte(0)));
            }
            e.push(("show_icon", Tag::Byte(i8::from(show_icon))));
            if let Some(hidden) = chains.iter().find(|e| e.id == effect) {
                e.push(("hidden_effect", hidden_effect_nbt(hidden)));
            }
            Tag::compound(e)
        })
        .collect()
}

/// A saved effect's `amplifier` (`MobEffectInstance.Details`): Codec.BYTE uses boxed
/// Number.byteValue, then UNSIGNED_BYTE interprets the resulting byte as 0..255. A
/// `hidden_effect` is another `Details`, so its amplifier reads the same way.
pub(super) fn saved_amplifier(details: &Tag) -> i32 {
    details
        .get("amplifier")
        .and_then(horizon_world::datafix::dynamic::as_number)
        .map_or(0, |n| i32::from(n.byte_value() as u8))
}

pub(super) fn effect_from_nbt(effect: &'static str, tag: &Tag) -> crate::effects::EffectInstance {
    let mut instance = crate::effects::EffectInstance::new(
        effect,
        number(tag.get("duration")).unwrap_or(0) as i32,
        saved_amplifier(tag),
    );
    // Details.CODEC defaults particles to true, the icon to particles, and ambient to false.
    instance.ambient = number(tag.get("ambient")).is_some_and(|v| v != 0);
    instance.visible = number(tag.get("show_particles")) != Some(0);
    instance.show_icon = number(tag.get("show_icon")).map_or(instance.visible, |v| v != 0);
    instance.hidden = tag
        .get("hidden_effect")
        .map(|hidden| Box::new(effect_from_nbt(effect, hidden)));
    instance
}

pub(super) fn read_stored_effect(
    tag: &Tag,
    ambient: &mut Vec<&'static str>,
    hidden: &mut Vec<&'static str>,
    chains: &mut Vec<crate::effects::EffectInstance>,
) -> Option<crate::mobs::StoredEffect> {
    let def = text(tag.get("id"))
        .and_then(|id| crate::brewing::effect(&horizon_world::datafix::dynamic::namespaced(&id)))?;
    let effect = crate::brewing::namespaced(def.id);
    let active = effect_from_nbt(effect, tag);
    let stored = crate::mobs::StoredEffect::from_instance(effect, &active);
    chains.retain(|e| e.id != effect);
    crate::mobs::store_effect_details(effect, active, ambient, hidden, chains);
    Some(stored)
}
