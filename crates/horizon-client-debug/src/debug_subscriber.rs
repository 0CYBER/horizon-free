//! `ClientDebugSubscriber`: the remote debug subscriptions' values, kept
//! per subscription as block, chunk and entity maps plus an event list
//! (`ClientDebugSubscriber$ValueMaps`), each entry wrapped with the game
//! time it expires at (`ValueWrapper`).
//!
//! Vanilla keys entity values by the entity's UUID; the packet carries
//! the entity's networking id and the caller has already resolved it to a
//! present entity, so here they are keyed by that id. Values stay as the
//! encoded bytes they arrived in (see `horizon_protocol::packets::play::debug`):
//! no Horizon debug renderer consumes a typed remote value yet — the
//! renderers compute from the local level — so this state is the surface a
//! future renderer reads, exactly as vanilla's `DebugValueAccess` reads
//! these maps. Remote tick-time samples do not pass through here; they go
//! to `DebugScreenOverlay.logRemoteSample`, i.e. `DebugCharts::log_remote_sample`.
use horizon_protocol::packets::play::{
    DebugEvent, DebugSubscriptionRequest, DebugUpdate, debug_subscription,
};
use std::collections::HashMap;

/// `ClientDebugSubscriber$ValueWrapper`: a value and the game time at
/// which it expires (`-1`, `NO_EXPIRY`, never expires).
#[derive(Clone, Debug, PartialEq)]
pub struct ValueWrapper {
    value: Vec<u8>,
    expires_after: i64,
}
impl ValueWrapper {
    /// `hasExpired(gameTime)`.
    pub fn has_expired(&self, game_time: i64) -> bool {
        self.expires_after != -1 && game_time >= self.expires_after
    }
    /// The value's encoded bytes.
    pub fn value(&self) -> &[u8] {
        &self.value
    }
}

/// `ClientDebugSubscriber$ValueMaps` for one subscription.
#[derive(Clone, Debug, Default, PartialEq)]
struct ValueMaps {
    chunk_values: HashMap<[i32; 2], ValueWrapper>,
    block_values: HashMap<[i32; 3], ValueWrapper>,
    entity_values: HashMap<i32, ValueWrapper>,
    events: Vec<ValueWrapper>,
}
impl ValueMaps {
    /// `purgeExpired(gameTime)` for one map.
    fn purge(map: &mut HashMap<impl std::hash::Hash + Eq, ValueWrapper>, game_time: i64) {
        map.retain(|_, wrapper| !wrapper.has_expired(game_time));
    }
    fn purge_expired(&mut self, game_time: i64) {
        Self::purge(&mut self.chunk_values, game_time);
        Self::purge(&mut self.block_values, game_time);
        Self::purge(&mut self.entity_values, game_time);
        self.events.retain(|w| !w.has_expired(game_time));
    }
    /// `dropChunkAndBlocks(chunkPos)`.
    fn drop_chunk_and_blocks(&mut self, chunk: [i32; 2]) {
        self.chunk_values.remove(&chunk);
        self.block_values
            .retain(|pos, _| [pos[0].div_euclid(16), pos[2].div_euclid(16)] != chunk);
    }
}

/// The remote debug subscriber (`ClientPacketListener.debugSubscriber`).
#[derive(Clone, Debug, Default)]
pub struct DebugSubscriber {
    /// `remoteSubscriptions`: the set last sent to the server.
    remote_subscriptions: Vec<i32>,
    /// `valuesBySubscription`, by subscription registry id.
    values: HashMap<i32, ValueMaps>,
}
impl DebugSubscriber {
    pub fn new() -> Self {
        Self::default()
    }

    /// `requestedSubscriptions` as far as the overlay drives it today: the
    /// tick-time subscription while the fps charts show. Vanilla also asks
    /// for the value subscriptions behind its `DEBUG_*` flags; Horizon's
    /// renderers behind those flags compute locally and send no request.
    pub fn requested_subscriptions(show_fps_charts: bool) -> Vec<i32> {
        if show_fps_charts {
            vec![debug_subscription::DEDICATED_SERVER_TICK_TIME]
        } else {
            Vec::new()
        }
    }

