//! Registered entity attributes backed by live native-order maps and queues.
use super::{
    AttributeError, Instance, Modifier, Observer,
    entity::{AttributeId, Catalog},
};
use crate::{
    attribute_map::{AttributeMap, ModifierValueError, QueryWorld, ValueKind},
    effect_attribute_modifiers::{self as effects, Definitions},
    object_open_set::{ObjectKey, ObjectOpenSet},
    stored_effect_attributes::{self as stored, AttributeAccess},
};
use std::{
    convert::Infallible,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// The revision the next write of any map takes.
static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

fn next_revision() -> u64 {
    NEXT_REVISION.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone)]
pub struct Key {
    catalog: Arc<Catalog>,
    id: AttributeId,
    hash: i32,
}
impl Key {
    pub fn attribute(&self) -> AttributeId {
        self.id
    }
    pub fn name(&self) -> &str {
        &self.catalog.attribute(self.id).name
    }
}
impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.catalog, &other.catalog) && self.id == other.id
    }
}
impl Eq for Key {}
impl ObjectKey for Key {
    fn object_hash(&self) -> i32 {
        self.hash
    }
}
#[derive(Clone)]
pub struct Handle {
    owner: Arc<()>,
    index: usize,
    hash: i32,
}
impl Handle {
    pub fn index(&self) -> usize {
        self.index
    }
}
impl PartialEq for Handle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.owner, &other.owner) && self.index == other.index
    }
}
impl Eq for Handle {}
impl ObjectKey for Handle {
    fn object_hash(&self) -> i32 {
        self.hash
    }
}
#[derive(Debug)]
pub enum Error {
    UnknownEntity,
    InvalidHolderHashes,
    NullAttribute,
    MissingAttribute,
    MissingModifier,
    MissingInstanceModifier,
    ForeignInstance,
    DuplicateModifier(String),
}
#[derive(Clone)]
struct Node {
    handle: Handle,
    key: Key,
    value: Instance,
}
/// Observer for registered attributes. Registry syncability is immutable for
/// this binding; richer virtual attributes can use AttributeMap directly.
pub struct Dirty<'a> {
    map: &'a mut AttributeMap<Key, Handle>,
    handle: Handle,
    syncable: bool,
}
impl Observer for Dirty<'_> {
    type Error = Infallible;
    fn dirty(&mut self, _: &mut Instance) -> Result<(), Infallible> {
        self.map
            .modified(Some(self.handle.clone()), |_, _| Ok(self.syncable))
    }
}
#[derive(Clone)]
struct Data<G> {
    catalog: Arc<Catalog>,
    bases: Arc<[Option<f64>]>,
    keys: Vec<Key>,
    /// Node index per attribute id (`u32::MAX` when no instance was made):
    /// four bytes a slot, not sixteen for an `Option<usize>`, on every entity.
    by_id: Vec<u32>,
    owner: Arc<()>,
    nodes: Vec<Node>,
    next_identity: G,
    /// Names the state of the instances (see [`LiveAttributes::revision`]): taken anew by every write.
    revision: u64,
}
impl<G: FnMut() -> i32> Data<G> {
    fn base(&self, key: &Key) -> Option<f64> {
        Arc::ptr_eq(&self.catalog, &key.catalog)
            .then(|| self.bases[key.id.index()])
            .flatten()
    }
    fn supplier_by_id(&self, id: AttributeId, kind: ValueKind) -> Result<f64, Error> {
        let base = self.bases[id.index()].ok_or(Error::MissingAttribute)?;
        Ok(match kind {
            ValueKind::Base => base,
            ValueKind::Computed => self.catalog.attribute(id).definition.sanitize(base),
        })
    }
    fn node_index(&self, id: AttributeId) -> Option<usize> {
        let idx = self.by_id[id.index()];
        (idx != u32::MAX).then_some(idx as usize)
    }
    fn read_by_id(&self, id: AttributeId, kind: ValueKind) -> Result<f64, Error> {
        if let Some(node_idx) = self.node_index(id) {
            let value = &self.nodes[node_idx].value;
            return Ok(match kind {
                ValueKind::Computed => value.value(),
                ValueKind::Base => value.base_value(),
            });
        }
        self.supplier_by_id(id, kind)
    }
    fn supplier_read(&self, key: Option<&Key>, kind: ValueKind) -> Result<f64, Error> {
        let key = key.ok_or(Error::NullAttribute)?;
        let base = self.base(key).ok_or(Error::MissingAttribute)?;
        Ok(match kind {
            ValueKind::Base => base,
            ValueKind::Computed => self.catalog.attribute(key.id).definition.sanitize(base),
        })
    }
    fn instance_read(&self, handle: &Handle, kind: ValueKind) -> Result<f64, Error> {
        let value = &self.node(handle)?.value;
        Ok(match kind {
            ValueKind::Computed => value.value(),
            ValueKind::Base => value.base_value(),
        })
    }
    fn node(&self, h: &Handle) -> Result<&Node, Error> {
        if !Arc::ptr_eq(&self.owner, &h.owner) {
            return Err(Error::ForeignInstance);
        }
        self.nodes.get(h.index).ok_or(Error::ForeignInstance)
    }
    fn node_mut(&mut self, h: &Handle) -> Result<&mut Node, Error> {
        if !Arc::ptr_eq(&self.owner, &h.owner) {
            return Err(Error::ForeignInstance);
        }
        // The only way to a node's instance for writing: whatever the caller does with it is a new state.
        self.revision = next_revision();
        self.nodes.get_mut(h.index).ok_or(Error::ForeignInstance)
    }
    fn create(
        &mut self,
        map: &mut AttributeMap<Key, Handle>,
        key: Option<Key>,
    ) -> Result<Option<Handle>, Error> {
        let Some(key) = key else {
            return Ok(None);
        };
        let Some(base) = self.base(&key) else {
            return Ok(None);
        };
        let definition = self.catalog.attribute(key.id);
        let mut source = Instance::new(definition.definition);
        // Registered suppliers have no modifiers. Preserve exported base bits
        // rather than invoking an equality-short-circuiting setter here.
        source.base = base;
        let mut value = Instance::new(definition.definition);
        let idx = self.nodes.len();
        let handle = Handle {
            owner: self.owner.clone(),
            index: idx,
            hash: (self.next_identity)(),
        };
        let mut observer = Dirty {
            map,
            handle: handle.clone(),
            syncable: definition.syncable,
        };
        value
            .replace_from(&source, &mut observer)
            .map_err(convert_error)?;
        let id_index = key.id.index();
        self.revision = next_revision();
        self.nodes.push(Node {
            key,
            handle: handle.clone(),
            value,
        });
        debug_assert!(idx < u32::MAX as usize, "node count fits the by_id slot");
        self.by_id[id_index] = idx as u32;
        Ok(Some(handle))
    }
    fn edit<R>(
        &mut self,
        map: &mut AttributeMap<Key, Handle>,
        handle: &Handle,
        edit: impl FnOnce(&mut Instance, &mut Dirty<'_>) -> Result<R, AttributeError<Infallible>>,
    ) -> Result<R, Error> {
        let node = self.node_mut(handle)?;
        let syncable = node.key.catalog.attribute(node.key.id).syncable;
        let mut observer = Dirty {
            map,
            handle: handle.clone(),
            syncable,
        };
        edit(&mut node.value, &mut observer).map_err(convert_error)
    }
}
fn convert_error(error: AttributeError<Infallible>) -> Error {
    match error {
        AttributeError::DuplicateModifier(id) => Error::DuplicateModifier(id),
        AttributeError::Observer(e) => match e {},
    }
}
impl<G: FnMut() -> i32> QueryWorld<Key, Handle> for Data<G> {
    type Error = Error;
    fn supplier_has_attribute(
        &mut self,
        _: &mut AttributeMap<Key, Handle>,
        key: Option<Key>,
    ) -> Result<bool, Error> {
        Ok(key.is_some_and(|k| self.base(&k).is_some()))
    }
    fn supplier_has_modifier(
        &mut self,
        _: &mut AttributeMap<Key, Handle>,
        _: Option<Key>,
        _: &str,
    ) -> Result<bool, Error> {
        Ok(false)
    }
    fn supplier_value(
        &mut self,
        _: &mut AttributeMap<Key, Handle>,
        key: Option<Key>,
        kind: ValueKind,
    ) -> Result<f64, Error> {
        self.supplier_read(key.as_ref(), kind)
    }
    fn supplier_modifier_value(
        &mut self,
        _: &mut AttributeMap<Key, Handle>,
        key: Option<Key>,
        _: &str,
    ) -> Result<f64, Error> {
        let key = key.ok_or(Error::NullAttribute)?;
        self.base(&key).ok_or(Error::MissingAttribute)?;
        Err(Error::MissingModifier)
    }
    fn instance_value(
        &mut self,
        _: &mut AttributeMap<Key, Handle>,
        h: Handle,
        kind: ValueKind,
    ) -> Result<f64, Error> {
        self.instance_read(&h, kind)
    }
    fn instance_modifier(
        &mut self,
        _: &mut AttributeMap<Key, Handle>,
        h: Handle,
        id: &str,
    ) -> Result<Option<f64>, Error> {
        Ok(self.node(&h)?.value.modifier(id).map(|m| m.amount()))
    }
    fn set_instance_base(
        &mut self,
        map: &mut AttributeMap<Key, Handle>,
        h: Handle,
        value: f64,
    ) -> Result<(), Error> {
        self.edit(map, &h, |a, o| a.set_base_value(value, o))
    }
}
impl<G: FnMut() -> i32> AttributeAccess<Key, Handle> for Data<G> {
    type Error = Error;
    fn create_instance(
        &mut self,
        _: &mut Definitions<Key>,
        map: &mut AttributeMap<Key, Handle>,
        key: Option<Key>,
    ) -> Result<Option<Handle>, Error> {
        self.create(map, key)
    }
    fn remove_modifier(
        &mut self,
        _: &mut Definitions<Key>,
        map: &mut AttributeMap<Key, Handle>,
        h: &Handle,
        id: &str,
    ) -> Result<(), Error> {
        self.edit(map, h, |a, o| a.remove(id, o)).map(|_| ())
    }
    fn add_permanent(
        &mut self,
        _: &mut Definitions<Key>,
        map: &mut AttributeMap<Key, Handle>,
        h: &Handle,
        modifier: Modifier,
    ) -> Result<(), Error> {
        self.edit(map, h, |a, o| a.add_permanent(modifier, o))
    }
}
/// An identity allocator that can be copied with its state, so the attributes holding it can be.
pub trait Identities: FnMut() -> i32 + Send + Sync {
    fn clone_box(&self) -> Box<dyn Identities>;
}
impl<F: FnMut() -> i32 + Clone + Send + Sync + 'static> Identities for F {
    fn clone_box(&self) -> Box<dyn Identities> {
        Box::new(self.clone())
    }
}
impl Clone for Box<dyn Identities> {
    fn clone(&self) -> Self {
        // The boxed allocator's own copy, not a box around this box.
        (**self).clone_box()
    }
}
/// Owns an entity's instances and pending queues. Holder hashes come from the
/// registry runtime; instance hashes come from the supplied identity allocator.
/// Supplying oracle hashes permits reproducible JVM-order differential checks.
#[derive(Clone)]
pub struct LiveAttributes<G> {
    map: AttributeMap<Key, Handle>,
    data: Data<G>,
}
impl<G: FnMut() -> i32> LiveAttributes<G> {
    pub fn new(
        catalog: Arc<Catalog>,
        entity: &str,
        holder_hashes: &[i32],
        next_identity: G,
    ) -> Result<Self, Error> {
        let bases = catalog.default_bases(entity).ok_or(Error::UnknownEntity)?;
        if holder_hashes.len() != bases.len() {
            return Err(Error::InvalidHolderHashes);
        }
        let keys = catalog
            .attributes()
            .map(|(id, _)| Key {
                catalog: catalog.clone(),
                id,
                hash: holder_hashes[id.index()],
            })
            .collect();
        let by_id = vec![u32::MAX; bases.len()];
        Ok(Self {
            map: AttributeMap::default(),
            data: Data {
                catalog,
                bases,
                keys,
                by_id,
                owner: Arc::new(()),
                nodes: Vec::new(),
                next_identity,
                revision: next_revision(),
            },
        })
    }
    pub fn catalog(&self) -> &Arc<Catalog> {
        &self.data.catalog
    }
    /// Names the state of the instances: the same number twice means no instance was made, edited or
    /// reset in between (every write takes a number from one counter for all maps, so no two states of
    /// any maps share one, a copy excepted, which is the same state as what it was copied from). What
    /// is computed from the instances alone (their values, what they sync) can be kept with it and
    /// used again while it holds. The pending queues (`updates`, `sync`) are not part of it.
    pub fn revision(&self) -> u64 {
        self.data.revision
    }
    pub fn key(&self, name: &str) -> Option<Key> {
        self.data
            .catalog
            .id(name)
            .map(|id| self.data.keys[id.index()].clone())
    }
    pub fn keys(&self) -> &[Key] {
        &self.data.keys
    }
    pub fn lookup(&self, key: Option<&Key>) -> Option<Handle> {
        self.map.instances.get(key)
    }
    pub fn get_instance(&mut self, key: Option<Key>) -> Result<Option<Handle>, Error> {
        self.map
            .get_instance(key, |map, key| self.data.create(map, key))
    }
    pub fn has_attribute(&mut self, key: Option<Key>) -> Result<bool, Error> {
        self.map.has_attribute(key, &mut self.data)
    }
    pub fn has_modifier(&mut self, key: Option<Key>, id: &str) -> Result<bool, Error> {
        self.map.has_modifier(key, id, &mut self.data)
    }
    pub fn value(&self, key: Option<Key>, kind: ValueKind) -> Result<f64, Error> {
        if let Some(key) = key.as_ref()
            && Arc::ptr_eq(&self.data.catalog, &key.catalog)
        {
            return self.data.read_by_id(key.id, kind);
        }
        if let Some(handle) = self.map.instances.get(key.as_ref()) {
            return self.data.instance_read(&handle, kind);
        }
        self.data.supplier_read(key.as_ref(), kind)
    }
    /// O(1) value lookup by registered attribute name without cloning `Key` or `Handle`.
    pub fn value_of(&self, name: &str, kind: ValueKind) -> Result<f64, Error> {
        let id = self.data.catalog.id(name).ok_or(Error::MissingAttribute)?;
        self.data.read_by_id(id, kind)
    }
    /// `value_of(name, Computed)` when the read changes nothing: an instance that is not dirty (its cache is
    /// current) or none at all (the registered base). None: the name is unknown, or reading would recompute
    /// a dirty instance, which the caller leaves to `value_of`.
    pub fn clean_value_of(&self, name: &str) -> Option<f64> {
        let id = self.data.catalog.id(name)?;
        match self.data.node_index(id) {
            Some(node_idx) => {
                let value = &self.data.nodes[node_idx].value;
                (!value.is_dirty()).then(|| value.cached_value())
            }
            None => self.data.supplier_by_id(id, ValueKind::Computed).ok(),
        }
    }
    fn cached_value_by_id(&self, id: AttributeId) -> Result<f64, Error> {
        if let Some(node_idx) = self.data.node_index(id) {
            return Ok(self.data.nodes[node_idx].value.cached_value());
        }
        self.data.supplier_by_id(id, ValueKind::Computed)
    }
    fn computed_value_by_id(&self, id: AttributeId) -> Result<f64, Error> {
        if let Some(node_idx) = self.data.node_index(id) {
            return Ok(self.data.nodes[node_idx].value.compute_value());
        }
        self.data.supplier_by_id(id, ValueKind::Computed)
    }
    /// The computed value exactly as the instance's cache holds it, without
    /// recomputing a dirty instance. An absent instance reads its supplier
    /// base, the same fallback `AttributeMap.getValue` uses (only an instance
    /// carries modifiers). Native `AttributeInstance.getValue` is the only
    /// thing that recomputes and clears the dirty flag, so a reader vanilla
    /// performs on some paths only must take this rather than `value`.
    pub fn cached_value(&self, key: Option<&Key>) -> Result<f64, Error> {
        if let Some(key) = key
            && Arc::ptr_eq(&self.data.catalog, &key.catalog)
        {
            return self.cached_value_by_id(key.id);
        }
        if let Some(handle) = self.map.instances.get(key) {
            return Ok(self.data.node(&handle)?.value.cached_value());
        }
        self.data.supplier_read(key, ValueKind::Computed)
    }
    /// `cached_value` of the attribute with this registered name.
    pub fn cached_value_of(&self, name: &str) -> Result<f64, Error> {
        let id = self.data.catalog.id(name).ok_or(Error::MissingAttribute)?;
        self.cached_value_by_id(id)
    }
    /// The computed value of the attribute, calculating current dirty modifiers if needed.
    pub fn computed_value(&self, key: Option<&Key>) -> Result<f64, Error> {
        if let Some(key) = key
            && Arc::ptr_eq(&self.data.catalog, &key.catalog)
        {
            return self.computed_value_by_id(key.id);
        }
        if let Some(handle) = self.map.instances.get(key) {
            return Ok(self.data.node(&handle)?.value.compute_value());
        }
        let key = key.ok_or(Error::NullAttribute)?;
        let base = self.data.base(key).ok_or(Error::MissingAttribute)?;
        Ok(self
            .data
            .catalog
            .attribute(key.id)
            .definition
            .sanitize(base))
    }
    /// `computed_value` of the attribute with this registered name.
    pub fn computed_value_of(&self, name: &str) -> Result<f64, Error> {
        let id = self.data.catalog.id(name).ok_or(Error::MissingAttribute)?;
        self.computed_value_by_id(id)
    }
    pub fn modifier_value(&mut self, key: Option<Key>, id: &str) -> Result<f64, Error> {
        self.map
            .modifier_value(key, id, &mut self.data)
            .map_err(|e| match e {
                ModifierValueError::World(e) => e,
                ModifierValueError::MissingInstanceModifier => Error::MissingInstanceModifier,
            })
    }
    pub fn reset_base(&mut self, key: Option<Key>) -> Result<bool, Error> {
        self.map.reset_base(key, &mut self.data)
    }
    pub fn instance(&self, handle: &Handle) -> Result<&Instance, Error> {
        self.data.node(handle).map(|n| &n.value)
    }
    pub fn attribute(&self, handle: &Handle) -> Result<&Key, Error> {
        self.data.node(handle).map(|n| &n.key)
    }
    pub fn instances(&self) -> impl Iterator<Item = (&Handle, &Key, &Instance)> {
        self.data
            .nodes
            .iter()
            .map(|n| (&n.handle, &n.key, &n.value))
    }
    pub fn entries(&self) -> Vec<(Option<Key>, Option<Handle>)> {
        self.map.instances.entries()
    }
    pub fn updates(&self) -> &ObjectOpenSet<Handle> {
        &self.map.updates
    }
    pub fn updates_mut(&mut self) -> &mut ObjectOpenSet<Handle> {
        &mut self.map.updates
    }
    pub fn sync(&self) -> &ObjectOpenSet<Handle> {
        &self.map.sync
    }
    pub fn sync_mut(&mut self) -> &mut ObjectOpenSet<Handle> {
        &mut self.map.sync
    }
    pub fn edit<R>(
        &mut self,
        handle: &Handle,
        edit: impl FnOnce(&mut Instance, &mut Dirty<'_>) -> Result<R, AttributeError<Infallible>>,
    ) -> Result<R, Error> {
        self.data.edit(&mut self.map, handle, edit)
    }
    pub fn add_effect_modifiers(
        &mut self,
        definitions: &mut Definitions<Key>,
        amplifier: i32,
    ) -> Result<(), effects::Error<Error>> {
        stored::add(definitions, &mut self.map, &mut self.data, amplifier)
    }
    pub fn remove_effect_modifiers(
        &mut self,
        definitions: &mut Definitions<Key>,
    ) -> Result<(), effects::Error<Error>> {
        stored::remove(definitions, &mut self.map, &mut self.data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DATA_VERSION,
        attributes::{Operation, Tooltip, entity::AddedAttribute},
    };
    use serde_json::json;

    fn make_catalog(names: &[&str]) -> Arc<Catalog> {
        let bits = |n: f64| format!("{:016x}", n.to_bits());
        let attrs: Vec<_> = names
            .iter()
            .map(|name| {
                json!({
                    "id": name,
                    "default": bits(1.0),
                    "min": bits(0.0),
                    "max": bits(1024.0),
                    "syncable": true
                })
            })
            .collect();
        let mut defs = serde_json::Map::new();
        for name in names {
            defs.insert((*name).to_owned(), json!(bits(2.0)));
        }
        Arc::new(
            Catalog::from_json(&json!({
                "data_version": DATA_VERSION,
                "attributes": attrs,
                "entities": { "minecraft:player": defs }
            }))
            .unwrap(),
        )
    }

    #[test]
    fn by_id_and_well_known_match_hash_and_btree_lookups() {
        let names = [
            "minecraft:max_health",
            "minecraft:movement_speed",
            "minecraft:armor",
            "minecraft:air_drag_modifier",
        ];
        let base_catalog = make_catalog(&names);
        let extended = Arc::new(
            base_catalog
                .with_attributes(&[AddedAttribute {
                    mod_id: "sample".into(),
                    id: "sample:mana".into(),
                    definition: super::super::Definition::basic(10.0),
                    syncable: true,
                    tooltip: Tooltip::default(),
                }])
                .unwrap(),
        );
        for name in names.into_iter().chain(["sample:mana"]) {
            assert!(extended.id(name).is_some(), "missing id for {name}");
        }
        assert!(extended.id("minecraft:unknown_attr").is_none());

        let hashes = [1, 2, 3, 4];
        let mut next = 10;
        let mut attrs = LiveAttributes::new(base_catalog, "minecraft:player", &hashes, || {
            next += 1;
            next
        })
        .unwrap();
        let hp = attrs.key("minecraft:max_health").unwrap();
        let h = attrs.get_instance(Some(hp.clone())).unwrap().unwrap();
        attrs
            .edit(&h, |inst, obs| {
                inst.add_permanent(
                    Modifier::new("test:bonus", 4.0, Operation::AddValue).unwrap(),
                    obs,
                )
            })
            .unwrap();
        assert_eq!(
            attrs
                .value_of("minecraft:max_health", ValueKind::Computed)
                .unwrap(),
            6.0
        );
        assert_eq!(attrs.cached_value_of("minecraft:max_health").unwrap(), 6.0);
        assert_eq!(
            attrs.computed_value_of("minecraft:max_health").unwrap(),
            6.0
        );
        assert_eq!(attrs.value(Some(hp.clone()), ValueKind::Base).unwrap(), 2.0);
        assert_eq!(attrs.cached_value(Some(&hp)).unwrap(), 6.0);
        assert_eq!(attrs.computed_value(Some(&hp)).unwrap(), 6.0);
        assert_eq!(
            attrs
                .value_of("minecraft:armor", ValueKind::Computed)
                .unwrap(),
            2.0
        );
        assert!(
            attrs
                .value_of("minecraft:missing", ValueKind::Computed)
                .is_err()
        );
    }
    /// `clean_value_of` answers what `value_of` would, only when the read recomputes nothing; a dirty
    /// instance is left alone.
    #[test]
    fn clean_value_of_reads_only_what_a_read_leaves_unchanged() {
        let names = ["minecraft:max_health", "minecraft:armor"];
        let catalog = make_catalog(&names);
        let mut next = 10;
        let mut attrs = LiveAttributes::new(catalog, "minecraft:player", &[1, 2], || {
            next += 1;
            next
        })
        .unwrap();
        // No instance: the registered base.
        assert_eq!(attrs.clean_value_of("minecraft:armor"), Some(2.0));
        assert_eq!(attrs.clean_value_of("minecraft:missing"), None);
        let hp = attrs.key("minecraft:max_health").unwrap();
        let h = attrs.get_instance(Some(hp)).unwrap().unwrap();
        attrs
            .edit(&h, |inst, obs| {
                inst.add_permanent(
                    Modifier::new("test:bonus", 4.0, Operation::AddValue).unwrap(),
                    obs,
                )
            })
            .unwrap();
        // Dirty or not after the edit, never a stale answer.
        let before = attrs.clean_value_of("minecraft:max_health");
        assert!(before.is_none() || before == Some(6.0));
        let read = attrs
            .value_of("minecraft:max_health", ValueKind::Computed)
            .unwrap();
        assert_eq!(read, 6.0);
        assert_eq!(attrs.clean_value_of("minecraft:max_health"), Some(read));
    }
    fn player_attributes() -> LiveAttributes<impl FnMut() -> i32 + Clone> {
        let names = ["minecraft:max_health", "minecraft:movement_speed"];
        let mut next = 10;
        LiveAttributes::new(
            make_catalog(&names),
            "minecraft:player",
            &[1, 2],
            move || {
                next += 1;
                next
            },
        )
        .unwrap()
    }

    #[test]
    fn the_revision_changes_with_every_write_and_with_no_read() {
        let mut attrs = player_attributes();
        let fresh = attrs.revision();
        let key = attrs.key("minecraft:max_health").unwrap();
        // Reads leave it alone.
        let _ = attrs.value(Some(key.clone()), ValueKind::Computed).unwrap();
        let _ = attrs
            .value_of("minecraft:max_health", ValueKind::Base)
            .unwrap();
        let _ = attrs.cached_value_of("minecraft:max_health").unwrap();
        let _ = attrs.computed_value_of("minecraft:max_health").unwrap();
        let _ = attrs.instances().count();
        assert_eq!(attrs.revision(), fresh);
        // An instance made, a modifier added, a base set, an instance reset: each is a new revision.
        let handle = attrs.get_instance(Some(key.clone())).unwrap().unwrap();
        let created = attrs.revision();
        assert_ne!(created, fresh);
        attrs
            .edit(&handle, |inst, obs| {
                inst.add_permanent(
                    Modifier::new("test:bonus", 4.0, Operation::AddValue).unwrap(),
                    obs,
                )
            })
            .unwrap();
        let modified = attrs.revision();
        assert_ne!(modified, created);
        attrs
            .edit(&handle, |inst, obs| inst.set_base_value(7.0, obs))
            .unwrap();
        let based = attrs.revision();
        assert_ne!(based, modified);
        attrs.reset_base(Some(key)).unwrap();
        assert_ne!(attrs.revision(), based);
    }

    #[test]
    fn a_copy_keeps_the_revision_until_either_is_written_and_then_they_differ() {
        let mut attrs = player_attributes();
        let key = attrs.key("minecraft:movement_speed").unwrap();
        let handle = attrs.get_instance(Some(key)).unwrap().unwrap();
        let mut copy = attrs.clone();
        assert_eq!(copy.revision(), attrs.revision());
        let edit = |map: &mut LiveAttributes<_>, handle: &Handle| {
            map.edit(handle, |inst, obs| inst.set_base_value(3.0, obs))
                .unwrap()
        };
        edit(&mut copy, &handle);
        assert_ne!(copy.revision(), attrs.revision());
        // The same write to each leaves them different: a revision names a state, not a count.
        edit(&mut attrs, &handle);
        assert_ne!(copy.revision(), attrs.revision());
    }

    #[test]
    fn two_maps_never_share_a_revision() {
        assert_ne!(
            player_attributes().revision(),
            player_attributes().revision()
        );
    }
}
