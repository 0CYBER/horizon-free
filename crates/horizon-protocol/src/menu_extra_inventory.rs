//! Inventory extension packets carried by the negotiated menu-extra channel.

use crate::{
    Error, Result,
    buf::{Codec, Reader, Writer},
    item::{self, Stack},
};
use std::collections::HashSet;

/// Bound the number of mod slots and the amount of data one snapshot carries.
pub const MAX_SLOTS: usize = 64;
const MAX_ID: usize = 256;
const MAX_PAYLOAD: usize = 1 << 20;

/// A server-authoritative inventory slot, addressed independently of vanilla slot indices.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub id: String,
    pub x: i16,
    pub y: i16,
    pub empty_sprite: Option<String>,
    pub stack: Option<Stack>,
}

/// A complete replacement for the player's inventory extension slots.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    /// Changes whenever any slot resolves to a different backing place.
    pub generation: i64,
    pub slots: Vec<Slot>,
}

/// A left or right pickup on the named slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pickup {
    /// The generation from the snapshot the player clicked.
    pub generation: i64,
    pub id: String,
    pub right: bool,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.encode_utf16().count() <= MAX_ID && name.len() <= MAX_ID * 3
}

fn write_slot(slot: &Slot, w: &mut Writer) {
    w.string(&slot.id);
    w.i16(slot.x);
    w.i16(slot.y);
    w.bool(slot.empty_sprite.is_some());
    if let Some(sprite) = &slot.empty_sprite {
        w.string(sprite);
    }
    item::Slot::write(&slot.stack, w);
}

/// Which slots, taken in order, fit one snapshot's byte budget: one flag per slot, so an
/// oversized stack leaves out only its own slot.
pub fn fitting(slots: &[Slot]) -> Vec<bool> {
    // The window byte, the generation and the widest slot count.
    let mut used = 1 + 8 + 5;
    slots
        .iter()
        .map(|slot| {
            let mut w = Writer::new();
            write_slot(slot, &mut w);
            let fits = used + w.data.len() <= MAX_PAYLOAD;
            if fits {
                used += w.data.len();
            }
            fits
        })
        .collect()
}

/// Encode a snapshot; callers send it only to peers that negotiated revision 2.
pub fn encode_snapshot(snapshot: &Snapshot) -> Result<Vec<u8>> {
    if snapshot.slots.len() > MAX_SLOTS {
        return Err(Error::new("inventory extras: too many slots"));
    }
    let mut w = Writer::new();
    w.u8(0); // window zero is reserved for the inventory extension
    w.i64(snapshot.generation);
    w.varint(snapshot.slots.len() as i32);
    let mut names = HashSet::new();
    for slot in &snapshot.slots {
        if !valid_name(&slot.id)
            || !names.insert(&slot.id)
            || slot
                .empty_sprite
                .as_deref()
                .is_some_and(|name| !valid_name(name))
        {
            return Err(Error::new(
                "inventory extras: invalid or duplicate identifier",
            ));
        }
        write_slot(slot, &mut w);
        if w.data.len() > MAX_PAYLOAD {
            return Err(Error::new("inventory extras: snapshot too large"));
        }
    }
    Ok(w.data)
}

/// Decode a complete snapshot, refusing malformed and duplicate slot IDs.
pub fn decode_snapshot(data: &[u8]) -> Result<Snapshot> {
    if data.len() > MAX_PAYLOAD {
        return Err(Error::new("inventory extras: snapshot too large"));
    }
    let mut r = Reader::new(data);
    if r.u8()? != 0 {
        return Err(Error::new("inventory extras: wrong message"));
    }
    let generation = r.i64()?;
    let count = r.count(MAX_SLOTS)?;
    let mut slots = Vec::with_capacity(count);
    let mut names = HashSet::new();
    for _ in 0..count {
        let id = r.string(MAX_ID)?;
        if !valid_name(&id) || !names.insert(id.clone()) {
            return Err(Error::new(
                "inventory extras: invalid or duplicate identifier",
            ));
        }
        let x = r.i16()?;
        let y = r.i16()?;
        let empty_sprite = if r.bool()? {
            Some(r.string(MAX_ID)?)
        } else {
            None
        };
        if empty_sprite
            .as_deref()
            .is_some_and(|name| !valid_name(name))
        {
            return Err(Error::new("inventory extras: invalid sprite"));
        }
        let stack = item::Slot::read(&mut r)?;
        slots.push(Slot {
            id,
            x,
            y,
            empty_sprite,
            stack,
        });
    }
    if r.remaining() != 0 {
        return Err(Error::new("inventory extras: trailing bytes"));
    }
    Ok(Snapshot { generation, slots })
}