    /// The subscriptions currently requested from the server.
    pub fn remote_subscriptions(&self) -> &[i32] {
        &self.remote_subscriptions
    }

    /// `tick(gameTime)`: when the requested set changed, retain the maps of
    /// the subscriptions still asked for, open empty maps for the new ones
    /// and return the request to send (`onSubscriptionsChanged`); then
    /// purge expired values under the subscriptions that expire.
    pub fn tick(&mut self, game_time: i64, requested: &[i32]) -> Option<DebugSubscriptionRequest> {
        let requested: Vec<i32> = requested.to_vec();
        let changed = requested != self.remote_subscriptions;
        if changed {
            self.values.retain(|sub, _| requested.contains(sub));
            for sub in &requested {
                self.values.entry(*sub).or_default();
            }
            self.remote_subscriptions = requested;
        }
        for (sub, maps) in &mut self.values {
            if debug_subscription::expire_after_ticks(*sub) != 0 {
                maps.purge_expired(game_time);
            }
        }
        changed.then(|| DebugSubscriptionRequest {
            subscriptions: self.remote_subscriptions.clone(),
        })
    }

    /// `clear()`: a fresh connection (`ClientPacketListener` construction
    /// leaves `remoteSubscriptions` empty and no values).
    pub fn clear(&mut self) {
        self.remote_subscriptions = Vec::new();
        self.drop_level();
    }

    /// `dropLevel()`: forget every level's values, reopening the maps of
    /// the subscriptions still requested.
    pub fn drop_level(&mut self) {
        let requested: Vec<i32> = self.remote_subscriptions.clone();
        self.values.clear();
        self.initialize(&requested);
    }

    fn initialize(&mut self, subscriptions: &[i32]) {
        for sub in subscriptions {
            self.values.entry(*sub).or_default();
        }
    }

    /// `dropChunk(chunkPos)`.
    pub fn drop_chunk(&mut self, chunk: [i32; 2]) {
        for maps in self.values.values_mut() {
            maps.drop_chunk_and_blocks(chunk);
        }
    }

    /// `ValueMap.removeKey` for an entity that left the level.
    pub fn drop_entity(&mut self, entity_id: i32) {
        for maps in self.values.values_mut() {
            maps.entity_values.remove(&entity_id);
        }
    }

    fn wrapper(game_time: i64, subscription: i32, value: Vec<u8>) -> ValueWrapper {
        ValueWrapper {
            value,
            expires_after: game_time.saturating_add(i64::from(
                debug_subscription::expire_after_ticks(subscription),
            )),
        }
    }

    /// `updateMap` into one of a subscription's maps: a present value is
    /// stored under the key, an empty update removes it. A subscription
    /// with no maps (not currently requested) drops the update, as vanilla's
    /// `getValueMap` returning null does.
    fn apply<K: std::hash::Hash + Eq + Clone>(
        maps: &mut HashMap<K, ValueWrapper>,
        game_time: i64,
        key: K,
        update: &DebugUpdate,
    ) {
        match &update.value {
            Some(value) => {
                maps.insert(
                    key,
                    Self::wrapper(game_time, update.subscription, value.clone()),
                );
            }
            None => {
                maps.remove(&key);
            }
        }
    }

    /// `updateChunk(gameTime, chunkPos, update)`.
    pub fn update_chunk(&mut self, game_time: i64, pos: [i32; 2], update: &DebugUpdate) {
        if let Some(maps) = self.values.get_mut(&update.subscription) {
            Self::apply(&mut maps.chunk_values, game_time, pos, update);
        }
    }

