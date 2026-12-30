//! The mob attributes shared by commands, gameplay and persistent data.
use super::absorption;
use crate::living_attributes::LivingAttributes;
use crate::mobs::{
    Mob, Species,
    finalize::{self, Attr},
    rabbit, sulfur_cube,
};
use horizon_client_core::nbt_value::{float, text};
use horizon_core::nbt::Tag;
use horizon_world::attributes::entity::{Catalog, EntityAttributes};
use horizon_world::attributes::{Operation, Packed};
use std::sync::Arc;

/// Attributes shared by commands, damage, absorption and travel.
pub const ATTRIBUTES: [&str; 4] = [
    "minecraft:armor",
    "minecraft:armor_toughness",
    "minecraft:max_absorption",
    "minecraft:friction_modifier",
];

/// Commands and admission share the same lazy map. A sulfur cube's first
/// query can precede its first body tick, so seed its other attributes here.
pub fn ensure_map<'a>(
    mob: &'a mut Mob,
    catalog: &Arc<Catalog>,
) -> Option<&'a mut EntityAttributes> {
    if mob.extra.armor_attributes.is_none() {
        let mut map = catalog.create(&mob.kind.id)?;
        if mob.species() == Species::SulfurCube {
            sulfur_cube::seed_saved_attributes(&mut map, mob);
        } else if let Some(key) = catalog.id("minecraft:armor")
            && let Some((_, entry)) = crate::entity_nbt::attribute_entries(mob)
                .into_iter()
                .find(|(id, _)| id == "minecraft:armor")
        {
            // A cube's size, a killer rabbit or a closed shulker can
            // already have set armor when the first command sees it.
            let packed = Packed {
                base: finalize::base_value(mob, Attr::Armor),
                modifiers: crate::living_attributes::saved_modifiers(&entry),
            };
            map.edit(key, |a, o| a.apply(&packed, o));
        }
        absorption::seed(mob, &mut map);
        mob.extra.armor_attributes = Some(Box::new(map));
    }
    mob.extra.armor_attributes.as_deref_mut()
}

/// An effect can have made an instance before the first command. Bring
/// that state into the map before a reload or a gear change replaces it.
pub fn ensure_pending(mob: &mut Mob, catalog: &Arc<Catalog>) {
    if mob.extra.armor_attributes.is_none()
        && mob.extra.live.saved_entry(absorption::ATTRIBUTE).is_some()
    {
        ensure_map(mob, catalog);
    }
}

/// A world load can lose a mod that widened an attribute's bounds.
pub fn load(mob: &mut Mob, catalog: &Arc<Catalog>, tag: &mut Tag) {
    apply(mob, catalog, tag, true);
}

/// A summon or a live NBT edit keeps the raw base. Vanilla applies the
/// bounds to the final value, after the modifiers have run.
pub fn load_live(mob: &mut Mob, catalog: &Arc<Catalog>, tag: &mut Tag) {
    apply(mob, catalog, tag, false);
}

/// `AttributeMap.apply` loads entries into the existing map. A fresh
/// spawn or save gets a map only if it names one of these attributes.
fn apply(mob: &mut Mob, catalog: &Arc<Catalog>, tag: &mut Tag, from_disk: bool) {
    use sulfur_cube::ARCHETYPE_ATTRIBUTES;
    let sulfur = mob.species() == Species::SulfurCube;
    let mut map = mob.extra.armor_attributes.take();
    let reloading = map.is_some();
    let mut supplied_armor = false;
    if let Some(Tag::List(entries)) = tag.get_mut("attributes") {
        let mut retained = [false; ATTRIBUTES.len() + ARCHETYPE_ATTRIBUTES.len()];
        entries.retain(|entry| {
            let Some(id) = text(entry.get("id")) else {
                return true;
            };
            let path = id.strip_prefix(':').unwrap_or(&id);
            // The sulfur cube's body shares this map. Apply the incoming
            // entries in order, including on a reload before the first tick.
            let Some((index, name)) = ATTRIBUTES
                .into_iter()
                .chain(ARCHETYPE_ATTRIBUTES.into_iter().filter(|_| sulfur))
                .enumerate()
                .find(|(_, name)| *name == id || name.strip_prefix("minecraft:") == Some(path))
            else {
                return true;
            };
            let Some(key) = catalog.id(name) else {
                return true;
            };
            if map.is_none() {
                map = catalog.create(&mob.kind.id).map(Box::new);
            }
            let Some(map) = map.as_mut() else {
                return true;
            };
            let base = float(entry.get("base")).unwrap_or(0.0);
            let packed = Packed {
                base: if from_disk {
                    crate::living_attributes::loaded_base(
                        name,
                        catalog.attribute(key).definition,
                        base,
                    )
                } else {
                    base
                },
                modifiers: crate::living_attributes::saved_modifiers(entry),
            };
            let Some(Ok(())) = map.edit(key, |a, o| a.apply(&packed, o)) else {
                return true;
            };
            supplied_armor |= name == "minecraft:armor";
            if name == "minecraft:max_absorption" {
                finalize::mark_max_absorption_dirty(mob);
            }
            // Keep the first canonical entry's place in the retained tag. The
            // save will replace it with the merged instance, or append a new one.
            name == id && !std::mem::replace(&mut retained[index], true)
        });
    }
    if let Some(mut map) = map {
        // MagmaCube.setSize runs before the saved attributes and Rabbit.setVariant
        // after them. Both have already written the species base into the store.
        if ((mob.species() == Species::MagmaCube && !supplied_armor)
            || (mob.species() == Species::Rabbit && mob.extra.variant == rabbit::EVIL))
            && let Some(key) = catalog.id("minecraft:armor")
        {
            let base = finalize::base_value(mob, Attr::Armor);
            map.edit(key, |a, o| a.set_base_value(base, o));
        }
        absorption::seed(mob, &mut map);
        merge_loaded(mob, &map, reloading);
        mob.extra.armor_attributes = Some(map);
    }
}

