//! Packet encoding, watch overlays, and ordered send pass for [`Entities`].
use super::*;

/// The isolated send benchmark regresses at 120 viewers, but consistently improves
/// 400-viewer crowds on two and four cores (docs/performance/tracker-send.md).
pub(super) const SEND_APART_VIEWERS: usize = 400;
pub(super) const SEND_APART_ENTITIES: usize = 400;

/// Synched entity data with no counterpart a vanilla client can decode.
pub(super) fn names_horizon_data(data: &SetEntityData) -> bool {
    data.values.iter().any(|(_, _, value)| match value {
        Value::VillagerType(_) => true,
        Value::Particles(list) => list.iter().any(Particle::horizon_only),
        _ => false,
    })
}

/// Omit a Horizon-only outfit name. An effect particle list still goes out,
/// so a vanilla client loses the swirls that a mod's particle replaced.
pub(super) fn vanilla_metadata(data: &SetEntityData) -> Option<super::super::Body> {
    let values: Vec<_> = data
        .values
        .iter()
        .filter_map(|(index, kind, value)| {
            let value = match value {
                Value::VillagerType(_) => return None,
                Value::Particles(list) => {
                    Value::Particles(list.iter().filter(|p| !p.horizon_only()).cloned().collect())
                }
                _ => value.clone(),
            };
            Some((*index, *kind, value))
        })
        .collect();
    (!values.is_empty()).then(|| {
        super::super::Body::shared(
            play::Clientbound::SetEntityData(SetEntityData {
                id: data.id,
                values,
            })
            .encode(),
        )
    })
}

/// Puts the data a native mod keeps for this client (`Tracker::watches`) over what the tick
/// sent it from `from` on: each `SetEntityData` of a watched entity gets the kept entries
/// (replacing the same index), and a pairing that sent none gets one after its `AddEntity`.
pub(super) fn apply_watches(v: &mut Viewer, from: usize) {
    use horizon_protocol::{buf::Reader, ids::play::clientbound as ids};
    // A run is several packets: the watches below rule on one packet at a time, so this
    // client's tail (almost no client has watches) takes its packets as bodies of their own.
    let tail: Vec<super::super::Body> = v
        .out
        .split_off(from.min(v.out.len()))
        .into_iter()
        .flat_map(|b| b.unpack())
        .collect();
    let mut pending: Option<(i32, u128)> = None;
    let flush = |v: &mut Viewer, pending: &mut Option<(i32, u128)>| {
        if let Some((id, uuid)) = pending.take() {
            let values = v.tracker.watches[&uuid].clone();
            let packet = play::Clientbound::SetEntityData(SetEntityData { id, values });
            v.out.push(super::super::Body::from(packet.encode()));
        }
    };
    for body in tail {
        let mut r = Reader::new(&body);
        let Ok(packet_id) = r.varint() else {
            flush(v, &mut pending);
            v.out.push(body);
            continue;
        };
        let watched = |v: &Viewer, id: i32| {
            v.tracker
                .seen
                .get(&id)
                .map(|t| t.uuid)
                .filter(|u| v.tracker.watches.contains_key(u))
        };
        if packet_id == ids::SET_ENTITY_DATA {
            if let Ok(play::Clientbound::SetEntityData(mut data)) =
                play::Clientbound::decode(packet_id, &body[r.position()..])
                && let Some(uuid) = watched(v, data.id)
            {
                for kept in &v.tracker.watches[&uuid] {
                    match data.values.iter_mut().find(|m| m.0 == kept.0) {
                        Some(slot) => *slot = kept.clone(),
                        None => data.values.push(kept.clone()),
                    }
                }
                if pending.is_some_and(|p| p.0 == data.id) {
                    pending = None;
                }
                flush(v, &mut pending);
                v.out.push(super::super::Body::from(
                    play::Clientbound::SetEntityData(data).encode(),
                ));
                continue;
            }
        } else if packet_id == ids::ADD_ENTITY
            && let Ok(play::Clientbound::AddEntity(add)) =
                play::Clientbound::decode(packet_id, &body[r.position()..])
        {
            flush(v, &mut pending);
            let uuid = watched(v, add.id);
            v.out.push(body);
            pending = uuid.map(|u| (add.id, u));
            continue;
        }
        flush(v, &mut pending);
        v.out.push(body);
    }
    flush(v, &mut pending);
}

impl Bodies {
    pub(super) fn encode(&mut self, packets: &[play::Clientbound]) {
        self.all.clear();
        self.all.extend(
            packets
                .iter()
                .map(|p| super::super::Body::shared(p.encode())),
        );
        self.vanilla = packets
            .iter()
            .any(
                |p| matches!(p, play::Clientbound::SetEntityData(data) if names_horizon_data(data)),
            )
            .then(|| {
                packets
                    .iter()
                    .zip(&self.all)
                    .filter_map(|(packet, body)| match packet {
                        play::Clientbound::SetEntityData(data) if names_horizon_data(data) => {
                            vanilla_metadata(data)
                        }
                        _ => Some(body.clone()),
                    })
                    .collect()
            });
    }

    pub(super) fn of(packets: &[play::Clientbound]) -> Self {
        let mut bodies = Self::default();
        bodies.encode(packets);
        bodies
    }

    pub(super) fn to(&self, viewer: &Viewer) -> &[super::super::Body] {
        match &self.vanilla {
            Some(vanilla) if !viewer.horizon => vanilla,
            _ => &self.all,
        }
    }
}