    /// `updateBlock(gameTime, blockPos, update)`.
    pub fn update_block(&mut self, game_time: i64, pos: [i32; 3], update: &DebugUpdate) {
        if let Some(maps) = self.values.get_mut(&update.subscription) {
            Self::apply(&mut maps.block_values, game_time, pos, update);
        }
    }

    /// `updateEntity(gameTime, entity, update)`, keyed by the networking id
    /// the caller resolved the entity by.
    pub fn update_entity(&mut self, game_time: i64, entity_id: i32, update: &DebugUpdate) {
        if let Some(maps) = self.values.get_mut(&update.subscription) {
            Self::apply(&mut maps.entity_values, game_time, entity_id, update);
        }
    }

    /// `pushEvent(gameTime, event)`.
    pub fn push_event(&mut self, game_time: i64, event: &DebugEvent) {
        if let Some(maps) = self.values.get_mut(&event.subscription) {
            maps.events.push(Self::wrapper(
                game_time,
                event.subscription,
                event.value.clone(),
            ));
        }
    }

    /// The stored value bytes for a block (`DebugValueAccess`'s block map).
    pub fn block_value(&self, subscription: i32, pos: [i32; 3]) -> Option<&[u8]> {
        self.values
            .get(&subscription)
            .and_then(|m| m.block_values.get(&pos))
            .map(|w| w.value())
    }

    /// The stored value bytes for a chunk.
    pub fn chunk_value(&self, subscription: i32, pos: [i32; 2]) -> Option<&[u8]> {
        self.values
            .get(&subscription)
            .and_then(|m| m.chunk_values.get(&pos))
            .map(|w| w.value())
    }

    /// The stored value bytes for an entity.
    pub fn entity_value(&self, subscription: i32, entity_id: i32) -> Option<&[u8]> {
        self.values
            .get(&subscription)
            .and_then(|m| m.entity_values.get(&entity_id))
            .map(|w| w.value())
    }

