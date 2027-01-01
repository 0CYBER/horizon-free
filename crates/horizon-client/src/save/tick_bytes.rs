//! A chunk record's NBT bytes with its scheduled ticks and sections written straight to them: a
//! freshly generated chunk has some hundred ticks, and a compound for each took longer to build,
//! write and free than the rest of the record's tree.
use super::section_nbt::{SECTIONS_DEPTH, named, write_sections};
use super::{Folder, Lists, NamedTag, Record, SavedTick, fluid_name, string};
use horizon_core::nbt::{self, Limits, RawEntry};
use horizon_world::region::RETAINED_DECODE_BYTES;
use std::{cell::Cell, io};

/// The tags of one tick's compound, itself included.
const TICK_NODES: usize = 7;

thread_local! {
    static BUFFERS: Cell<[Vec<u8>; 3]> =
        const { Cell::new([Vec::new(), Vec::new(), Vec::new()]) };
}

/// Give back the idle worker's tick list and record buffers.
pub(super) fn release_scratch() {
    BUFFERS.set(Default::default());
}

impl Record {
    /// Hands `then` the bytes [`Record::tag`] would be written as, with the tick lists last in the
    /// root compound; `None` for a record without a tag.
    pub(super) fn with_bytes<T>(
        &self,
        limits: Limits,
        folder: Folder,
        then: impl FnOnce(&[u8]) -> io::Result<T>,
    ) -> io::Result<Option<T>> {
        let [mut ticks, mut sections, mut bytes] = BUFFERS.take();
        ticks.clear();
        sections.clear();
        bytes.clear();
        let written = self.write_bytes(limits, folder, &mut ticks, &mut sections, &mut bytes)?;
        let result = written.then(|| then(&bytes)).transpose();
        BUFFERS.set([ticks, sections, bytes].map(|buffer| {
            if buffer.capacity() > RETAINED_DECODE_BYTES {
                Vec::new()
            } else {
                buffer
            }
        }));
        result
    }

    fn write_bytes(
        &self,
        limits: Limits,
        folder: Folder,
        ticks: &mut Vec<u8>,
        sections: &mut Vec<u8>,
        bytes: &mut Vec<u8>,
    ) -> io::Result<bool> {
        let mut nodes = 0;
        let mut section_tags = None;
        let tag = if let Record::Chunk(chunk, encoding, _) = self
            && let Some(tables) = encoding.tables.as_deref()
        {
            let (blocks, fluids) = chunk.saved.as_deref().map_or((&[][..], &[][..]), |e| {
                (&e.block_ticks[..], &e.fluid_ticks[..])
            });
            let name = |k: u32| tables.block_names.get(k as usize).cloned();
            nodes = write_list(ticks, "block_ticks", blocks, name)?
                + write_list(ticks, "fluid_ticks", fluids, fluid_name)?;
            section_tags = Some(write_sections(
                sections,
                chunk,
                &encoding.registry,
                &encoding.biomes,
                Some(tables),
                encoding.shape,
                encoding.section_palettes.as_ref(),
            )?);
            self.tag_with(Lists::Heightmaps)
        } else {
            self.tag()
        };
        let Some(tag) = tag else { return Ok(false) };
        // The limits hold for the record as a whole.
        let limits = Limits {
            max_bytes: limits.max_bytes.saturating_sub(ticks.len()),
            max_nodes: limits.max_nodes.saturating_sub(nodes),
            ..limits
        };
        match section_tags {
            Some(nodes) => nbt::write_named_around(
                &tag,
                RawEntry {
                    name: "sections",
                    bytes: sections,
                    nodes,
                    depth: SECTIONS_DEPTH,
                },
                limits,
                bytes,
            ),
            None if folder == Folder::Entities => crate::entity_nbt::write_entity_chunk_with_data(
                &tag,
                &self.entity_data(),
                limits,
                bytes,
            ),
            None => nbt::write_named_into(&tag, limits, bytes),
        }
        .map_err(invalid)?;
        if !ticks.is_empty() {
            let end = bytes.pop();
            debug_assert_eq!(end, Some(0), "the root compound's end");
            bytes.extend_from_slice(ticks);
            bytes.push(0);
        }
        Ok(true)
    }
}

fn invalid(error: nbt::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

/// `tick_list` as the entry `key` of a compound; returns how many tags it is.
fn write_list(
    out: &mut Vec<u8>,
    key: &str,
    ticks: &[SavedTick],
    name: impl Fn(u32) -> Option<String>,
) -> io::Result<usize> {
    named(out, 9, key);
    let header = out.len();
    out.extend_from_slice(&[0; 5]);
    let mut count = 0;
    // Ticks of one kind come in runs.
    let mut last = None;
    let mut kind_name = None;
    for tick in ticks {
        if last != Some(tick.kind.0) {
            last = Some(tick.kind.0);
            kind_name = name(tick.kind.0)
                .map(|name| {
                    let name = NamedTag {
                        name: "i".into(),
                        tag: string(&name),
                    };
                    nbt::write_named(&name, Limits::saved()).map_err(invalid)
                })
                .transpose()?;
        }
        let Some(kind_name) = &kind_name else {
            continue;
        };
        count += 1;
        out.extend_from_slice(kind_name);
        for (key, value) in [
            ("p", tick.priority as i32),
            ("t", tick.delay),
            ("x", tick.pos.x),
            ("y", tick.pos.y),
            ("z", tick.pos.z),
        ] {
            named(out, 3, key);
            out.extend_from_slice(&value.to_be_bytes());
        }
        out.push(0);
    }
    if count > 0 {
        let len = i32::try_from(count).map_err(io::Error::other)?;
        out[header] = 10;
        out[header + 1..header + 5].copy_from_slice(&len.to_be_bytes());
    }
    Ok(1 + count * TICK_NODES)
}