/// Encode a pickup request by stable slot ID, never a vanilla window-0 index.
pub fn encode_pickup(click: &Pickup) -> Result<Vec<u8>> {
    if !valid_name(&click.id) {
        return Err(Error::new("inventory extras: invalid identifier"));
    }
    let mut w = Writer::new();
    w.string(&click.id);
    w.i64(click.generation);
    w.bool(click.right);
    Ok(w.data)
}

/// Decode a pickup request.
pub fn decode_pickup(data: &[u8]) -> Result<Pickup> {
    if data.len() > MAX_ID * 3 + 12 {
        return Err(Error::new("inventory extras: pickup too large"));
    }
    let mut r = Reader::new(data);
    let id = r.string(MAX_ID)?;
    let generation = r.i64()?;
    let button = r.u8()?;
    if !valid_name(&id) || button > 1 || r.remaining() != 0 {
        return Err(Error::new("inventory extras: malformed pickup"));
    }
    Ok(Pickup {
        id,
        generation,
        right: button == 1,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::Stack;

    #[test]
    fn snapshot_and_pickup_round_trip() {
        let snapshot = Snapshot {
            generation: 42,
            slots: vec![Slot {
                id: "packs:back".into(),
                x: 77,
                y: -12,
                empty_sprite: Some("packs:slot/backpack".into()),
                stack: Some(Stack::new(1, 3)),
            }],
        };
        assert_eq!(
            decode_snapshot(&encode_snapshot(&snapshot).unwrap()).unwrap(),
            snapshot
        );
        let click = Pickup {
            id: "packs:back".into(),
            generation: 42,
            right: true,
        };
        assert_eq!(
            decode_pickup(&encode_pickup(&click).unwrap()).unwrap(),
            click
        );
    }

    #[test]
    fn an_oversized_stack_leaves_out_only_its_own_slot() {
        let slot = |id: &str, bytes: usize| {
            let mut stack = Stack::new(1, 1);
            stack.added.push((
                0,
                crate::item::Component::Nbt(horizon_core::nbt::Tag::ByteArray(vec![0; bytes])),
            ));
            Slot {
                id: id.into(),
                x: 0,
                y: 0,
                empty_sprite: None,
                stack: Some(stack),
            }
        };
        let slots = vec![
            slot("packs:a", 700_000),
            slot("packs:b", 700_000),
            slot("packs:c", 10),
        ];
        let fits = fitting(&slots);
        assert_eq!(fits, [true, false, true]);
        let kept = slots
            .into_iter()
            .zip(fits)
            .filter_map(|(slot, fits)| fits.then_some(slot))
            .collect();
        assert!(
            encode_snapshot(&Snapshot {
                generation: 0,
                slots: kept
            })
            .is_ok()
        );
    }

    #[test]
    fn packets_refuse_oversized_or_malformed_data() {
        let click = Pickup {
            generation: 0,
            id: "x".repeat(257),
            right: false,
        };
        assert!(encode_pickup(&click).is_err());
        let click = Pickup {
            generation: 0,
            id: "packs:back".into(),
            right: false,
        };
        let mut bytes = encode_pickup(&click).unwrap();
        bytes.push(0);
        assert!(decode_pickup(&bytes).is_err());
        assert!(decode_snapshot(&[0, 0xff, 0xff, 0xff, 0xff, 0x07]).is_err());
        assert!(
            encode_snapshot(&Snapshot {
                generation: 0,
                slots: vec![
                    Slot {
                        id: "packs:back".into(),
                        x: 0,
                        y: 0,
                        empty_sprite: None,
                        stack: None,
                    };
                    MAX_SLOTS + 1
                ]
            })
            .is_err()
        );
    }
}
