//! `ClientboundUpdateAttributesPacket`: the attribute instances a server syncs
//! to its clients. `ServerEntity.sendPairingData` sends every client-syncable
//! instance an entity has (`AttributeMap.getSyncableAttributes`: the instances
//! created so far, not the type's defaults), `sendDirtyEntityData` the ones
//! changed since (`getAttributesToSync`), to the trackers and the player itself.
use horizon_protocol::packets::play::{AttributeModifier, AttributeSnapshot};
use horizon_world::attributes::{
    Instance, Modifier, Operation,
    entity::{AttributeId, EntityAttributes},
    live::LiveAttributes,
};

/// `AttributeModifier.Operation.id`.
pub fn operation_id(op: Operation) -> i32 {
    match op {
        Operation::AddValue => 0,
        Operation::AddMultipliedBase => 1,
        Operation::AddMultipliedTotal => 2,
    }
}

/// An `Operation`'s serialized name (`add_value` ...) as its id.
pub fn operation_named(name: &str) -> i32 {
    match name {
        "add_multiplied_base" => 1,
        "add_multiplied_total" => 2,
        _ => 0,
    }
}

/// `AttributeSnapshot`: the base and every modifier, in the order they were added.
pub fn snapshot(attribute: AttributeId, instance: &Instance) -> AttributeSnapshot {
    AttributeSnapshot {
        attribute: attribute.registry_id(),
        base: instance.base_value(),
        modifiers: instance
            .modifiers()
            .iter()
            .map(|m| AttributeModifier {
                id: m.id().to_owned(),
                amount: m.amount(),
                operation: operation_id(m.operation()),
            })
            .collect(),
    }
}

/// `AttributeMap.getSyncableAttributes` of a live map (a player's).
pub fn syncable<G: FnMut() -> i32>(map: &LiveAttributes<G>) -> Vec<AttributeSnapshot> {
    let mut out = Vec::new();
    syncable_into(map, &mut out);
    out
}

/// The syncable attributes of `map`, written over `out` while keeping its allocation.
pub fn syncable_into<G: FnMut() -> i32>(map: &LiveAttributes<G>, out: &mut Vec<AttributeSnapshot>) {
    let catalog = map.catalog();
    let mut len = 0;
    for (_, key, instance) in map
        .instances()
        .filter(|(_, key, _)| catalog.attribute(key.attribute()).syncable)
    {
        if let Some(old) = out.get_mut(len) {
            old.attribute = key.attribute().registry_id();
            old.base = instance.base_value();
            sync_modifiers(instance, &mut old.modifiers);
        } else {
            out.push(snapshot(key.attribute(), instance));
        }
        len += 1;
    }
    out.truncate(len);
}

fn sync_modifiers(instance: &Instance, out: &mut Vec<AttributeModifier>) {
    let mut len = 0;
    for modifier in instance.modifiers() {
        if let Some(old) = out.get_mut(len) {
            old.id.clear();
            old.id.push_str(modifier.id());
            old.amount = modifier.amount();
            old.operation = operation_id(modifier.operation());
        } else {
            out.push(AttributeModifier {
                id: modifier.id().to_owned(),
                amount: modifier.amount(),
                operation: operation_id(modifier.operation()),
            });
        }
        len += 1;
    }
    out.truncate(len);
}

/// `getAttributesToSync`, cleared once read (`ServerEntity.sendDirtyEntityData`).
pub fn take_dirty<G: FnMut() -> i32>(map: &mut LiveAttributes<G>) -> Vec<AttributeSnapshot> {
    if map.sync().is_empty() {
        return Vec::new();
    }
    let handles: Vec<_> = map.sync().values().flatten().cloned().collect();
    map.sync_mut().clear();
    handles
        .iter()
        .filter_map(|h| {
            let key = map.attribute(h).ok()?;
            Some(snapshot(key.attribute(), map.instance(h).ok()?))
        })
        .collect()
}

