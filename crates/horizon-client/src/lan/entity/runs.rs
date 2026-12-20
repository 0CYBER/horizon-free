//! The send pass in two steps (what each entity sends, then what each client is given), and the
//! tick's changes given as ranges of bounded shared chunks (`Body::Run`) instead of a body for
//! each packet: a client tracking consecutive entities is queued one run per chunk it spans,
//! in the entities' order, as it was queued a body for each packet.

use super::*;
use crate::lan::Body;
use crate::lan::body::{Run, RunBuf, RunBuilder, RunMark};
use std::sync::Arc;

/// One entity's part of the tick: its changes and its pairing, encoded.
pub(super) struct Made<'s> {
    index: usize,
    state: &'s mut ServerEntity,
    changes: Bodies,
    pairing: Option<Bodies>,
    synced: bool,
    /// Any client tracks it / sees it this tick (from the flags): narrower than
    /// `active`, which also holds entities with a change to advance their state
    /// by but nobody to send it to. Untracked and unseen entities are not encoded.
    tracked: bool,
    sees: bool,
    /// The exact head yaw its changes carried as a byte (`RotateHead`), for a
    /// client that negotiated the head rotation channel.
    head: Option<f32>,
    /// Its changes' packets in the run chunks (marks in the Horizon and vanilla
    /// builders), set when the chunks are built.
    span: [(RunMark, RunMark); 2],
}

/// An empty `Vec` of one lifetime's `Made` as another's, keeping the allocation (the same layout
/// is collected in place), so a pass's scratch outlives the borrows it held.
fn recycle<A, B>(mut v: Vec<A>) -> Vec<B> {
    v.clear();
    v.into_iter().filter_map(|_| None).collect()
}

impl Entities {
    /// Whether the tick's changes go out as ranges of shared chunks.
    pub(super) fn send_runs(&self) -> bool {
        #[cfg(test)]
        {
            !self.runs_off
        }
        #[cfg(not(test))]
        {
            true
        }
    }

    /// [`Self::send_two_phase`] on several threads, a body for each packet (the send benchmark).
    #[cfg(test)]
    pub(super) fn send_on_threads(
        &mut self,
        entities: &[&EntityState],
        riding: &Riding,
        viewers: &mut [Viewer],
        active: &[usize],
    ) {
        self.send_two_phase(entities, riding, viewers, active, true, false);
    }

