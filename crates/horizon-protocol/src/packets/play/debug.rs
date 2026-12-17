//! The remote debug packets: `ServerboundDebugSubscriptionRequestPacket`,
//! `ClientboundDebugSamplePacket`, `ClientboundDebugEventPacket` and the
//! block/chunk/entity value packets.
//!
//! A `DebugSubscription`'s `Event`/`Update` codec is a dispatch on the
//! subscription's entry in the `minecraft:debug_subscription` registry
//! (`ByteBufCodecs.registry(Registries.DEBUG_SUBSCRIPTION)`): a VarInt
//! registry id, then the value codec registered for that subscription (for
//! an `Update`, that codec optional-wrapped). The registry order below is
//! `DebugSubscriptions`' static registration order, which fixes the ids.
//!
//! The value types themselves (`DebugBeeInfo`, `DebugBrainDump`, …) are not
//! decoded into Rust structs: no Horizon surface consumes a typed remote
//! debug value yet (the debug renderers compute from the local level), so
//! the value travels as its exact encoded bytes, which are always the last
//! field of these packets. The bytes round-trip losslessly whatever a
//! vanilla or modded server sends, and the subscription id stays typed so
//! the client subscriber and the server registry can key on it.
use crate::{
    Result,
    buf::{ChunkPos, Codec, Longs, Pos, Reader, Writer},
};

/// `DebugSubscriptions`, by registry id (`BuiltInRegistries.DEBUG_SUBSCRIPTION`).
pub mod debug_subscription {
    /// `dedicated_server_tick_time`: registered with no value codec; the
    /// subscription the tick-time `ClientboundDebugSamplePacket`s ride on.
    pub const DEDICATED_SERVER_TICK_TIME: i32 = 0;
    pub const BEES: i32 = 1;
    pub const BRAINS: i32 = 2;
    pub const BREEZES: i32 = 3;
    pub const GOAL_SELECTORS: i32 = 4;
    pub const ENTITY_PATHS: i32 = 5;
    /// Expires 100 ticks after it arrives.
    pub const ENTITY_BLOCK_INTERSECTIONS: i32 = 6;
    pub const BEE_HIVES: i32 = 7;
    pub const POIS: i32 = 8;
    /// Expires 200 ticks after it arrives.
    pub const REDSTONE_WIRE_ORIENTATIONS: i32 = 9;
    pub const VILLAGE_SECTIONS: i32 = 10;
    pub const RAIDS: i32 = 11;
    pub const STRUCTURES: i32 = 12;
    pub const GAME_EVENT_LISTENERS: i32 = 13;
    /// Expires 200 ticks after it arrives.
    pub const NEIGHBOR_UPDATES: i32 = 14;
    /// Expires 60 ticks after it arrives.
    pub const GAME_EVENTS: i32 = 15;

    /// `DebugSubscription.expireAfterTicks` for a registry id (0: never).
    pub fn expire_after_ticks(subscription: i32) -> i32 {
        match subscription {
            ENTITY_BLOCK_INTERSECTIONS => 100,
            REDSTONE_WIRE_ORIENTATIONS | NEIGHBOR_UPDATES => 200,
            GAME_EVENTS => 60,
            _ => 0,
        }
    }

    /// The registry name of a subscription id.
    pub fn name(subscription: i32) -> Option<&'static str> {
        Some(match subscription {
            DEDICATED_SERVER_TICK_TIME => "dedicated_server_tick_time",
            BEES => "bees",
            BRAINS => "brains",
            BREEZES => "breezes",
            GOAL_SELECTORS => "goal_selectors",
            ENTITY_PATHS => "entity_paths",
            ENTITY_BLOCK_INTERSECTIONS => "entity_block_intersections",
            BEE_HIVES => "bee_hives",
            POIS => "pois",
            REDSTONE_WIRE_ORIENTATIONS => "redstone_wire_orientations",
            VILLAGE_SECTIONS => "village_sections",
            RAIDS => "raids",
            STRUCTURES => "structures",
            GAME_EVENT_LISTENERS => "game_event_listeners",
            NEIGHBOR_UPDATES => "neighbor_updates",
            GAME_EVENTS => "game_events",
            _ => return None,
        })
    }
}