/// `ClientPacketListener.handleUpdateAttributes`: each instance the server
/// synced takes its base and exactly its modifiers (`removeModifiers`, then
/// `addTransientModifier` for each). An attribute the map doesn't know is
/// skipped, as vanilla warns and skips it.
pub fn apply<G: FnMut() -> i32>(map: &mut LiveAttributes<G>, values: &[AttributeSnapshot]) {
    for s in values {
        let Some(key) = map
            .keys()
            .iter()
            .find(|k| k.attribute().registry_id() == s.attribute)
            .cloned()
        else {
            continue;
        };
        let Ok(Some(handle)) = map.get_instance(Some(key)) else {
            continue;
        };
        let modifiers: Vec<_> = s
            .modifiers
            .iter()
            .filter_map(|m| Modifier::new(&m.id, m.amount, operation(m.operation)).ok())
            .collect();
        let _ = map.edit(&handle, |instance, observer| {
            instance.set_base_value(s.base, observer)?;
            instance.remove_all(observer)?;
            for m in modifiers {
                instance.add_transient(m, observer)?;
            }
            Ok(())
        });
    }
}

/// `AttributeModifier.Operation.BY_ID`.
fn operation(id: i32) -> Operation {
    match id {
        1 => Operation::AddMultipliedBase,
        2 => Operation::AddMultipliedTotal,
        _ => Operation::AddValue,
    }
}

/// The client-syncable instances of a generic attribute map.
pub fn generic_syncable(map: &EntityAttributes) -> impl Iterator<Item = AttributeSnapshot> + '_ {
    let catalog = map.catalog();
    catalog
        .attributes()
        .filter(|(_, a)| a.syncable)
        .filter_map(move |(id, _)| map.instance(id).map(|i| snapshot(id, i)))
}

/// Adds a modifier to the snapshot of `attribute`, creating it with `base`.
pub fn add_modifier(
    out: &mut Vec<AttributeSnapshot>,
    attribute: i32,
    base: f64,
    modifier: AttributeModifier,
) {
    let snapshot = instance(out, attribute, base);
    match snapshot.modifiers.iter_mut().find(|m| m.id == modifier.id) {
        Some(m) => *m = modifier,
        None => snapshot.modifiers.push(modifier),
    }
}

