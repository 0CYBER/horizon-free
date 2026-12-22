use crate::{invalid, parse_nbt};
use horizon_core::nbt::NamedTag;
use std::io;

pub(crate) const VERSION: u8 = 1;
pub(crate) const FLAG_LIT: u8 = 1;
pub(crate) const FLAG_DELTA: u8 = 2;
pub(crate) const MIN_TICK_BYTES: usize = 18;
pub(crate) const MAX_TICKS: usize = 1 << 20;

pub(crate) struct Reader<'a>(pub(crate) &'a [u8]);

impl<'a> Reader<'a> {
    pub(crate) fn take(&mut self, count: usize) -> io::Result<&'a [u8]> {
        let (head, tail) = self
            .0
            .split_at_checked(count)
            .ok_or_else(|| invalid("truncated native record"))?;
        self.0 = tail;
        Ok(head)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let (head, tail) = self
            .0
            .split_first_chunk::<N>()
            .ok_or_else(|| invalid("truncated native record"))?;
        self.0 = tail;
        Ok(*head)
    }

    pub(crate) fn byte(&mut self) -> io::Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    pub(crate) fn varint(&mut self) -> io::Result<u32> {
        let mut value = 0;
        for shift in (0..=28).step_by(7) {
            let byte = self.byte()?;
            if shift == 28 && byte > 0x0f {
                break;
            }
            value |= u32::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                if shift != 0 && byte == 0 {
                    break;
                }
                return Ok(value);
            }
        }
        Err(invalid("invalid native varint"))
    }

    pub(crate) fn tick_count(&mut self) -> io::Result<usize> {
        let count = self.varint()? as usize;
        if count > MAX_TICKS || count > self.0.len() / MIN_TICK_BYTES {
            return Err(invalid("invalid native tick count"));
        }
        Ok(count)
    }

    pub(crate) fn nbt(&mut self) -> io::Result<NamedTag> {
        let len = u32::from_le_bytes(self.array()?) as usize;
        let bytes = self.take(len)?;
        if !self.0.is_empty() {
            return Err(invalid("trailing bytes after native chunk payload"));
        }
        parse_nbt(bytes)
    }
}

pub(crate) struct Header<'a> {
    pub(crate) lit: bool,
    pub(crate) x: i32,
    pub(crate) z: i32,
    pub(crate) states: usize,
    pub(crate) first: i32,
    pub(crate) count: usize,
    pub(crate) hashes: [u64; 3],
    pub(crate) stamp: u64,
    pub(crate) mask: Option<&'a [u8]>,
}

impl<'a> Header<'a> {
    pub(crate) fn require_base(&self) -> io::Result<()> {
        if self.mask.is_some() {
            return Err(invalid("native delta requires a full base"));
        }
        Ok(())
    }