/// `RemoteDebugSampleType`, by ordinal (`readEnum`/`writeEnum`).
pub mod remote_debug_sample_type {
    /// `TICK_TIME`: the dedicated server's tick-time samples, on the
    /// `dedicated_server_tick_time` subscription.
    pub const TICK_TIME: i32 = 0;
}

/// `ClientboundDebugSamplePacket`: a `long[]` sample and its type.
/// `RemoteSampleLogger.useSample` sends one per logged sample to every
/// subscriber of that type's subscription.
#[derive(Clone, Debug, PartialEq)]
pub struct DebugSample {
    pub sample: Vec<i64>,
    /// `remote_debug_sample_type`.
    pub kind: i32,
}
impl Codec<DebugSample> for DebugSample {
    fn read(r: &mut Reader) -> Result<DebugSample> {
        Ok(DebugSample {
            sample: Longs::read(r)?,
            kind: r.varint()?,
        })
    }
    fn write(v: &DebugSample, w: &mut Writer) {
        Longs::write(&v.sample, w);
        w.varint(v.kind);
    }
}

/// `DebugSubscription$Event`: a registry id and the encoded value.
#[derive(Clone, Debug, PartialEq)]
pub struct DebugEvent {
    pub subscription: i32,
    /// The value's encoded bytes (the packet's trailing field).
    pub value: Vec<u8>,
}
/// A value's subscription id. `dedicated_server_tick_time` is registered
/// with a null value codec (`registerSimple`), so `Event`/`Update`'s
/// dispatch (`streamCodec`'s `requireNonNull(valueStreamCodec)`) fails the
/// decode for it; an event or update naming it is refused the same way.
fn value_subscription(r: &mut Reader) -> Result<i32> {
    let subscription = r.varint()?;
    if subscription == debug_subscription::DEDICATED_SERVER_TICK_TIME {
        return Err(crate::Error::new(
            "minecraft:dedicated_server_tick_time has no value codec",
        ));
    }
    Ok(subscription)
}

impl Codec<DebugEvent> for DebugEvent {
    fn read(r: &mut Reader) -> Result<DebugEvent> {
        let subscription = value_subscription(r)?;
        let value = r.rest().to_vec();
        r.charge(value.len())?;
        Ok(DebugEvent {
            subscription,
            value,
        })
    }
    fn write(v: &DebugEvent, w: &mut Writer) {
        w.varint(v.subscription);
        w.bytes(&v.value);
    }
}

/// `DebugSubscription$Update`: a registry id and the value, if present
/// (an absent value clears the key client-side).
#[derive(Clone, Debug, PartialEq)]
pub struct DebugUpdate {
    pub subscription: i32,
    /// The value's encoded bytes, or none for an empty update.
    pub value: Option<Vec<u8>>,
}
impl Codec<DebugUpdate> for DebugUpdate {
    fn read(r: &mut Reader) -> Result<DebugUpdate> {
        let subscription = value_subscription(r)?;
        let value = if r.bool()? {
            let value = r.rest().to_vec();
            r.charge(value.len())?;
            Some(value)
        } else {
            None
        };
        Ok(DebugUpdate {
            subscription,
            value,
        })
    }
    fn write(v: &DebugUpdate, w: &mut Writer) {
        w.varint(v.subscription);
        w.bool(v.value.is_some());
        if let Some(value) = &v.value {
            w.bytes(value);
        }
    }
}

/// `ClientboundDebugEventPacket`.
#[derive(Clone, Debug, PartialEq)]
pub struct DebugEventPacket {
    pub event: DebugEvent,
}
impl Codec<DebugEventPacket> for DebugEventPacket {
    fn read(r: &mut Reader) -> Result<DebugEventPacket> {
        Ok(DebugEventPacket {
            event: DebugEvent::read(r)?,
        })
    }
    fn write(v: &DebugEventPacket, w: &mut Writer) {
        DebugEvent::write(&v.event, w);
    }
}

/// `ClientboundDebugBlockValuePacket`.
#[derive(Clone, Debug, PartialEq)]
pub struct DebugBlockValue {
    pub pos: [i32; 3],
    pub update: DebugUpdate,
}
impl Codec<DebugBlockValue> for DebugBlockValue {
    fn read(r: &mut Reader) -> Result<DebugBlockValue> {
        Ok(DebugBlockValue {
            pos: Pos::read(r)?,
            update: DebugUpdate::read(r)?,
        })
    }
    fn write(v: &DebugBlockValue, w: &mut Writer) {
        Pos::write(&v.pos, w);
        DebugUpdate::write(&v.update, w);
    }
}