/// `AttributeMap.pack` keeps only the permanent entries. Copy the full
/// instance with `AttributeInstance.replaceFrom` for an in-place reload,
/// including operations that still affect the value but will not be saved.
fn merge_loaded(mob: &mut Mob, map: &EntityAttributes, reloading: bool) {
    let mut live = std::mem::take(&mut mob.extra.live);
    for name in ATTRIBUTES {
        let Some(value) = map.catalog().id(name).and_then(|key| map.instance(key)) else {
            continue;
        };
        if name == "minecraft:armor" && mob.species() != Species::SulfurCube {
            finalize::set_base(mob, Attr::Armor, value.base_value());
            // Discard unnormalized spellings (such as ":wide") decoded
            // before admission. The instance owns the merged identifiers.
            if let Some(store) = mob.extra.attributes.as_mut() {
                store.modifiers.retain(|m| m.attr != Attr::Armor);
            }
            for modifier in value.permanent_modifiers() {
                let op = match modifier.operation() {
                    Operation::AddValue => finalize::Op::AddValue,
                    Operation::AddMultipliedBase => finalize::Op::AddMultipliedBase,
                    Operation::AddMultipliedTotal => finalize::Op::AddMultipliedTotal,
                };
                finalize::add_modifier(
                    mob,
                    Attr::Armor,
                    modifier.id().to_owned(),
                    modifier.amount(),
                    op,
                );
            }
            // A previous command may have left a saved copy in the live
            // map as well. It must not override this base on a later rebuild.
            if live.saved_entry(name).is_none() {
                continue;
            }
        }
        live.remember_instance(name, value);
    }
    let full = reloading || live.built().is_some();
    restore_instances(mob, map, &mut live, full);
    mob.extra.live = live;
}

/// A write to a different attribute can invalidate the lazy map. Rebuild
/// any operation state that cannot be recovered from the saved entries
/// before the equipment pass adds the current gear.
pub fn restore_operations(mob: &mut Mob) {
    if mob.extra.live.built().is_none()
        && let Some(map) = mob.extra.armor_attributes.as_deref()
    {
        let mut live = std::mem::take(&mut mob.extra.live);
        restore_instances(mob, map, &mut live, false);
        mob.extra.live = live;
    }
}

fn restore_instances(mob: &Mob, map: &EntityAttributes, live: &mut LivingAttributes, full: bool) {
    for name in ATTRIBUTES {
        let Some(key) = map.catalog().id(name) else {
            continue;
        };
        let Some(value) = map.instance(key) else {
            continue;
        };
        // AttributeInstance.apply can leave a modifier in its old operation
        // even after the same id was replaced or removed. Transient
        // modifiers also survive a reload without being packed. Only an
        // instance with one operation per permanent id and a base that
        // survives a lazy reload unchanged can stay lazy.
        if !full
            && map
                .catalog()
                .attribute(key)
                .definition
                .sanitize(value.base_value())
                == value.base_value()
            && Operation::ALL
                .into_iter()
                .flat_map(|op| value.operation_modifiers(op))
                .count()
                == value.permanent_modifiers().len()
        {
            continue;
        }
        let worn = live.has_worn();
        live.edit(
            map.catalog(),
            &mob.kind.id,
            name,
            false,
            || {
                crate::entity_nbt::attribute_entries(mob)
                    .into_iter()
                    .map(|(_, entry)| entry)
                    .collect()
            },
            |a, o| {
                // Apply over retained equipment, keeping its transient modifiers.
                if worn {
                    a.apply(&value.pack(), o)
                } else {
                    a.replace_from(value, o)
                }
            },
        );
    }
}

/// `collectEquipmentChanges` removes a modifier with a matching id
/// before adding the stack's transient one. Unequipping must not revive
/// that permanent modifier in commands or the next saved record.
pub fn equipment_changed(mob: &mut Mob, catalog: &Arc<Catalog>, absorption_changed: bool) {
    if absorption_changed {
        ensure_pending(mob, catalog);
        finalize::mark_max_absorption_dirty(mob);
    }
    let live = &mut mob.extra.live;
    let Some(map) = mob.extra.armor_attributes.as_deref_mut() else {
        return;
    };
    for name in ATTRIBUTES {
        let Some(key) = map.catalog().id(name) else {
            continue;
        };
        let Some(value) = map.instance(key) else {
            continue;
        };
        if value.permanent_modifiers().is_empty() {
            continue;
        }
        let Some(current) = live.built().and_then(|attributes| {
            let handle = attributes.lookup(attributes.key(name).as_ref())?;
            attributes.instance(&handle).ok()
        }) else {
            continue;
        };
        let lost: Vec<_> = value
            .permanent_modifiers()
            .iter()
            .filter(|m| {
                !current
                    .permanent_modifiers()
                    .iter()
                    .any(|x| x.id() == m.id())
            })
            .map(|m| m.id().to_owned())
            .collect();
        if lost.is_empty() {
            continue;
        }
        map.edit(key, |value, observer| {
            for id in &lost {
                let _ = value.remove(id, observer);
            }
        });
        if name == "minecraft:armor"
            && let Some(attrs) = mob.extra.attributes.as_mut()
        {
            attrs
                .modifiers
                .retain(|m| m.attr != Attr::Armor || !lost.iter().any(|id| id == &*m.id));
        }
        if live.saved_entry(name).is_some() {
            live.remember_instance(name, map.instance(key).unwrap());
        }
    }
}
