//! `SulfurCubeArchetype.DIRECT_CODEC` and the item-to-holder binding.
use super::{ARCHETYPE_ATTRIBUTES, Archetype, Damage, DamageKind, Mob, Modifier, Operation};
use crate::{
    items::Items,
    lan::data::world::{Definitions, Refused},
    mobs::NamedDamage,
};
use horizon_client_core::identifier::parse_identifier;
use horizon_world::{attributes::entity::Catalog, worldgen::value_provider::FloatProvider};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    sync::{Arc, RwLock, Weak},
};

struct Contact {
    kind: NamedDamage,
    amount: FloatProvider,
    attributed: bool,
}

struct Entry {
    body: Archetype,
    modifiers: Vec<(String, Modifier)>,
    contact: Option<Contact>,
    /// `location_based_effects`: each an `effect` and its `requirements`.
    location_effects: Vec<Value>,
}

#[derive(Default)]
pub struct Archetypes {
    entries: Vec<Entry>,
    by_item: HashMap<String, Vec<usize>>,
    bodies: HashMap<String, Archetype>,
    swallowable: HashSet<String>,
}

static SERVER: RwLock<Weak<Archetypes>> = RwLock::new(Weak::new());
thread_local! {
    // The local client and integrated server use separate item/tag tables.
    static CLIENT: RefCell<Weak<Archetypes>> = const { RefCell::new(Weak::new()) };
}

pub(super) fn current() -> Option<Arc<Archetypes>> {
    CLIENT
        .with_borrow(Weak::upgrade)
        .or_else(|| SERVER.read().unwrap_or_else(|e| e.into_inner()).upgrade())
}

fn float(v: &Value) -> Option<f32> {
    let n = v.as_f64()? as f32;
    n.is_finite().then_some(n)
}

fn sound(value: &Value, items: &Items) -> Option<&'static str> {
    let id = crate::block_transform::sound_id(value)?;
    if value.is_string()
        && !items
            .component_registry
            .ids("minecraft:sound_event")
            .contains(&id)
    {
        return None;
    }
    mod_api::wire::intern(id.strip_prefix("minecraft:").unwrap_or(&id)).ok()
}

/// The optional `location_based_effects` of an archetype; `None` when they are malformed.
fn location_effects(v: &Value) -> Option<Vec<Value>> {
    let Some(list) = v.get("location_based_effects") else {
        return Some(Vec::new());
    };
    let list = list.as_array()?;
    (list.iter().all(|e| e["effect"]["type"].is_string())).then(|| list.clone())
}

fn decode(
    id: &str,
    v: &Value,
    items: &Items,
    catalog: &Catalog,
    damage: &dyn Fn(&str) -> Option<NamedDamage>,
) -> Option<Entry> {
    let mut modifiers = Vec::new();
    for value in v["attribute_modifiers"].as_array()? {
        let attr = parse_identifier(value["attribute"].as_str()?)?;
        catalog.id(&attr)?;
        let id = parse_identifier(value["id"].as_str()?)?;
        let operation = match value["operation"].as_str()? {
            "add_value" => Operation::AddValue,
            "add_multiplied_base" => Operation::AddMultipliedBase,
            "add_multiplied_total" => Operation::AddMultipliedTotal,
            _ => return None,
        };
        modifiers.push((
            attr,
            Modifier::new(&id, value["amount"].as_f64()?, operation).ok()?,
        ));
    }
    let explosion = match v.get("explosion") {
        Some(value) => {
            let fuse = i32::try_from(value["fuse"].as_u64()?)
                .ok()
                .filter(|n| *n > 0)?;
            let power = i32::try_from(value["power"].as_u64()?).ok()?;
            Some((fuse, power as f32, value["causes_fire"].as_bool()?))
        }
        None => None,
    };
    let contact = match v.get("contact_damage") {
        Some(value) => {
            let id = parse_identifier(value["damage_type"].as_str()?)?;
            let kind = damage(&id)?;
            let amount = FloatProvider::from_json(&value["amount"].to_string()).ok()?;
            if amount.bounds()[0] < 0.0 {
                return None;
            }
            Some(Contact {
                kind,
                amount,
                attributed: value["attribute_to_source"].as_bool()?,
            })
        }
        None => None,
    };
    let k = &v["knockback_modifiers"];
    let s = &v["sound_settings"];
    let body = Archetype {
        name: mod_api::wire::intern(id.strip_prefix("minecraft:").unwrap_or(id)).ok()?,
        buoyant: match v.get("buoyant") {
            Some(v) => v.as_bool()?,
            None => false,
        },
        explosion,
        contact_damage: contact.as_ref().map(|c| c.amount.bounds()[0]),
        knockback_resistance: 0.0,
        explosion_knockback_resistance: 0.0,
        bounciness: 0.0,
        friction_modifier: 1.0,
        air_drag_modifier: 1.0,
        horizontal_power: float(&k["horizontal_power"])?,
        vertical_power: float(&k["vertical_power"])?,
        hit_sound: sound(&s["hit_sound"], items)?,
        push_sound: sound(&s["push_sound"], items)?,
        push_cooldown: float(&s["push_sound_cooldown"])?,
        push_threshold: float(&s["push_sound_impulse_threshold"])?,
    };
    Some(Entry {
        body,
        modifiers,
        contact,
        location_effects: location_effects(v)?,
    })
}