/// `ClientboundDebugChunkValuePacket`.
#[derive(Clone, Debug, PartialEq)]
pub struct DebugChunkValue {
    pub pos: [i32; 2],
    pub update: DebugUpdate,
}
impl Codec<DebugChunkValue> for DebugChunkValue {
    fn read(r: &mut Reader) -> Result<DebugChunkValue> {
        Ok(DebugChunkValue {
            pos: ChunkPos::read(r)?,
            update: DebugUpdate::read(r)?,
        })
    }
    fn write(v: &DebugChunkValue, w: &mut Writer) {
        ChunkPos::write(&v.pos, w);
        DebugUpdate::write(&v.update, w);
    }
}

/// `ClientboundDebugEntityValuePacket`: the entity's networking id.
#[derive(Clone, Debug, PartialEq)]
pub struct DebugEntityValue {
    pub entity_id: i32,
    pub update: DebugUpdate,
}
impl Codec<DebugEntityValue> for DebugEntityValue {
    fn read(r: &mut Reader) -> Result<DebugEntityValue> {
        Ok(DebugEntityValue {
            entity_id: r.varint()?,
            update: DebugUpdate::read(r)?,
        })
    }
    fn write(v: &DebugEntityValue, w: &mut Writer) {
        w.varint(v.entity_id);
        DebugUpdate::write(&v.update, w);
    }
}

/// `ServerboundDebugSubscriptionRequestPacket`: the client's requested
/// subscription set (`ByteBufCodecs.collection(…, 32)` of registry ids).
/// It replaces the previous set wholesale (`ServerPlayer.requestDebugSubscriptions`).
#[derive(Clone, Debug, PartialEq)]
pub struct DebugSubscriptionRequest {
    pub subscriptions: Vec<i32>,
}
impl Codec<DebugSubscriptionRequest> for DebugSubscriptionRequest {
    fn read(r: &mut Reader) -> Result<DebugSubscriptionRequest> {
        Ok(DebugSubscriptionRequest {
            subscriptions: r.collect(32, |r| r.varint())?,
        })
    }
    fn write(v: &DebugSubscriptionRequest, w: &mut Writer) {
        w.varint(v.subscriptions.len() as i32);
        for subscription in &v.subscriptions {
            w.varint(*subscription);
        }
    }
    fn validate(v: &DebugSubscriptionRequest) -> Result<()> {
        if v.subscriptions.len() > 32 {
            return Err(crate::Error::new(
                "debug subscription request is more than 32 elements",
            ));
        }
        Ok(())
    }
}

// Generated retained-allocation traversals; regenerate with protocol-retained-gen.
impl crate::retained::OwnedHeap for DebugSample {
    fn owned_heap_bytes(&self) -> usize {
        let Self { sample, kind } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(sample))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(kind))
    }
}
impl crate::retained::OwnedHeap for DebugEvent {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            subscription,
            value,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(subscription))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(value))
    }
}
impl crate::retained::OwnedHeap for DebugUpdate {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            subscription,
            value,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(subscription))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(value))
    }
}
impl crate::retained::OwnedHeap for DebugEventPacket {
    fn owned_heap_bytes(&self) -> usize {
        let Self { event } = self;
        0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(event))
    }
}
impl crate::retained::OwnedHeap for DebugBlockValue {
    fn owned_heap_bytes(&self) -> usize {
        let Self { pos, update } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pos))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(update))
    }
}
impl crate::retained::OwnedHeap for DebugChunkValue {
    fn owned_heap_bytes(&self) -> usize {
        let Self { pos, update } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pos))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(update))
    }
}
impl crate::retained::OwnedHeap for DebugEntityValue {
    fn owned_heap_bytes(&self) -> usize {
        let Self { entity_id, update } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(entity_id))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(update))
    }
}
impl crate::retained::OwnedHeap for DebugSubscriptionRequest {
    fn owned_heap_bytes(&self) -> usize {
        let Self { subscriptions } = self;
        0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(subscriptions))
    }
}
// End generated retained traversals.
