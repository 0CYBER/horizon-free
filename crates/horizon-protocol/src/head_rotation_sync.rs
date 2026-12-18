//! Head rotation sync: the exact head yaw of entities, sent by a Horizon server to the
//! Horizon clients that track them.
//!
//! Vanilla's `RotateHead` (and the head yaw of `AddEntity`) carries the head yaw as one
//! byte, a 1/256 turn: `unpack_degrees` restores `b * 360 / 256`, up to ~0.7° off the
//! server's value until the next byte-sized update. This channel carries the same updates
//! as an `f32`, so a Horizon client applies the server's exact head yaw.
//!
//! A payload is a varint count, then for each head the entity id as a varint and the yaw
//! as a big-endian float. The channel is an engine declaration in the negotiated payload
//! table (`raw_payloads::engine`): only a peer that offers it at [`VERSION`] is sent
//! anything, and a vanilla client never does.
use crate::{
    Error, Result,
    buf::{Reader, Writer},
};

/// The custom payload channel, clientbound only.
pub const CHANNEL: &str = "horizon:head_rotation_sync";
/// The channel's exact declaration version in the negotiated table.
pub const VERSION: &str = "1";
/// The most heads one message carries: a level's tracked entities at most in practice.
pub const MAX_HEADS: usize = 65_536;

/// One entity's exact head yaw, in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Head {
    pub id: i32,
    pub yaw: f32,
}

/// The heads that turned since the last message.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    pub heads: Vec<Head>,
}

/// A message's payload; an error for more than [`MAX_HEADS`] heads or a yaw that is not
/// finite.
pub fn encode(message: &Message) -> Result<Vec<u8>> {
    if message.heads.len() > MAX_HEADS {
        return Err(Error::new(format!(
            "head rotation sync: {} heads",
            message.heads.len()
        )));
    }
    let mut w = Writer::new();
    w.varint(message.heads.len() as i32);
    for head in &message.heads {
        if !head.yaw.is_finite() {
            return Err(Error::new(format!(
                "head rotation sync: yaw {} of entity {}",
                head.yaw, head.id
            )));
        }
        w.varint(head.id);
        w.f32(head.yaw);
    }
    Ok(w.data)
}

/// A payload's message; an error for a count past [`MAX_HEADS`], a non-finite yaw, a cut
/// payload or trailing bytes.
pub fn decode(data: &[u8]) -> Result<Message> {
    let mut r = Reader::new(data);
    let n = r.count(MAX_HEADS)?;
    let mut heads = r.vec_for(n)?;
    for _ in 0..n {
        let id = r.varint()?;
        let yaw = r.f32()?;
        if !yaw.is_finite() {
            return Err(Error::new(format!(
                "head rotation sync: yaw {yaw} of entity {id}"
            )));
        }
        Reader::grow_charged(&mut heads, n);
        heads.push(Head { id, yaw });
    }
    if r.remaining() > 0 {
        return Err(Error::new("head rotation sync: trailing bytes"));
    }
    Ok(Message { heads })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buf::{pack_degrees, unpack_degrees};

    /// A yaw no byte can carry comes back exactly, where the byte form is off.
    #[test]
    fn a_yaw_no_byte_carries_round_trips_exactly() {
        let message = Message {
            heads: vec![
                Head { id: 12, yaw: 12.34 },
                Head {
                    id: -4,
                    yaw: -720.5,
                },
                Head { id: 0, yaw: 0.0 },
            ],
        };
        let decoded = decode(&encode(&message).unwrap()).unwrap();
        for (got, want) in decoded.heads.iter().zip(&message.heads) {
            assert_eq!(got.id, want.id);
            assert_eq!(got.yaw.to_bits(), want.yaw.to_bits(), "yaw of {}", want.id);
        }
        // The byte form of the same yaw is quantized: this is the error the channel removes.
        assert_ne!(unpack_degrees(pack_degrees(12.34)), 12.34);
    }

    /// The format is a count, then each id and its big-endian float.
    #[test]
    fn the_format_is_a_count_then_each_id_and_float() {
        let message = Message {
            heads: vec![Head { id: 300, yaw: 1.5 }],
        };
        let bytes = encode(&message).unwrap();
        let mut expected = vec![1];
        expected.extend([0xAC, 0x02]); // 300 as a varint
        expected.extend(1.5f32.to_be_bytes());
        assert_eq!(bytes, expected);
    }

    /// Too many heads, a non-finite yaw, a cut payload and trailing bytes are refused.
    #[test]
    fn a_bad_message_is_refused() {
        let past = Message {
            heads: vec![Head { id: 1, yaw: 0.0 }; MAX_HEADS + 1],
        };
        assert!(encode(&past).is_err());
        for yaw in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(
                encode(&Message {
                    heads: vec![Head { id: 1, yaw }]
                })
                .is_err()
            );
        }
        // A forged non-finite yaw is refused by the reader too.
        let mut forged = vec![1, 1];
        forged.extend(f32::NAN.to_be_bytes());
        assert!(decode(&forged).is_err());
        let bytes = encode(&Message {
            heads: vec![Head { id: 1, yaw: 2.0 }],
        })
        .unwrap();
        assert!(decode(&bytes[..bytes.len() - 1]).is_err());
        let mut long = bytes.clone();
        long.push(0);
        assert!(decode(&long).is_err());
        // A count past the cap is refused at the count.
        let mut many = Writer::new();
        many.varint((MAX_HEADS + 1) as i32);
        assert!(decode(&many.data).is_err());
    }
}