    pub(crate) fn mask_for(&self, base: &Header<'_>) -> io::Result<Option<&'a [u8]>> {
        let mask = self
            .mask
            .ok_or_else(|| invalid("expected a native delta"))?;
        if self.stamp != base.stamp {
            return Ok(None);
        }
        if self.states != base.states || self.hashes != base.hashes {
            return Err(invalid("native delta ID tables differ from its base"));
        }
        if (self.x, self.z, self.first, self.count, self.lit)
            != (base.x, base.z, base.first, base.count, base.lit)
        {
            return Err(invalid(
                "native delta layout, lighting or position differs from its base",
            ));
        }
        Ok(Some(mask))
    }

    pub(crate) fn split(payload: &'a [u8]) -> io::Result<(Self, Reader<'a>, Reader<'a>)> {
        let mut reader = Reader(payload);
        if reader.byte()? != VERSION {
            return Err(invalid("unsupported native chunk version"));
        }
        let flags = reader.byte()?;
        if flags & !(FLAG_LIT | FLAG_DELTA) != 0 {
            return Err(invalid("unknown native chunk flags"));
        }
        let x = i32::from_le_bytes(reader.array()?);
        let z = i32::from_le_bytes(reader.array()?);
        check_coords(x, z)?;
        let states = u32::from_le_bytes(reader.array()?) as usize;
        let stamp = u64::from_le_bytes(reader.array()?);
        let tail_at = u32::from_le_bytes(reader.array()?) as usize;
        let first = i32::from(i16::from_le_bytes(reader.array()?));
        let count = usize::from(reader.byte()?);
        let mut hashes = [0; 3];
        for hash in &mut hashes {
            *hash = u64::from_le_bytes(reader.array()?);
        }
        let mask = if flags & FLAG_DELTA != 0 {
            if stamp == 0 || count == 0 {
                return Err(invalid("native delta must name a base and a section range"));
            }
            let mask = reader.take(count.div_ceil(8))?;
            let used = count % 8;
            if used != 0 && mask[mask.len() - 1] >> used != 0 {
                return Err(invalid(
                    "native delta mask has bits outside the section range",
                ));
            }
            Some(mask)
        } else {
            None
        };
        let (sections, tail) = tail_at
            .checked_sub(payload.len() - reader.0.len())
            .and_then(|offset| reader.0.split_at_checked(offset))
            .ok_or_else(|| invalid("invalid native tick offset"))?;
        Ok((
            Self {
                lit: flags & FLAG_LIT != 0,
                x,
                z,
                states,
                first,
                count,
                hashes,
                stamp,
                mask,
            },
            Reader(sections),
            Reader(tail),
        ))
    }
}

pub(crate) fn check_coords(x: i32, z: i32) -> io::Result<()> {
    if x.checked_mul(16).is_none() || z.checked_mul(16).is_none() {
        return Err(invalid(
            "native chunk position outside block coordinate range",
        ));
    }
    Ok(())
}

pub(crate) fn rest(base: &[u8], delta: Option<&[u8]>) -> io::Result<NamedTag> {
    rest_at(base, delta, None)
}

pub(crate) fn rest_at(
    base: &[u8],
    delta: Option<&[u8]>,
    expected: Option<(i32, i32)>,
) -> io::Result<NamedTag> {
    let (header, _, mut tail) = Header::split(base)?;
    header.require_base()?;
    if let Some((x, z)) = expected
        && (header.x, header.z) != (x, z)
    {
        return Err(invalid(
            "native chunk header position disagrees with store key",
        ));
    }
    if let Some(delta) = delta {
        let (overlay, _, delta_tail) = Header::split(delta)?;
        if overlay.mask_for(&header)?.is_some() {
            tail = delta_tail;
        }
    }
    for _ in 0..2 {
        for _ in 0..tail.tick_count()? {
            tail.varint()?;
            tail.take(MIN_TICK_BYTES - 1)?;
        }
    }
    let tag = tail.nbt()?;
    if let Some((x, z)) = expected
        && (tag.tag.get("xPos") != Some(&horizon_core::nbt::Tag::Int(x))
            || tag.tag.get("zPos") != Some(&horizon_core::nbt::Tag::Int(z)))
    {
        return Err(invalid("native rest NBT disagrees with the chunk position"));
    }
    Ok(tag)
}

#[cfg(test)]
mod tests {
    use crate::{Codec, encode_tag, read_tag_with_delta};
    use horizon_core::nbt::{NamedTag, Tag};

    #[test]
    fn nbt_records_round_trip_without_chunk_feature() {
        let tag = NamedTag {
            name: Default::default(),
            tag: Tag::compound([("InhabitedTime", Tag::Long(4200))]),
        };
        for codec in [Codec::None, Codec::Lz4, Codec::default()] {
            let encoded = encode_tag(&tag, codec).unwrap();
            let decoded = read_tag_with_delta(&encoded, None).unwrap();
            assert_eq!(decoded, tag);
        }
    }
}
