//! Reuse the stack already in last tick's item metadata. Only the inputs are kept
//! separately, in drop order, so a hit moves the converted components without a clone.
use super::{EntityState, Stack, States, Value, serializer};
use crate::items::ItemStack;
use crate::lan::{data::SyncData, hub::Hub};
use horizon_items::item_data::StackData;
use horizon_protocol::item::component;
use std::sync::{Arc, Weak};

/// At most 2 MiB of keys on 64-bit targets, independent of entity IDs.
const LIMIT: usize = 65_536;

struct Source {
    item: Weak<str>,
    extra: Option<Weak<StackData>>,
    count: u32,
    damage: u32,
}

impl Source {
    fn new(s: &ItemStack) -> Self {
        Self {
            item: Arc::downgrade(&s.item),
            extra: s.extra.as_ref().map(Arc::downgrade),
            count: s.count,
            damage: s.damage,
        }
    }

    fn matches(&self, s: &ItemStack) -> bool {
        // Weak keeps an address from being recycled. Arc::make_mut detaches on
        // any write, including changes (e.g. enchantment order) that == ignores.
        self.count == s.count
            && self.damage == s.damage
            && std::ptr::eq(self.item.as_ptr(), Arc::as_ptr(&s.item))
            && self.extra.as_ref().map(Weak::as_ptr) == s.extra.as_ref().map(Arc::as_ptr)
    }
}

#[derive(Default)]
pub(super) struct Sources {
    sync: Weak<SyncData>,
    blocks: Option<usize>,
    first: usize,
    limit: usize,
    seen: usize,
    keys: Vec<Option<Source>>,
}

impl Sources {
    pub(super) fn next_tick(&mut self) {
        self.keys.truncate(self.seen);
        self.seen = 0;
    }

    pub(super) fn forget_exported(&mut self) {
        if self.seen != 0 {
            self.keys.fill_with(|| None);
        }
    }
}

impl States {
    /// Enable reuse for the next full tracking pass. Release weak references
    /// to vanished drops before rebuilding the states.
    pub fn reuse_drop_stacks(&mut self, count: usize) {
        if count == 0 {
            self.drops = Sources::default();
        } else {
            self.drops.limit = count.min(LIMIT);
            self.drops.keys.truncate(self.drops.limit);
        }
    }

    /// Add a dropped item. Append its returned stack unchanged as the last
    /// metadata entry (slot 8). A bare state has no source or item metadata.
    pub fn add_drop(
        &mut self,
        id: i32,
        uuid: u128,
        source: Option<&ItemStack>,
        hub: &mut Hub,
    ) -> (&mut EntityState, Option<Stack>) {
        let drops = &mut self.drops;
        if drops.seen >= drops.limit {
            let stack = source.and_then(|s| hub.stack(&Some(s.clone())));
            return (self.add(id, uuid, "minecraft:item"), stack);
        }
        // A key refers to this exact slot of the previous list. Restart on a
        // shifted section, an interleaved non-item, or a different registry.
        if drops.first + drops.seen != self.len
            || drops.sync.as_ptr() != Arc::as_ptr(&hub.sync)
            || drops.blocks != hub.encoder.blocks.as_ref().map(|r| r.installation_id())
        {
            drops.keys.clear();
            drops.first = self.len;
            drops.seen = 0;
            drops.sync = Arc::downgrade(&hub.sync);
            drops.blocks = hub.encoder.blocks.as_ref().map(|r| r.installation_id());
        }
        let index = drops.seen;
        drops.seen += 1;
        if index >= drops.keys.len() {
            drops.keys.resize_with(index + 1, || None);
        }
        let key = &mut drops.keys[index];
        let stack = if let Some(s) = source
            && key.as_ref().is_some_and(|old| old.matches(s))
            && let Some(old) = self.list.get_mut(self.len)
            && old.id == id
            && let Some((8, serializer::ITEM_STACK, Value::Item(item))) = old.meta.last_mut()
            && let Some(item) = item.take()
        {
            Some(item)
        } else {
            let stack = source.and_then(|s| hub.stack(&Some(s.clone())));
            // Hub::stack resolves player heads against the current guests.
            *key = match &stack {
                Some(s) if s.component(component::PROFILE).is_none() => source.map(Source::new),
                _ => None,
            };
            stack
        };
        (self.add(id, uuid, "minecraft:item"), stack)
    }
}
