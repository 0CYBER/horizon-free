//! Unchanged chunks, client side (`horizon_protocol::chunk_ref`, arismoko/horizon#26733): the
//! answer to a Horizon server's `horizon:chunk_cache` query in configuration, the chunks kept as
//! they arrive, and each reference turned back into the chunk packet it stands for before the
//! game sees it. All of it on the connection's read thread.

use std::{
    cell::RefCell,
    ops::Range,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

use horizon_protocol::{
    chunk_ref::{self, Message},
    ids::play::clientbound as ids,
    packets::{configuration as cfg, play},
};

use crate::chunk_store::{self, Entry, Store};

#[derive(Default)]
struct State {
    address: String,
    /// The store of the world the server named.
    store: Option<Store>,
    dimension: String,
    /// The last `Store` message: what the next chunk packet of its column is kept as.
    tag: Option<(chunk_ref::Chunk, Range<usize>)>,
}

/// References taken for their chunk since the process started, and those that could not be.
pub static REFERENCED: AtomicU64 = AtomicU64::new(0);
pub static MISSED: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// This thread reads the connection to `address`.
pub fn connect(address: &str) {
    STATE.set(State {
        address: address.to_owned(),
        ..State::default()
    });
}

/// A configuration starts: the server it is of may be another behind the same proxy, which must
/// not write to the last one's store. Nothing is kept or held until it asks.
pub fn close() {
    STATE.with_borrow_mut(|s| {
        s.store = None;
        s.tag = None;
    });
}

/// Whether `payload` is the server's query.
pub fn asked(payload: &cfg::CustomPayload) -> bool {
    payload.channel == chunk_ref::CHANNEL
}

/// The answer to the query `data`, none for a revision this client doesn't know or without a game
/// folder.
pub fn answer(data: &[u8]) -> Result<Option<cfg::Serverbound>, String> {
    let world = chunk_ref::read_query(data).map_err(|e| e.to_string())?;
    Ok(world.zip(chunk_store::root()).map(|(world, root)| {
        STATE.with_borrow_mut(|s| {
            let store = Store::open(root, &s.address, world, chunk_store::CAP);
            let held = store.held(chunk_ref::MAX_HELD);
            s.store = Some(store);
            cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: chunk_ref::CHANNEL.into(),
                data: chunk_ref::answer(&held),
            })
        })
    }))
}

/// What becomes of a play packet.
pub enum Ingress {
    /// The game gets it as it came.
    Pass,
    /// The game gets this chunk packet, payload and all, in its place.
    Chunk(Vec<u8>, Box<play::Clientbound>),
    /// The chunk a reference named is not held: the server is to be told.
    Miss(play::Serverbound),
}

pub fn ingress(payload: &[u8], packet: &play::Clientbound) -> Ingress {
    match packet {
        play::Clientbound::CustomPayload(p) if p.channel == chunk_ref::CHANNEL => {
            STATE.with_borrow_mut(|s| s.message(&p.data))
        }
        play::Clientbound::LevelChunkWithLight(p) => STATE.with_borrow_mut(|s| {
            s.keep((p.x, p.z), payload);
            Ingress::Pass
        }),
        play::Clientbound::Login(p) => {
            STATE.with_borrow_mut(|s| s.dimension.clone_from(&p.spawn.dimension));
            Ingress::Pass
        }
        play::Clientbound::Respawn(p) => {
            STATE.with_borrow_mut(|s| s.dimension.clone_from(&p.spawn.dimension));
            Ingress::Pass
        }
        _ => Ingress::Pass,
    }
}

impl State {
    fn message(&mut self, data: &[u8]) -> Ingress {
        match chunk_ref::decode(data) {
            Ok(Message::Store(chunk, tags)) => {
                self.tag = Some((chunk, tags));
                Ingress::Pass
            }
            Ok(Message::Reference(chunk, digest, tags)) => match self.chunk(chunk, digest, &tags) {
                Some((payload, packet)) => {
                    REFERENCED.fetch_add(1, Relaxed);
                    Ingress::Chunk(payload, Box::new(packet))
                }
                None => {
                    MISSED.fetch_add(1, Relaxed);
                    Ingress::Miss(play::Serverbound::CustomPayload(cfg::CustomPayload {
                        channel: chunk_ref::CHANNEL.into(),
                        data: chunk_ref::encode(&Message::Miss(chunk)),
                    }))
                }
            },
            _ => {
                log::warn!("[chunk-cache] unreadable message from the server");
                Ingress::Pass
            }
        }
    }

    /// The chunk packet held for `chunk`, with `tags`, if what is held has `digest`.
    fn chunk(
        &self,
        chunk: chunk_ref::Chunk,
        digest: u64,
        tags: &[u8],
    ) -> Option<(Vec<u8>, play::Clientbound)> {
        let store = self.store.as_ref()?;
        let entry = store.get(&self.dimension, chunk.hash, digest)?;
        let payload = chunk_ref::splice(&entry.stripped, entry.tags_at, tags)?;
        let packet = play::Clientbound::decode(ids::LEVEL_CHUNK_WITH_LIGHT, &payload).ok()?;
        matches!(&packet, play::Clientbound::LevelChunkWithLight(p) if (p.x, p.z) == (chunk.x, chunk.z))
            .then_some((payload, packet))
    }

    /// Keep the chunk packet at `at` if the server tagged it.
    fn keep(&mut self, at: (i32, i32), payload: &[u8]) {
        let Some((chunk, tags)) = self.tag.take() else {
            return;
        };
        let Some(store) = &self.store else {
            return;
        };
        if (chunk.x, chunk.z) != at || tags.end > payload.len() || tags.start > tags.end {
            return;
        }
        store.put(
            &self.dimension,
            chunk.hash,
            Entry {
                tags_at: tags.start,
                stripped: [&payload[..tags.start], &payload[tags.end..]].concat(),
            },
        );
    }
}