impl Archetypes {
    pub fn bind(
        files: &Definitions,
        items: &Items,
        catalog: &Catalog,
        damage: &dyn Fn(&str) -> Option<NamedDamage>,
    ) -> Result<Self, Refused> {
        let mut result = Self::default();
        for (id, value) in files.entries("sulfur_cube_archetype") {
            let invalid =
                || Refused::new("sulfur_cube_archetype", id, "invalid definition or holder");
            let entry = decode(id, value, items, catalog, damage).ok_or_else(invalid)?;
            let set = &value["items"];
            let index = result.entries.len();
            if let Some(tag) = set.as_str().and_then(|s| s.strip_prefix('#')) {
                let tag = parse_identifier(tag).ok_or_else(invalid)?;
                for name in items.item_tags.get(&tag).into_iter().flatten() {
                    result.by_item.entry(name.clone()).or_default().push(index);
                }
            } else {
                for item in set
                    .as_array()
                    .map_or_else(|| std::slice::from_ref(set), Vec::as_slice)
                {
                    let name = item
                        .as_str()
                        .and_then(parse_identifier)
                        .ok_or_else(invalid)?;
                    items.get(&name).ok_or_else(invalid)?;
                    let matches = result.by_item.entry(name).or_default();
                    if matches.last() == Some(&index) {
                        return Err(invalid());
                    }
                    matches.push(index);
                }
            }
            result.entries.push(entry);
        }
        // The same body is sampled several times per tick. Combine its
        // attribute operations once rather than walking modifiers per call.
        for (item, matches) in &result.by_item {
            result.bodies.insert(item.clone(), result.combine(matches));
        }
        result.swallowable = items
            .item_tags
            .get("minecraft:sulfur_cube_swallowable")
            .cloned()
            .unwrap_or_default();
        Ok(result)
    }

    pub fn publish(self: &Arc<Self>) {
        *SERVER.write().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(self);
    }

    pub fn publish_client(self: &Arc<Self>) {
        CLIENT.set(Arc::downgrade(self));
    }

    pub(super) fn swallowable(&self, item: &str) -> bool {
        self.swallowable.contains(item)
    }

    pub(super) fn modifiers(&self, item: &str) -> impl Iterator<Item = &(String, Modifier)> {
        self.by_item
            .get(item)
            .into_iter()
            .flatten()
            .flat_map(|&i| &self.entries[i].modifiers)
    }

    pub(super) fn location_effects(
        &self,
        item: &str,
        previous: Option<&str>,
    ) -> impl Iterator<Item = &Value> {
        let previous = previous.and_then(|item| self.by_item.get(item));
        self.by_item
            .get(item)
            .into_iter()
            .flatten()
            .filter(move |i| !previous.is_some_and(|p| p.contains(i)))
            .flat_map(|&i| &self.entries[i].location_effects)
    }

    pub fn body(&self, item: &str) -> Option<Archetype> {
        self.bodies.get(item).copied()
    }

    fn combine(&self, matches: &[usize]) -> Archetype {
        let mut body = self.entries[*matches.last().unwrap()].body;
        let mut add = [0.0, 0.0, 0.0, 1.0, 1.0];
        let mut base = [1.0; 5];
        let mut total = [1.0; 5];
        for &idx in matches {
            let entry = &self.entries[idx];
            body.buoyant |= entry.body.buoyant;
            body.explosion = entry.body.explosion.or(body.explosion);
            body.contact_damage = entry.body.contact_damage.or(body.contact_damage);
            for (name, modifier) in &entry.modifiers {
                let Some(i) = ARCHETYPE_ATTRIBUTES.iter().position(|&id| id == name) else {
                    continue;
                };
                match modifier.operation() {
                    Operation::AddValue => add[i] += modifier.amount(),
                    Operation::AddMultipliedBase => base[i] += modifier.amount(),
                    Operation::AddMultipliedTotal => total[i] *= 1.0 + modifier.amount(),
                }
            }
        }
        let values: [f64; 5] = std::array::from_fn(|i| add[i] * base[i] * total[i]);
        body.knockback_resistance = values[0];
        body.explosion_knockback_resistance = values[1] as f32;
        body.bounciness = values[2] as f32;
        body.friction_modifier = values[3] as f32;
        body.air_drag_modifier = values[4] as f32;
        body
    }
}

/// `applyContactDamage` samples each matching contact once per target, in
/// registry order. Unlike sounds and knockback these aren't last-wins.
pub(super) fn contacts(m: &mut Mob, mut apply: impl FnMut(f32, Damage, &'static str)) {
    let Some(table) = current() else {
        if let Some(amount) = super::archetype(m).and_then(|a| a.contact_damage) {
            apply(
                amount,
                Damage::of(DamageKind::SulfurCubeHot),
                "minecraft:sulfur_cube_hot",
            );
        }
        return;
    };
    let Some(matches) = m.extra.body_id().and_then(|item| table.by_item.get(item)) else {
        return;
    };
    for &idx in matches {
        let Some(c) = &table.entries[idx].contact else {
            continue;
        };
        let kind = if c.kind.name == "minecraft:sulfur_cube_hot" {
            DamageKind::SulfurCubeHot
        } else {
            DamageKind::Named(c.kind)
        };
        let source = if c.attributed {
            Damage {
                kind,
                ..Damage::mob(m.id, [m.position.x, m.position.y, m.position.z])
                    .with_species(m.species())
            }
        } else {
            Damage::of(kind)
        };
        apply(c.amount.sample(&mut m.random), source, c.kind.name);
    }
}

#[cfg(test)]
#[path = "location_effects_tests.rs"]
mod location_effects_tests;
