//! General entity spawn payload (`horizon:general_entity`): sent by a Horizon
//! server to Horizon clients that negotiated this channel (and
//! `horizon:attachment_sync`) when pairing a mod-declared general entity.
//!
//! Subsequent movement, teleport, velocity and removal packets reuse vanilla's
//! id-keyed play packets.
use crate::{
    Error, Result,
    buf::{Reader, Writer},
};

/// The custom payload channel, clientbound only in play.
pub const CHANNEL: &str = "horizon:general_entity";
/// The channel's exact declaration version in the negotiated payload table.
pub const VERSION: &str = "1";
/// Maximum UTF-8 byte length of a general entity type key (`namespace:path`).
pub const MAX_KEY_BYTES: usize = horizon_mod_runtime::GENERAL_ENTITY_MAX_KEY_BYTES;
/// Maximum encoded message size in bytes (1 KiB).
pub const MAX_MESSAGE_BYTES: usize = 1024;

/// A general entity protocol message.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    /// Pair a general entity with the client.
    Spawn(Spawn),
}

/// Initial state of a tracked general entity sent on pairing.
#[derive(Clone, Debug, PartialEq)]
pub struct Spawn {
    /// Runtime network entity id.
    pub id: i32,
    /// Persistent entity UUID.
    pub uuid: u128,
    /// Declared namespaced type key (`namespace:path`).
    pub kind: String,
    /// Position in blocks (the tracker's codec base so relative deltas align).
    pub position: [f64; 3],
    /// Yaw in degrees.
    pub yaw: f32,
    /// Pitch in degrees.
    pub pitch: f32,
    /// Velocity in blocks per tick.
    pub velocity: [f64; 3],
}

fn is_valid_namespaced_key(key: &str) -> bool {
    if key.is_empty() || key.len() > MAX_KEY_BYTES {
        return false;
    }
    let Some((namespace, path)) = key.split_once(':') else {
        return false;
    };
    if namespace.is_empty() || path.is_empty() || path.contains(':') {
        return false;
    }
    namespace
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
        && path
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.' | b'/'))
}

fn check_spawn(spawn: &Spawn) -> Result<()> {
    if !is_valid_namespaced_key(&spawn.kind) {
        return Err(Error::new(format!(
            "general entity: invalid type key {:?}",
            spawn.kind
        )));
    }
    if !spawn.position.into_iter().all(f64::is_finite)
        || !spawn.velocity.into_iter().all(f64::is_finite)
        || !spawn.yaw.is_finite()
        || !spawn.pitch.is_finite()
    {
        return Err(Error::new("general entity: non-finite float"));
    }
    Ok(())
}

/// Encode a `horizon:general_entity` payload.
pub fn encode(message: &Message) -> Result<Vec<u8>> {
    let mut w = Writer::new();
    match message {
        Message::Spawn(spawn) => {
            check_spawn(spawn)?;
            w.varint(0);
            w.varint(spawn.id);
            w.uuid(spawn.uuid);
            w.string(&spawn.kind);
            for axis in spawn.position {
                w.f64(axis);
            }
            w.f32(spawn.yaw);
            w.f32(spawn.pitch);
            for axis in spawn.velocity {
                w.f64(axis);
            }
        }
    }
    if w.data.len() > MAX_MESSAGE_BYTES {
        return Err(Error::new(format!(
            "general entity: message exceeds {MAX_MESSAGE_BYTES} bytes"
        )));
    }
    Ok(w.data)
}

/// Decode a `horizon:general_entity` payload.
pub fn decode(data: &[u8]) -> Result<Message> {
    if data.len() > MAX_MESSAGE_BYTES {
        return Err(Error::new(format!(
            "general entity: message exceeds {MAX_MESSAGE_BYTES} bytes"
        )));
    }
    let mut r = Reader::new(data);
    let message = match r.varint()? {
        0 => {
            let id = r.varint()?;
            let uuid = r.uuid()?;
            let kind = r.string(MAX_KEY_BYTES)?;
            let position = [r.f64()?, r.f64()?, r.f64()?];
            let yaw = r.f32()?;
            let pitch = r.f32()?;
            let velocity = [r.f64()?, r.f64()?, r.f64()?];
            let spawn = Spawn {
                id,
                uuid,
                kind,
                position,
                yaw,
                pitch,
                velocity,
            };
            check_spawn(&spawn)?;
            Message::Spawn(spawn)
        }
        tag => return Err(Error::new(format!("general entity: unknown tag {tag}"))),
    };
    if r.remaining() > 0 {
        return Err(Error::new("general entity: trailing bytes"));
    }
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Spawn {
        Spawn {
            id: 42,
            uuid: 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210,
            kind: "mymod:contraption/carriage".into(),
            position: [12.5, 64.0, -3.25],
            yaw: 90.0,
            pitch: -15.5,
            velocity: [0.1, -0.05, 0.25],
        }
    }

    #[test]
    fn spawn_round_trips() {
        let msg = Message::Spawn(sample());
        let bytes = encode(&msg).unwrap();
        assert!(bytes.len() <= MAX_MESSAGE_BYTES);
        assert_eq!(decode(&bytes).unwrap(), msg);
    }

    #[test]
    fn rejects_invalid_keys_and_non_finite_floats() {
        for bad_key in [
            "",
            "no_namespace",
            ":path",
            "ns:",
            "ns:a:b",
            "NS:upper",
            &format!("ns:{}", "a".repeat(MAX_KEY_BYTES)),
        ] {
            let mut spawn = sample();
            spawn.kind = bad_key.into();
            assert!(
                encode(&Message::Spawn(spawn)).is_err(),
                "accepted bad key {bad_key:?}"
            );
        }

        let mut nan_pos = sample();
        nan_pos.position[1] = f64::NAN;
        assert!(encode(&Message::Spawn(nan_pos)).is_err());

        let mut inf_vel = sample();
        inf_vel.velocity[0] = f64::INFINITY;
        assert!(encode(&Message::Spawn(inf_vel)).is_err());

        let mut nan_yaw = sample();
        nan_yaw.yaw = f32::NAN;
        assert!(encode(&Message::Spawn(nan_yaw)).is_err());

        let mut inf_pitch = sample();
        inf_pitch.pitch = f32::NEG_INFINITY;
        assert!(encode(&Message::Spawn(inf_pitch)).is_err());
    }

    #[test]
    fn decode_rejects_oversized_trailing_and_bad_tag() {
        assert!(decode(&vec![0; MAX_MESSAGE_BYTES + 1]).is_err());

        let mut bytes = encode(&Message::Spawn(sample())).unwrap();
        bytes.push(0);
        assert!(decode(&bytes).is_err());

        let mut bad_tag = Writer::new();
        bad_tag.varint(7);
        assert!(decode(&bad_tag.data).is_err());
    }
}