    /// `parallel`: on several threads. `runs`: what a client tracks of the tick's changes is
    /// given as ranges of shared chunks built once for all (`Body::Run`, bounded by
    /// `body::RUN_MAX_BYTES` a chunk), not one body for each packet.
    pub(super) fn send_two_phase(
        &mut self,
        entities: &[&EntityState],
        riding: &Riding,
        viewers: &mut [Viewer],
        active: &[usize],
        parallel: bool,
        runs: bool,
    ) {
        let mut wanted = std::mem::take(&mut self.wanted_scratch);
        let mut needs = std::mem::take(&mut self.needs_scratch);
        let mut made: Vec<Made> = recycle(std::mem::take(&mut self.made_scratch));
        let Self {
            states,
            pairs,
            is_moved,
            synced: synced_ranges,
            flags,
            joined,
            deferred_first,
            ..
        } = self;
        // Who wants what, from the flags: an entity some client tracks (or sees, for its
        // pairing and synced first changes) is encoded; one nobody wants only has its
        // state advanced in phase one. And a builder is built only when a client of its
        // kind is being sent to.
        let any_horizon = viewers.iter().any(|v| v.horizon);
        let any_vanilla = viewers.iter().any(|v| !v.horizon);
        // One pass over each client's flags in index order (they are read in lanes), not a
        // lookup of every active entity in every client's flags.
        wanted.clear();
        wanted.resize(states_len(flags), 0);
        for viewer in flags.iter() {
            for (all, flag) in wanted.iter_mut().zip(viewer) {
                *all |= *flag;
            }
        }
        needs.clear();
        needs.extend(active.iter().map(|&index| {
            let flag = wanted.get(index).copied().unwrap_or(0);
            (flag & TRACKS != 0, flag & SEES != 0)
        }));
        made.extend(
            states
                .of_indices_mut(active)
                .into_iter()
                .zip(active)
                .zip(&needs)
                .map(|((state, &index), &(tracked, sees))| Made {
                    index,
                    state,
                    changes: Bodies::default(),
                    pairing: None,
                    synced: false,
                    tracked,
                    sees,
                    head: None,
                    span: [(RunMark::default(), RunMark::default()); 2],
                }),
        );
        let (pairs, is_moved, synced_ranges) = (&*pairs, &*is_moved, &*synced_ranges);
        let (joined, deferred_first) = (&*joined, &*deferred_first);
        let phase_one = |part: &mut [Made]| {
            let mut packets = Vec::new();
            for m in part {
                let (s, e) = (&mut *m.state, entities[m.index]);
                packets.clear();
                // As in `send_in_order`: paired as it joined, its first changes go out with
                // the pairing; an idle one sends only its leash.
                m.synced = s.added
                    && e.kind != "minecraft:player"
                    && !s.arrow
                    && !Self::deferred_first(s, e)
                    && synced_ranges
                        .iter()
                        .any(|&(after, through)| e.id > after && e.id <= through);
                if !s.added || m.synced {
                    if e.idle && !is_moved[m.index] && !e.needs_sync {
                        s.send_leash(e, &mut packets);
                    } else {
                        s.send_changes(
                            deferred_first.get(&e.id).unwrap_or(e),
                            riding,
                            &mut packets,
                        );
                    }
                }
                s.added = false;
                // The exact head yaw the byte-sized updates carry this tick.
                m.head = packets.iter().find_map(|p| match p {
                    play::Clientbound::RotateHead(h) if h.id == e.id => Some(e.head_yaw),
                    _ => None,
                });
                // The state advanced above whatever anybody is sent; the packets are
                // encoded only for a client that gets them (tracking, or seeing a
                // synced entity's first changes).
                if m.tracked || (m.sees && m.synced) {
                    m.changes.encode(&packets);
                }
                if m.sees && pairs[m.index] && !e.bare {
                    let pairing_state = if s.general {
                        e
                    } else {
                        joined.get(&e.id).unwrap_or(e)
                    };
                    m.pairing = s.pairing_bodies(pairing_state, riding, &mut packets);
                }
            }
        };
        let lanes = crate::parallel::worker_lanes();
        if parallel {
            crate::parallel::par_chunks_mut_on(&mut made, 64, lanes, phase_one);
        } else {
            phase_one(&mut made);
        }
        // Nothing to send and nobody to pair with.
        made.retain(|m| !m.changes.all.is_empty() || m.pairing.is_some());
        // The tick's changes back to back, once for the clients of Horizon and once for the
        // others, in bounded shared chunks, and where each entity's are (a span's marks).
        let mut builders = (RunBuilder::default(), RunBuilder::default());
        if runs {
            for m in &mut made {
                let (a, v) = (builders.0.mark(), builders.1.mark());
                if any_horizon {
                    for b in &m.changes.all {
                        builders.0.push(b);
                    }
                }
                if any_vanilla {
                    for b in m.changes.vanilla.as_ref().unwrap_or(&m.changes.all) {
                        builders.1.push(b);
                    }
                }
                m.span = [(a, builders.0.mark()), (v, builders.1.mark())];
            }
        }
        let buffers = (builders.0.finish(), builders.1.finish());
        let made_ref = &made;
        let mut clients: Vec<(&mut Viewer, &Vec<u8>)> = viewers.iter_mut().zip(&*flags).collect();
        let phase_two = |part: &mut [(&mut Viewer, &Vec<u8>)]| {
            for (v, flags) in part {
                let out_start = v.out.len();
                // The exact head yaws this client is sent, collected into one message
                // after its other packets.
                let mut heads: Vec<Head> = Vec::new();
                for m in made_ref {
                    let f = flags[m.index];
                    if f & TRACKS != 0 {
                        if runs && v.sources.is_none() {
                            let buffers = if v.horizon { &buffers.0 } else { &buffers.1 };
                            let (from, to) = if v.horizon { m.span[0] } else { m.span[1] };
                            for chunk in from.chunk..=to.chunk {
                                let (lo, hi) = (
                                    if chunk == from.chunk { from.packet } else { 0 },
                                    if chunk == to.chunk {
                                        to.packet
                                    } else {
                                        buffers.get(chunk).map_or(0, |b| b.mark())
                                    },
                                );
                                if lo >= hi {
                                    continue;
                                }
                                let Some(buf) = buffers.get(chunk) else {
                                    continue;
                                };
                                let joined = match v.out.last_mut() {
                                    Some(Body::Run(last)) => last.extend(buf, lo, hi),
                                    _ => false,
                                };
                                if !joined {
                                    v.out.push(Run::new(buf, lo, hi).into_body());
                                }
                            }
                        } else {
                            v.out.extend(m.changes.to(v).iter().cloned());
                        }
                        if v.head_sync
                            && let Some(yaw) = m.head
                        {
                            heads.push(Head {
                                id: entities[m.index].id,
                                yaw,
                            });
                        }
                    } else if f & SEES != 0
                        && let Some(pairing) = &m.pairing
                    {
                        v.out.extend(pairing.to(v).iter().cloned());
                        if m.synced {
                            v.out.extend(m.changes.to(v).iter().cloned());
                        }
                        let id = entities[m.index].id;
                        if v.head_sync {
                            heads.push(Head {
                                id,
                                yaw: entities[m.index].head_yaw,
                            });
                        }
                        if v.tracker
                            .seen
                            .insert(id, Arc::clone(&m.state.tracked))
                            .is_none()
                        {
                            v.tracker.events.push(TrackEvent {
                                start: true,
                                entity: id,
                                tracked: Arc::clone(&m.state.tracked),
                            });
                        }
                    }
                }
                if !heads.is_empty() {
                    // The reader takes several messages: a batch past MAX_HEADS is split
                    // rather than dropped, or its entities keep the quantized yaw until
                    // each one turns again.
                    for chunk in std::mem::take(&mut heads)
                        .chunks(horizon_protocol::head_rotation_sync::MAX_HEADS)
                    {
                        v.out.extend(head_sync_body(chunk.to_vec()));
                    }
                }
                if runs && v.sources.is_none() {
                    // Only this client's last run into each chunk pays for the whole
                    // chunk; its earlier runs into it pay for their range only, so
                    // scattered tracking is not charged per run. Frames drop in order:
                    // the last run is dropped last, which keeps the chunk charged
                    // while any run into it is queued (see `RunBuf`).
                    let mut paid: Vec<*const RunBuf> = Vec::new();
                    for body in v.out[out_start..].iter_mut().rev() {
                        if let Body::Run(run) = body {
                            let buf = Arc::as_ptr(run.parts().0);
                            if paid.contains(&buf) {
                                run.set_charges_buffer(false);
                            } else {
                                paid.push(buf);
                            }
                        }
                    }
                }
            }
        };
        if parallel {
            crate::parallel::par_chunks_mut_on(&mut clients, 4, lanes, phase_two);
        } else {
            phase_two(&mut clients);
        }
        drop(clients);
        self.wanted_scratch = wanted;
        self.needs_scratch = needs;
        self.made_scratch = recycle(made);
    }
}

/// The longest of the clients' flag rows.
fn states_len(flags: &[Vec<u8>]) -> usize {
    flags.iter().map(Vec::len).max().unwrap_or(0)
}
