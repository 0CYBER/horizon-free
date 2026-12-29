//! Opaque custom data belonging to one entity read, transfer or save.
//! Only the small subset of entities carrying this field need a snapshot.
//! UUIDs reconnect the payload to its owner if a queued edit moves a rider
//! or changes the surrounding list. A changed value cannot inherit a stale
//! payload, including one from a different incarnation of the same UUID.
use horizon_core::nbt::{SavedOrder, SavedTag, Tag};
use std::{collections::HashMap, sync::Arc};

type Uuid = [i32; 4];

#[derive(Default, Clone, Debug)]
pub struct EntityData(Option<Arc<Payloads>>);

#[derive(Default, Clone, Debug)]
struct Payloads {
    by_id: HashMap<Uuid, Arc<SavedTag>>,
    // A summon or legacy file can omit UUIDs. Ordered by tree traversal.
    unnamed: Vec<Arc<SavedTag>>,
}

pub const CUSTOM_DATA_NAME: &[u16] = &[b'd' as u16, b'a' as u16, b't' as u16, b'a' as u16];

impl EntityData {
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }
    pub fn insert(&mut self, id: Option<Uuid>, value: Arc<SavedTag>) {
        let data = Arc::make_mut(self.0.get_or_insert_with(Default::default));
        if let Some(id) = id {
            data.by_id.insert(id, value);
        } else {
            data.unnamed.push(value);
        }
    }

    pub fn extend(&mut self, other: &Self) {
        let Some(other) = &other.0 else { return };
        if let Some(this) = &mut self.0 {
            if Arc::ptr_eq(this, other) {
                return;
            }
            let this = Arc::make_mut(this);
            this.by_id
                .extend(other.by_id.iter().map(|(key, value)| (*key, value.clone())));
            this.unnamed.extend(other.unnamed.iter().cloned());
        } else {
            self.0 = Some(other.clone());
        }
    }

    /// Walk anonymous owners in tree order. Equal compounds belonging to
    /// separate actors can have different collision chains.
    pub fn matching(
        &self,
        id: Option<Uuid>,
        data: Option<&Tag>,
        cursor: &mut usize,
    ) -> Option<&Arc<SavedTag>> {
        let payloads = self.0.as_ref()?;
        let data = data?;
        match id {
            Some(id) => payloads.by_id.get(&id).filter(|tag| tag.value() == data),
            None => {
                if !matches!(data, Tag::Compound(fields) if !fields.is_empty()) {
                    return None;
                }
                // The slot belongs to this source even if its value changed.
                // Looking ahead could consume a later passenger's history.
                let value = payloads.unnamed.get(*cursor)?;
                *cursor += 1;
                (value.value() == data).then_some(value)
            }
        }
    }
    pub fn has_anonymous(&self) -> bool {
        self.0.as_ref().is_some_and(|p| !p.unnamed.is_empty())
    }

    /// Split the root from its descendants before any loader can skip a
    /// passenger or replace the root's missing UUID with a generated one.
    pub fn take_anonymous(&mut self, tree: &Tag) -> Option<SavedTag> {
        if !self.has_anonymous() || Self::id(tree).is_some() {
            return None;
        }
        self.take_loaded(None, tree.get("data")?)
    }

    /// The caller supplies the source UUID, before the loader generates one.
    /// For an anonymous owner, only the first entry of its own subtree can
    /// be its payload. Never search ahead for a value-equal passenger.
    pub fn take_loaded(&mut self, id: Option<Uuid>, data: &Tag) -> Option<SavedTag> {
        if let Some(id) = id {
            let value = self.matching(Some(id), Some(data), &mut 0)?;
            return Some((**value).clone().through_codec());
        }
        let payloads = self.0.as_mut()?;
        if payloads.unnamed.first()?.value() != data {
            return None;
        }
        let value = Arc::make_mut(payloads).unnamed.remove(0);
        Some(Arc::unwrap_or_clone(value).through_codec())
    }

    /// CompoundTag.copy rebuilds the nested maps, including those of riders.
    /// Keep a queued record or template unchanged when copying its payloads.
    pub fn copy_payloads(mut self) -> Self {
        if let Some(payloads) = &mut self.0 {
            let payloads = Arc::make_mut(payloads);
            for value in payloads.by_id.values_mut().chain(&mut payloads.unnamed) {
                *value = Arc::new(value.copied());
            }
        }
        self
    }

    pub fn capture(record: &Tag, order: &SavedOrder) -> Self {
        let mut data = Self::default();
        if !order.is_empty()
            && let Some(Tag::List(entities)) = record.get("Entities")
        {
            let entities_order = order.child(&"Entities".into());
            for (i, tree) in entities.iter().enumerate() {
                data.capture_tree(tree, entities_order.item(i));
            }
        }
        data
    }

    pub fn capture_tree(&mut self, tree: &Tag, order: &SavedOrder) {
        if order.is_empty() {
            return;
        }
        self.capture_owner(tree, order);
        if let Some(Tag::List(riders)) = tree.get("Passengers") {
            let list = order.child(&"Passengers".into());
            for (i, rider) in riders.iter().enumerate() {
                self.capture_tree(rider, list.item(i));
            }
        }
    }

    /// Capture one owner when the caller filters its passenger list.
    pub fn capture_owner(&mut self, tree: &Tag, order: &SavedOrder) {
        if order.is_empty() {
            return;
        }
        if let Some(value @ Tag::Compound(fields)) = tree.get("data")
            && !fields.is_empty()
        {
            let child = order.child(&"data".into());
            // A repeated saved UUID cannot take over the first resident's
            // payload, even when both compounds compare equal.
            let id = Self::id(tree);
            if !child.is_empty()
                && !id.is_some_and(|id| {
                    self.0
                        .as_ref()
                        .is_some_and(|values| values.by_id.contains_key(&id))
                })
            {
                self.insert(id, Arc::new(child.capture(value)));
            }
        }
    }

    fn id(tree: &Tag) -> Option<Uuid> {
        match tree.get("UUID")? {
            Tag::IntArray(id) => id.as_slice().try_into().ok(),
            Tag::String(id) => crate::uuid::uuid_from_text(&id.to_string_lossy()),
            _ => None,
        }
    }

    /// Removing a vehicle can move its anonymous riders past other trees.
    /// Run the same UUID filter on a parallel tree of source indices. Only
    /// that tree contains indices, never the entities admitted or written.
    pub fn reorder_anonymous<const N: usize>(
        &mut self,
        sources: [&[Tag]; N],
        filter: impl FnOnce([Vec<Tag>; N]) -> Vec<Tag>,
    ) {
        if !self.has_anonymous() {
            return;
        }
        fn index(tree: &Tag, next: &mut i64) -> Tag {
            let mut fields = horizon_core::nbt::Compound::new();
            if let Some(uuid) = EntityData::id(tree) {
                fields.insert("UUID".into(), Tag::IntArray(uuid.to_vec()));
            } else if matches!(tree.get("data"), Some(Tag::Compound(values)) if !values.is_empty())
            {
                fields.insert("data".into(), Tag::Long(*next));
                *next += 1;
            }
            if let Some(Tag::List(riders)) = tree.get("Passengers") {
                fields.insert(
                    "Passengers".into(),
                    Tag::List(riders.iter().map(|r| index(r, next)).collect()),
                );
            }
            Tag::Compound(fields)
        }
        fn collect(trees: &[Tag], old: &[Arc<SavedTag>], result: &mut Vec<Arc<SavedTag>>) {
            for tree in trees {
                if let Some(Tag::Long(slot)) = tree.get("data")
                    && let Some(data) = old.get(*slot as usize)
                {
                    result.push(data.clone());
                }
                if let Some(Tag::List(riders)) = tree.get("Passengers") {
                    collect(riders, old, result);
                }
            }
        }
        let mut next = 0;
        let result =
            filter(sources.map(|trees| trees.iter().map(|t| index(t, &mut next)).collect()));
        let payloads = Arc::make_mut(self.0.as_mut().unwrap());
        let old = std::mem::take(&mut payloads.unnamed);
        collect(&result, &old, &mut payloads.unnamed);
    }

    /// The common UUID-only case can share the chunk's immutable snapshot.
    /// Split anonymous inputs before loaders allocate new UUIDs for them.
    pub fn for_pending(&self, tree: &Tag, cursor: &mut usize) -> Self {
        if !self.has_anonymous() {
            return self.clone();
        }
        let mut data = Self::default();
        data.retain_from(self, std::slice::from_ref(tree), cursor);
        data
    }

    /// Keep a queued snapshot local to its chunk and release unrelated owners.
    pub fn subset(&self, trees: &[Tag]) -> Self {
        let mut data = Self::default();
        if !self.is_empty() {
            data.retain_from(self, trees, &mut 0);
        }
        data
    }

    fn retain_from(&mut self, all: &Self, trees: &[Tag], cursor: &mut usize) {
        for tree in trees {
            let id = Self::id(tree);
            if let Some(payload) = all.matching(id, tree.get("data"), cursor) {
                self.insert(id, payload.clone());
            }
            if let Some(Tag::List(riders)) = tree.get("Passengers") {
                self.retain_from(all, riders, cursor);
            }
        }
    }
}