    /// A subscription's events, oldest first.
    pub fn events(&self, subscription: i32) -> &[ValueWrapper] {
        self.values.get(&subscription).map_or(&[], |m| &m.events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_protocol::packets::play::debug_subscription::*;

    fn update(subscription: i32, value: Option<u8>) -> DebugUpdate {
        DebugUpdate {
            subscription,
            value: value.map(|v| vec![v]),
        }
    }

    #[test]
    fn tick_sends_the_request_only_when_the_requested_set_changes() {
        let mut subscriber = DebugSubscriber::new();
        assert!(DebugSubscriber::requested_subscriptions(false).is_empty());
        assert_eq!(
            DebugSubscriber::requested_subscriptions(true),
            [DEDICATED_SERVER_TICK_TIME]
        );
        // Empty -> {tick_time} is a change, and the request goes out.
        let shown = DebugSubscriber::requested_subscriptions(true);
        let request = subscriber
            .tick(0, &shown)
            .expect("a change sends a request");
        assert_eq!(request.subscriptions, [DEDICATED_SERVER_TICK_TIME]);
        assert_eq!(
            subscriber.remote_subscriptions(),
            [DEDICATED_SERVER_TICK_TIME]
        );
        // Unchanged: no request.
        assert!(subscriber.tick(1, &shown).is_none());
        // Hidden again: back to the empty set, with a request.
        let request = subscriber
            .tick(2, &DebugSubscriber::requested_subscriptions(false))
            .expect("a change sends a request");
        assert!(request.subscriptions.is_empty());
        assert!(subscriber.values.is_empty());
    }

    #[test]
    fn block_chunk_and_entity_updates_store_clear_and_ignore_unrequested() {
        let mut subscriber = DebugSubscriber::new();
        subscriber.tick(10, &[DEDICATED_SERVER_TICK_TIME]);
        // POIS was not requested: its updates land nowhere, as vanilla's
        // null ValueMaps drop them.
        subscriber.update_block(10, [1, 2, 3], &update(POIS, Some(7)));
        assert_eq!(subscriber.block_value(POIS, [1, 2, 3]), None);

        subscriber.tick(10, &[POIS, STRUCTURES, ENTITY_PATHS]);
        subscriber.update_block(10, [1, 2, 3], &update(POIS, Some(7)));
        assert_eq!(subscriber.block_value(POIS, [1, 2, 3]), Some(&[7][..]));
        subscriber.update_chunk(10, [0, 0], &update(STRUCTURES, Some(8)));
        assert_eq!(subscriber.chunk_value(STRUCTURES, [0, 0]), Some(&[8][..]));
        subscriber.update_entity(11, 42, &update(ENTITY_PATHS, Some(9)));
        assert_eq!(subscriber.entity_value(ENTITY_PATHS, 42), Some(&[9][..]));

        // An empty update removes its key; dropping an entity or a chunk
        // removes only its own entries (and a chunk's blocks').
        subscriber.update_block(12, [1, 2, 3], &update(POIS, None));
        assert_eq!(subscriber.block_value(POIS, [1, 2, 3]), None);
        subscriber.drop_entity(42);
        assert_eq!(subscriber.entity_value(ENTITY_PATHS, 42), None);
        subscriber.update_block(12, [17, 64, 3], &update(POIS, Some(4)));
        assert_eq!(subscriber.block_value(POIS, [17, 64, 3]), Some(&[4][..]));
        subscriber.drop_chunk([1, 0]);
        assert_eq!(subscriber.chunk_value(STRUCTURES, [0, 0]), Some(&[8][..]));
        assert_eq!(subscriber.block_value(POIS, [17, 64, 3]), None);
    }

    #[test]
    fn values_expire_with_their_subscription_but_plain_values_do_not() {
        let mut subscriber = DebugSubscriber::new();
        subscriber.tick(100, &[GAME_EVENTS, NEIGHBOR_UPDATES, POIS]);
        // GAME_EVENTS expires after 60 ticks; NEIGHBOR_UPDATES after 200.
        subscriber.push_event(
            100,
            &DebugEvent {
                subscription: GAME_EVENTS,
                value: vec![1],
            },
        );
        subscriber.update_block(100, [0, 64, 0], &update(NEIGHBOR_UPDATES, Some(2)));
        subscriber.update_block(100, [1, 64, 0], &update(POIS, Some(3)));
        assert_eq!(subscriber.events(GAME_EVENTS).len(), 1);

        // At tick 160 the game-event (100 + 60) has expired; the neighbor
        // update (100 + 200) has not.
        subscriber.tick(160, &[GAME_EVENTS, NEIGHBOR_UPDATES, POIS]);
        assert!(subscriber.events(GAME_EVENTS).is_empty());
        assert_eq!(
            subscriber.block_value(NEIGHBOR_UPDATES, [0, 64, 0]),
            Some(&[2][..])
        );
        // POIS never expires: still there long after, while the neighbor
        // update is gone once its 200 ticks pass.
        subscriber.tick(1_000_000, &[GAME_EVENTS, NEIGHBOR_UPDATES, POIS]);
        assert_eq!(subscriber.block_value(POIS, [1, 64, 0]), Some(&[3][..]));
        assert_eq!(subscriber.block_value(NEIGHBOR_UPDATES, [0, 64, 0]), None);
    }

    #[test]
    fn drop_level_keeps_the_request_but_forgets_every_value() {
        let mut subscriber = DebugSubscriber::new();
        subscriber.tick(0, &[DEDICATED_SERVER_TICK_TIME, POIS]);
        subscriber.update_block(0, [0, 0, 0], &update(POIS, Some(1)));
        subscriber.drop_level();
        assert_eq!(subscriber.block_value(POIS, [0, 0, 0]), None);
        assert_eq!(
            subscriber.remote_subscriptions(),
            [DEDICATED_SERVER_TICK_TIME, POIS]
        );
        subscriber.clear();
        assert!(subscriber.remote_subscriptions().is_empty());
        assert!(subscriber.values.is_empty());
    }
}