/// The exact head yaw of `heads` as one `horizon:head_rotation_sync` custom payload; None
/// when it cannot be written (a yaw that is not finite), never for its count.
pub(super) fn head_sync_body(heads: Vec<Head>) -> Option<super::super::Body> {
    let data = head_rotation_sync::encode(&head_rotation_sync::Message { heads }).ok()?;
    Some(
        play::Clientbound::CustomPayload(CustomPayload {
            channel: head_rotation_sync::CHANNEL.into(),
            data,
        })
        .encode()
        .into(),
    )
}

impl Entities {
    /// Whether this tick's send pass runs on several threads: with many clients and many
    /// entities to send (a crowd, each player tracked by every other).
    pub(super) fn send_apart(&self, viewers: usize, active: usize) -> bool {
        #[cfg(test)]
        if let Some(apart) = self.send_apart_always {
            return apart;
        }
        viewers >= SEND_APART_VIEWERS && active >= SEND_APART_ENTITIES
    }

    /// The send pass of [`Self::tick`], one entity after the other: its changes made once and
    /// sent to every client tracking it, and the clients that start tracking it paired with it.
    pub(super) fn send_in_order(
        &mut self,
        entities: &[&EntityState],
        riding: &Riding,
        viewers: &mut [Viewer],
        active: &[usize],
    ) {
        let mut heads: Vec<Vec<Head>> = viewers.iter().map(|_| Vec::new()).collect();
        for &index in active {
            let e = entities[index];
            let s = self.states.at_mut(self.states.slot_of_index(index));
            self.packets.clear();
            // Paired as it joined, then its first changes go to everyone
            // tracking it, those just paired with it included. Arrows wait for the
            // next tick's send_changes so impact updates (e.g. IN_GROUND) arrive after
            // the client's first tick (#7461).
            let synced = s.added
                && e.kind != "minecraft:player"
                && !s.arrow
                && !Self::deferred_first(s, e)
                && self
                    .synced
                    .iter()
                    .any(|&(after, through)| e.id > after && e.id <= through);
            // The changes of a synced one follow its pairing, so that is from before them.
            let before = synced.then(|| s.last_sent());
            if !s.added || synced {
                // ChunkMap.tick: sendChanges for an entity that changed
                // section, needs sync or is in entity-ticking range. An idle
                // one's update clock stands still and its changes wait.
                let first = self.deferred_first.get(&e.id).unwrap_or(e);
                if e.idle && !self.is_moved[index] && !e.needs_sync {
                    s.send_leash(e, &mut self.packets);
                } else {
                    s.send_changes(first, riding, &mut self.packets);
                }
            }
            s.added = false;
            // Nothing to send: no changes, and nobody starts tracking it.
            if self.packets.is_empty() && !self.pairs[index] {
                continue;
            }
            // The exact head yaw the byte-sized updates carry this tick, for a client
            // that negotiated the channel.
            let head = self.packets.iter().find_map(|p| match p {
                play::Clientbound::RotateHead(h) if h.id == e.id => Some(e.head_yaw),
                _ => None,
            });
            let mut encoded = false;
            let mut pairing: Option<Option<Bodies>> = None;
            let pairing_state = if s.general {
                e
            } else {
                self.joined.get(&e.id).unwrap_or(e)
            };
            for (viewer_index, (v, flags)) in viewers.iter_mut().zip(&self.flags).enumerate() {
                let f = flags[index];
                if f & TRACKS != 0 {
                    if self.packets.is_empty() {
                        continue;
                    }
                    if !encoded {
                        self.bodies.encode(&self.packets);
                        encoded = true;
                    }
                    v.out.extend(self.bodies.to(v).iter().cloned());
                    if v.head_sync
                        && let Some(yaw) = head
                    {
                        heads[viewer_index].push(Head { id: e.id, yaw });
                    }
                } else if f & SEES != 0
                    && !e.bare
                    && let Some(bodies) = pairing.get_or_insert_with(|| {
                        let at = before.unwrap_or_else(|| s.last_sent());
                        s.pairing_bodies(pairing_state, at, riding, &mut Vec::new())
                    })
                {
                    v.out.extend(bodies.to(v).iter().cloned());
                    if synced && !self.packets.is_empty() {
                        if !encoded {
                            self.bodies.encode(&self.packets);
                            encoded = true;
                        }
                        v.out.extend(self.bodies.to(v).iter().cloned());
                    }
                    if v.head_sync {
                        heads[viewer_index].push(Head {
                            id: e.id,
                            yaw: e.head_yaw,
                        });
                    }
                    if v.tracker
                        .seen
                        .insert(e.id, Arc::clone(&s.tracked))
                        .is_none()
                    {
                        v.tracker.events.push(TrackEvent {
                            start: true,
                            entity: e.id,
                            tracked: Arc::clone(&s.tracked),
                        });
                    }
                }
            }
        }
        // One custom payload per client a tick, splitting only past MAX_HEADS: the
        // same bytes as the parallel pass (`runs.rs`).
        for (v, heads) in viewers.iter_mut().zip(heads) {
            for chunk in heads.chunks(horizon_protocol::head_rotation_sync::MAX_HEADS) {
                v.out.extend(head_sync_body(chunk.to_vec()));
            }
        }
    }
}
