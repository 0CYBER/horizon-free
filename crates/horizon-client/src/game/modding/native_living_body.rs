//! Single read path for living entity fields, shared by `LivingRef` reads and `HitHost` views
//! (`LivingView`). Every function reads directly from a borrowed [`LivingBody`].
use super::native_living_effects::{active_effect, mob_effect};
use horizon_client::health::LivingBody;
use horizon_items::items::ItemStack;
use horizon_world::attribute_map::ValueKind;
use horizon_world::attributes::entity::Catalog;
use mod_api::{ActiveEffect, EffectKey, EquipmentSlot, Hand};
use std::sync::Arc;

fn non_empty_stack(stack: Option<ItemStack>) -> Option<ItemStack> {
    stack.filter(|s| s.count > 0 && &*s.item != "minecraft:air")
}

/// `LivingEntity.getHealth`.
pub(super) fn body_health(body: LivingBody<'_>) -> Option<f32> {
    Some(match body {
        LivingBody::Mob(mob) => mob.health,
        LivingBody::Player(player) => player.health,
        LivingBody::Dragon(dragon) => dragon.health,
    })
}

/// `LivingEntity.getAbsorptionAmount`. None for armor stands and the dragon.
pub(super) fn body_absorption(body: LivingBody<'_>) -> Option<f32> {
    match body {
        LivingBody::Mob(mob) => Some(mob.absorption),
        LivingBody::Player(player) => Some(player.absorption),
        LivingBody::Dragon(_) => None,
    }
}

/// `LivingEntity.getMaxHealth`.
pub(super) fn body_max_health(body: LivingBody<'_>, catalog: Option<&Arc<Catalog>>) -> Option<f32> {
    match body {
        LivingBody::Player(_) => {
            body_attribute(body, catalog, "minecraft:max_health", ValueKind::Computed)
                .map(|max| max as f32)
        }
        LivingBody::Mob(mob) => Some(mob.attrs.max_health),
        LivingBody::Dragon(dragon) => Some(dragon.max_health),
    }
}

/// `AttributeMap.getValue` / `getBaseValue`.
pub(super) fn body_attribute(
    body: LivingBody<'_>,
    catalog: Option<&Arc<Catalog>>,
    name: &str,
    kind: ValueKind,
) -> Option<f64> {
    match body {
        LivingBody::Player(player) => {
            let attributes = player.attributes?;
            let key = attributes.key(name)?;
            attributes.value(Some(key), kind).ok()
        }
        LivingBody::Mob(mob) => {
            let catalog = catalog?;
            mob.extra.live.read(catalog, &mob.kind.id, name, kind, || {
                horizon_client::entity_nbt::attribute_entries(mob)
                    .into_iter()
                    .map(|(_, entry)| entry)
                    .collect()
            })
        }
        LivingBody::Dragon(dragon) => {
            let catalog = catalog?;
            dragon
                .live
                .read(catalog, "minecraft:ender_dragon", name, kind, Vec::new)
        }
    }
}

/// `LivingEntity.getEffect`.
pub(super) fn body_effect(body: LivingBody<'_>, effect: EffectKey) -> Option<ActiveEffect> {
    let def = mod_api::__private::effect_index(effect)
        .and_then(horizon_client_core::potions::effect_by_index)?;
    match body {
        LivingBody::Player(player) => player.effects?.get_registered(def.index).map(active_effect),
        LivingBody::Mob(mob) => {
            let e = mob
                .extra
                .effects
                .iter()
                .find(|e| e.registry_index == Some(def.index))?;
            Some(mob_effect(mob, e))
        }
        LivingBody::Dragon(_) => None,
    }
}

/// `LivingEntity.getActiveEffects`.
pub(super) fn body_effects(body: LivingBody<'_>) -> Option<Vec<ActiveEffect>> {
    match body {
        LivingBody::Player(player) => {
            Some(player.effects?.list.iter().map(active_effect).collect())
        }
        LivingBody::Mob(mob) => Some(
            mob.extra
                .effects
                .iter()
                .map(|e| mob_effect(mob, e))
                .collect(),
        ),
        LivingBody::Dragon(_) => None,
    }
}

/// `LivingEntity.hasEffect`.
pub(super) fn body_potion_affected(body: LivingBody<'_>, effect: EffectKey) -> bool {
    let Some(def) = mod_api::__private::effect_index(effect)
        .and_then(horizon_client_core::potions::effect_by_index)
    else {
        return false;
    };
    match body {
        LivingBody::Player(player) => player
            .effects
            .is_some_and(|effects| effects.get_registered(def.index).is_some()),
        LivingBody::Mob(mob) => mob
            .extra
            .effects
            .iter()
            .any(|e| e.registry_index == Some(def.index)),
        LivingBody::Dragon(_) => false,
    }
}

/// `LivingEntity.getItemInHand` / `getItemBySlot` for `MainHand` and `OffHand`.
pub(super) fn body_hand_item(body: LivingBody<'_>, hand: Hand) -> Option<ItemStack> {
    let slot = match hand {
        Hand::Main => EquipmentSlot::MainHand,
        Hand::Off => EquipmentSlot::OffHand,
    };
    match body {
        LivingBody::Mob(mob) => non_empty_stack(mob.equipment_stacks()[slot as usize].clone()),
        LivingBody::Player(player) => {
            let stack = match hand {
                Hand::Main => player.main_hand,
                Hand::Off => player.off_hand,
            };
            non_empty_stack(stack.cloned())
        }
        LivingBody::Dragon(body) => non_empty_stack(body.equipment.get(slot as usize).cloned()),
    }
}

/// `Mob.isNoAi`. `None` for non-mobs.
pub(super) fn body_no_ai(body: LivingBody<'_>) -> Option<bool> {
    match body {
        LivingBody::Mob(mob) => Some(mob.no_ai),
        LivingBody::Dragon(dragon) => Some(dragon.no_ai),
        LivingBody::Player(_) => None,
    }
}