/// The snapshot of `attribute`, created with `base` if it isn't there yet.
pub fn instance(
    out: &mut Vec<AttributeSnapshot>,
    attribute: i32,
    base: f64,
) -> &mut AttributeSnapshot {
    let i = match out.iter().position(|a| a.attribute == attribute) {
        Some(i) => i,
        None => {
            out.push(AttributeSnapshot {
                attribute,
                base,
                modifiers: Vec::new(),
            });
            out.len() - 1
        }
    };
    &mut out[i]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_live_map_reports_base_and_modified_value() {
        use horizon_world::{attribute_map::ValueKind, attributes::entity::Catalog};
        use std::sync::Arc;
        let bits = |n: f64| format!("{:016x}", n.to_bits());
        let catalog = Arc::new(Catalog::from_json(&serde_json::json!({
            "data_version": horizon_world::DATA_VERSION,
            "attributes": [{"id": "minecraft:max_health", "default": bits(20.0), "syncable": true}],
            "entities": {"minecraft:player": {"minecraft:max_health": bits(20.0)}}
        })).unwrap());
        let mut player = LiveAttributes::new(catalog, "minecraft:player", &[17], || 1).unwrap();
        let key = player.key("minecraft:max_health").unwrap();
        let handle = player.get_instance(Some(key.clone())).unwrap().unwrap();
        player
            .edit(&handle, |instance, observer| {
                instance.add_transient(
                    Modifier::new("test:health", 4.0, Operation::AddValue).unwrap(),
                    observer,
                )
            })
            .unwrap();
        assert_eq!(
            player.value(Some(key.clone()), ValueKind::Base).unwrap(),
            20.0
        );
        assert_eq!(player.value(Some(key), ValueKind::Computed).unwrap(), 24.0);
        assert!(player.key("minecraft:missing").is_none());
    }

    #[test]
    fn modifiers_replace_by_id_and_instances_are_created_once() {
        let mut out = Vec::new();
        let m = |id: &str, amount| AttributeModifier {
            id: id.into(),
            amount,
            operation: 0,
        };
        add_modifier(&mut out, 1, 0.0, m("minecraft:armor.helmet", 3.0));
        add_modifier(&mut out, 1, 5.0, m("minecraft:armor.chestplate", 8.0));
        add_modifier(&mut out, 1, 5.0, m("minecraft:armor.helmet", 2.0));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].base, 0.0);
        assert_eq!(
            out[0].modifiers,
            [
                m("minecraft:armor.helmet", 2.0),
                m("minecraft:armor.chestplate", 8.0)
            ]
        );
        instance(&mut out, 26, 0.7);
        assert_eq!(out.len(), 2);
    }

    /// `syncable_into` writes over the vec it is given: warmed snapshots keep their allocation,
    /// and their modifiers keep theirs (the vec and each id's string), when a modifier is
    /// replaced, another removed, and a second attribute's modifier removed.
    #[test]
    fn syncable_into_reuses_the_buffers_it_is_given() {
        use horizon_world::attributes::entity::Catalog;
        use std::sync::Arc;
        let bits = |n: f64| format!("{:016x}", n.to_bits());
        let catalog = Arc::new(
            Catalog::from_json(&serde_json::json!({
                "data_version": horizon_world::DATA_VERSION,
                "attributes": [
                    {"id": "minecraft:max_health", "default": bits(20.0), "syncable": true},
                    {"id": "minecraft:movement_speed", "default": bits(0.1), "syncable": true}
                ],
                "entities": {"minecraft:player": {
                    "minecraft:max_health": bits(20.0),
                    "minecraft:movement_speed": bits(0.1)
                }}
            }))
            .unwrap(),
        );
        let mut player = LiveAttributes::new(catalog, "minecraft:player", &[17, 18], || 1).unwrap();
        let health = player.key("minecraft:max_health").unwrap();
        let speed = player.key("minecraft:movement_speed").unwrap();
        let health_id = health.attribute().registry_id();
        let health_handle = player.get_instance(Some(health.clone())).unwrap().unwrap();
        let speed_handle = player.get_instance(Some(speed.clone())).unwrap().unwrap();
        player
            .edit(&health_handle, |instance, observer| {
                instance.add_transient(
                    Modifier::new("test:health", 4.0, Operation::AddValue).unwrap(),
                    observer,
                )?;
                instance.add_transient(
                    Modifier::new("test:regen", 1.0, Operation::AddValue).unwrap(),
                    observer,
                )
            })
            .unwrap();
        player
            .edit(&speed_handle, |instance, observer| {
                instance.add_transient(
                    Modifier::new("test:speed", 0.02, Operation::AddValue).unwrap(),
                    observer,
                )
            })
            .unwrap();
        let mut out = Vec::new();
        syncable_into(&player, &mut out);
        assert_eq!(out, syncable(&player));
        assert_eq!(out.len(), 2);
        let at = out.iter().position(|s| s.attribute == health_id).unwrap();
        assert_eq!(out[at].modifiers.len(), 2);
        let (ptr, capacity) = (out.as_ptr(), out.capacity());
        let (modifiers_ptr, modifiers_capacity) =
            (out[at].modifiers.as_ptr(), out[at].modifiers.capacity());
        let id_ptr = out[at].modifiers[0].id.as_ptr();

        // One modifier renamed (same length, so its string buffer suffices) and re-amounted, the
        // other removed, and the second attribute's modifier removed.
        player
            .edit(&health_handle, |instance, observer| {
                instance.remove("test:regen", observer)?;
                instance.remove("test:health", observer)?;
                instance.add_transient(
                    Modifier::new("test:healtz", 6.0, Operation::AddValue).unwrap(),
                    observer,
                )
            })
            .unwrap();
        player
            .edit(&speed_handle, |instance, observer| {
                instance.remove_all(observer)
            })
            .unwrap();
        syncable_into(&player, &mut out);
        assert_eq!(out, syncable(&player));
        assert_eq!(out.len(), 2);
        assert_eq!(
            out[at].modifiers,
            [AttributeModifier {
                id: "test:healtz".into(),
                amount: 6.0,
                operation: 0,
            }]
        );
        let other = 1 - at;
        assert!(
            out[other].modifiers.is_empty(),
            "the removed modifier's tail entry is gone"
        );
        assert_eq!(out.as_ptr(), ptr, "the outer allocation is kept");
        assert_eq!(out.capacity(), capacity);
        assert_eq!(
            out[at].modifiers.as_ptr(),
            modifiers_ptr,
            "the nested allocation is kept"
        );
        assert_eq!(out[at].modifiers.capacity(), modifiers_capacity);
        assert_eq!(
            out[at].modifiers[0].id.as_ptr(),
            id_ptr,
            "the modifier id buffer is kept"
        );
    }
}
