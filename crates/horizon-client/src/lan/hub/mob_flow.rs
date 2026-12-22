//! The world tracker advances a shared base whenever it encodes movement.
//! A viewer cannot skip a relative packet. Only combine small, straight,
//! position-only steps, in the same integer units as VecDelta.
use crate::fast_hash::FxHashSet;
use crate::lan::{Body, entity::Tracker};
use horizon_protocol::{
    buf::Reader,
    head_rotation_sync,
    ids::play::clientbound as pid,
    packets::play::{Clientbound as C, MoveEntity, MoveEntityPos, VecDelta},
};

/// Under severe congestion a held motion or turn is sent within this many ticks, each mob on
/// its own tick, by its id.
const PERIOD: u64 = 20;

/// The newest motion or rotation packet held for a mob, and the tick of the first one it replaced.
pub(in crate::lan) struct Latest {
    body: Body,
    since: u64,
}

/// A motion of zero: the mob stopped, which the client has to hear at once.
fn stops(payload: &[u8]) -> bool {
    matches!(
        C::decode(pid::SET_ENTITY_MOTION, payload),
        Ok(C::SetEntityMotion(p)) if p.velocity == [0.0; 3]
    )
}

pub(in crate::lan) struct Pending {
    delta: [i16; 3],
    ground: bool,
    since: u64,
}

impl Pending {
    fn packet(&self, id: i32) -> Body {
        C::MoveEntityPos(MoveEntityPos(MoveEntity {
            id,
            delta: Some(VecDelta::Linear(self.delta)),
            rotation: None,
            on_ground: self.ground,
        }))
        .encode()
        .into()
    }
}

fn small_step(payload: &[u8]) -> Option<([i16; 3], bool)> {
    let C::MoveEntityPos(p) = C::decode(pid::MOVE_ENTITY_POS, payload).ok()? else {
        return None;
    };
    let delta = match p.0.delta? {
        VecDelta::Linear(d) => d,
        VecDelta::Stepped(v, _) if v.len() == 1 && v[0].1 == 1 => v[0].0,
        _ => return None,
    };
    // At most a sixteenth of a block per axis. Preserve larger moves,
    // bounces and turns intact, including their original interpolation.
    delta
        .iter()
        .all(|v| v.unsigned_abs() <= 256)
        .then_some((delta, p.0.on_ground))
}

/// Drops the motion and rotation held for a mob the client no longer tracks.
pub(in crate::lan) fn forget(
    latest: &mut crate::fast_hash::FxHashMap<(i32, i32), Latest>,
    id: i32,
) {
    for kind in [
        pid::SET_ENTITY_MOTION,
        pid::ROTATE_HEAD,
        pid::MOVE_ENTITY_ROT,
    ] {
        latest.remove(&(id, kind));
    }
}

pub(super) fn pace(
    tracker: &mut Tracker,
    out: &mut Vec<Body>,
    mobs: &FxHashSet<i32>,
    tick: u64,
    severe: bool,
) {
    let held = &mut tracker.held_moves;
    let latest = &mut tracker.held_latest;
    let period = if severe { PERIOD } else { 4 };
    // The age covers a mob whose own tick was skipped.
    let latest_due = |id: i32, since: u64| {
        tick.wrapping_add(id as u64).is_multiple_of(period) || tick.saturating_sub(since) >= period
    };
    let mut filtered = Vec::with_capacity(out.len());
    for body in out.drain(..).flat_map(Body::unpack) {
        let mut r = Reader::new(&body);
        let Ok(kind) = r.varint() else {
            filtered.push(body);
            continue;
        };
        let payload = &body[r.position()..];
        // Exact head yaws go out unpaced, so an older held turn must not follow them.
        if kind == pid::CUSTOM_PAYLOAD {
            if let Ok(C::CustomPayload(p)) = C::decode(kind, payload)
                && p.channel == head_rotation_sync::CHANNEL
                && let Ok(message) = head_rotation_sync::decode(&p.data)
            {
                for head in message.heads {
                    latest.remove(&(head.id, pid::ROTATE_HEAD));
                }
            }
            filtered.push(body);
            continue;
        }
        let Ok(id) = r.varint() else {
            filtered.push(body);
            continue;
        };
        if !mobs.contains(&id) {
            filtered.push(body);
            continue;
        }
        match kind {
            pid::SET_ENTITY_MOTION | pid::ROTATE_HEAD | pid::MOVE_ENTITY_ROT => {
                // Only the newest one matters, but it must still arrive: a mob
                // that stops turning or moving sends no replacement. A stop
                // goes at once.
                let stop = kind == pid::SET_ENTITY_MOTION && stops(payload);
                let since = latest.get(&(id, kind)).map_or(tick, |held| held.since);
                if !stop && !latest_due(id, since) {
                    latest.insert((id, kind), Latest { body, since });
                    continue;
                }
                latest.remove(&(id, kind));
            }
            pid::MOVE_ENTITY_POS | pid::MOVE_ENTITY_POS_ROT | pid::ENTITY_POSITION_SYNC => {
                if kind == pid::MOVE_ENTITY_POS
                    && let Some((step, ground)) = small_step(payload)
                {
                    let entry = held.entry(id).or_insert(Pending {
                        delta: [0; 3],
                        ground,
                        since: tick,
                    });
                    if entry.ground == ground
                        && entry.delta.iter().all(|v| v.unsigned_abs() <= 3 * 256)
                    {
                        for (v, d) in entry.delta.iter_mut().zip(step) {
                            *v += d;
                        }
                        continue;
                    }
                }
                if let Some(prev) = held.remove(&id) {
                    filtered.push(prev.packet(id));
                }
                // This packet carries the newer rotation. A position sync has no velocity,
                // so a held motion still has to arrive.
                if kind != pid::MOVE_ENTITY_POS {
                    latest.remove(&(id, pid::MOVE_ENTITY_ROT));
                }
                if kind == pid::ENTITY_POSITION_SYNC {
                    latest.remove(&(id, pid::ROTATE_HEAD));
                }
            }
            _ => {}
        }
        filtered.push(body);
    }
    held.retain(|&id, p| {
        // Combine at most two small steps under moderate load, four under
        // severe load. Never drop a position delta after advancing its base.
        let period = if severe { 4 } else { 2 };
        if !tick.wrapping_add(id as u64).is_multiple_of(period)
            && tick.saturating_sub(p.since) < period - 1
        {
            return true;
        }
        filtered.push(p.packet(id));
        false
    });
    latest.retain(|&(id, _), held| {
        if !latest_due(id, held.since) {
            return true;
        }
        filtered.push(held.body.clone());
        false
    });
    *out = filtered;
}

/// Sends everything held, ahead of this tick's newer packets.
pub(super) fn flush(tracker: &mut Tracker, out: &mut Vec<Body>) {
    if !tracker.held_latest.is_empty() {
        out.splice(..0, tracker.held_latest.drain().map(|(_, held)| held.body));
    }
    if !tracker.held_moves.is_empty() {
        out.splice(..0, tracker.held_moves.drain().map(|(id, p)| p.packet(id)));
    }
}
