use super::{ConsumeEffect, ConsumeEffectSpec, ItemConsumable};
use serde_json::Value;
use std::sync::Arc;

/// Decode `Consumable.CODEC` defaults and ordered effects at the load boundary.
/// Opaque mod payloads are converted once to retained NBT; invalid payloads refuse admission.
pub fn parse_consumable(
    cons: &Value,
) -> std::result::Result<ItemConsumable, horizon_core::json_nbt::JsonNbtError> {
    Ok(ItemConsumable {
        seconds: cons["consume_seconds"].as_f64().map_or(1.6, |s| s as f32),
        animation: crate::use_animation::consumable_animation(cons),
        // 26.4 `optionalFieldOf("sound")` has no default: absent is silent.
        sound: cons["sound"]
            .as_str()
            .or_else(|| cons["sound"]["sound_id"].as_str())
            .map(str::to_owned),
        particles: json_flag(&cons["has_consume_particles"]).unwrap_or(true),
        effects: cons["on_consume_effects"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|effect| {
                if let Some(kind) = effect["type"].as_str().filter(|k| {
                    k.contains(':') && !k.starts_with("minecraft:") && !k.starts_with(':')
                }) {
                    return horizon_core::json_nbt::json_to_tag(effect).map(|data| {
                        Some(ConsumeEffect::Native {
                            kind: kind.to_owned(),
                            data: Arc::new(data),
                        })
                    });
                }
                Ok(parse_consume_effect(effect))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect(),
    })
}

/// One `on_consume_effects` entry. A bare type name is minecraft's own, as
/// a bare item id is: `apply_effects` and `:apply_effects` are
/// `minecraft:apply_effects`. A
/// namespaced kind outside `minecraft:` is the mod's own, kept whole for
/// the hook. An unknown `minecraft:` kind and a missing type are dropped.
pub fn parse_consume_effect(effect: &serde_json::Value) -> Option<ConsumeEffect> {
    let kind = effect.get("type")?.as_str()?;
    // `Identifier.bySeparator`: no namespace, or an empty one (`:clear_all_effects`), is minecraft's.
    let kind = match kind.split_once(':') {
        Some(("", path)) => format!("minecraft:{path}"),
        Some(_) => kind.to_owned(),
        None => format!("minecraft:{kind}"),
    };
    match kind.as_str() {
        "minecraft:apply_effects" => {
            let probability = effect
                .get("probability")
                .and_then(|p| p.as_f64())
                .map_or(1.0, |p| p as f32);
            let specs = effect
                .get("effects")?
                .as_array()?
                .iter()
                .map(consume_effect_spec)
                .collect::<Option<Vec<_>>>()?;
            Some(ConsumeEffect::ApplyEffects {
                effects: specs,
                probability,
            })
        }
        "minecraft:clear_all_effects" => Some(ConsumeEffect::ClearAllEffects),
        "minecraft:remove_effects" => {
            let mut targets = Vec::new();
            if let Some(eff) = effect.get("effects") {
                if let Some(s) = eff.as_str() {
                    targets.push(s.to_string());
                } else if let Some(arr) = eff.as_array() {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            targets.push(s.to_string());
                        }
                    }
                }
            }
            Some(ConsumeEffect::RemoveEffects(targets))
        }
        "minecraft:teleport_randomly" => Some(ConsumeEffect::TeleportRandomly(
            horizon_world::teleport_consume::TeleportConsume {
                diameter: effect
                    .get("diameter")
                    .and_then(serde_json::Value::as_f64)
                    .map_or(16.0, |d| d as f32),
                directional_particles: effect
                    .get("directional_particles")
                    .and_then(json_flag)
                    .unwrap_or(true),
            },
        )),
        "minecraft:play_sound" => effect
            .get("sound")
            .and_then(|s| s.as_str())
            .map(|s| ConsumeEffect::PlaySound(s.to_string())),
        k if !k.starts_with("minecraft:") => Some(ConsumeEffect::Native {
            kind: k.to_owned(),
            data: Arc::new(horizon_core::json_nbt::json_to_tag(effect).ok()?),
        }),
        _ => None,
    }
}

/// One `MobEffectInstance` of an `apply_effects` consume effect (its codec's defaults).
/// `DeathProtection.CODEC`: the `death_effects` of a `minecraft:death_protection`
/// component, in order (`applyEffects` runs each one). A missing or empty
/// list, as in `death_protection={}`, has none.
pub fn parse_death_effects(
    component: &Value,
) -> std::result::Result<Vec<ConsumeEffect>, horizon_core::json_nbt::JsonNbtError> {
    parse_consumable(&serde_json::json!({"on_consume_effects": component.get("death_effects").cloned().unwrap_or_else(|| serde_json::json!([]))})).map(|value| value.effects)
}

/// A flag as `Codec.BOOL` reads it: a boolean, or a number (a component's
/// `0b`/`1b` arrives as a number through NBT), non-zero being true.
pub(super) fn json_flag(v: &Value) -> Option<bool> {
    v.as_bool().or_else(|| v.as_f64().map(|n| n != 0.0))
}

pub(super) fn consume_effect_spec(e: &Value) -> Option<ConsumeEffectSpec> {
    let flag = |key: &str, default: bool| e.get(key).and_then(json_flag).unwrap_or(default);
    Some(ConsumeEffectSpec {
        id: e.get("id")?.as_str()?.to_string(),
        duration: e.get("duration").and_then(|d| d.as_i64()).unwrap_or(0) as i32,
        amplifier: e.get("amplifier").and_then(|a| a.as_i64()).unwrap_or(0) as i32,
        ambient: flag("ambient", false),
        show_particles: flag("show_particles", true),
        show_icon: flag("show_icon", flag("show_particles", true)),
    })
}
