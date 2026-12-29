//! A structure template's file: the one way from a `.nbt` file, a data pack's or the world's own,
//! to its tag or its [`StructureTemplate`]. Vanilla reads these without a limit
//! (`NbtAccounter.unlimitedHeap`), and a few kilobytes of gzip can stand for gigabytes: millions of
//! tiny entities, or a long list of palettes that each repeat every block. So the stored and the
//! unpacked size are limited, and what the template takes once loaded is counted from the
//! unpacked bytes before anything is built.
use super::{StateTransforms, StructureTemplate};
use crate::{compression::Compression, datafix, registry::BlockRegistry};
use horizon_assets::resource_source::Resource;
use horizon_core::{
    nbt::{self, Cursor, Limits, NamedTag, Tag},
    prepared_files,
};
use std::{io, path::Path};

/// About the most memory one template may take loaded, as [`loaded_bytes`] counts it. The largest
/// in the published mods, the start of YUNG's Better Ocean Monuments with 607,824 blocks, takes
/// 59 % of it; vanilla's largest 3 %.
const MAX_LOADED_BYTES: usize = 512 << 20;

/// A template's unpacked file, known to be within the limits.
pub struct TemplateFile(Vec<u8>);

impl TemplateFile {
    /// The file at `path`, from the prepared data where that holds it.
    pub fn read(path: &Path) -> io::Result<Self> {
        let max = max_stored();
        let stored = prepared_files::read_head(path, max + 1)?;
        if stored.len() as u64 > max {
            return Err(invalid("the file is too large"));
        }
        Self::unpack(&stored)
    }

    /// A data pack's or a mod's file.
    pub fn of(resource: &Resource) -> io::Result<Self> {
        Self::unpack(&resource.read_limited(max_stored())?)
    }

    fn unpack(stored: &[u8]) -> io::Result<Self> {
        Self::checked(Compression::Gzip.decode(stored, Limits::templates().max_bytes)?)
    }

    fn checked(raw: Vec<u8>) -> io::Result<Self> {
        let bytes = loaded_bytes(&raw).map_err(invalid)?;
        if bytes > MAX_LOADED_BYTES {
            return Err(invalid(format!(
                "loaded, it would take about {} MiB, more than the {} MiB a structure template may",
                bytes >> 20,
                MAX_LOADED_BYTES >> 20
            )));
        }
        Ok(Self(raw))
    }

    /// The file a template saved as `tag` gets; an error when it could not be read again.
    pub fn save(tag: &NamedTag) -> io::Result<Self> {
        Self::checked(nbt::write_named(tag, Limits::templates()).map_err(invalid)?)
    }

    /// Retain the supplied traversal when saving a captured template. The
    /// file must pass the same size and expansion checks as any other save.
    pub fn save_ordered(tag: &NamedTag, order: &dyn nbt::WriteOrder) -> io::Result<Self> {
        let mut bytes = Vec::new();
        nbt::write_named_ordered_into(tag, Limits::templates(), &mut bytes, order)
            .map_err(invalid)?;
        Self::checked(bytes)
    }

    /// The bytes to store.
    pub fn stored(&self) -> io::Result<Vec<u8>> {
        Compression::Gzip.encode(&self.0)
    }

    /// Its tag, upgraded to this version.
    pub fn tag(&self) -> io::Result<Tag> {
        let (mut named, _) = nbt::read_named(&self.0, Limits::templates()).map_err(invalid)?;
        datafix::update_structure(&mut named.tag);
        Ok(named.tag)
    }

    /// Only the entity list needs history for the copies made when placing
    /// a cached template. The block and palette trees can be very large.
    pub fn tag_with_entity_order(&self) -> io::Result<(Tag, nbt::SavedOrder)> {
        let field = nbt::JavaString::from("entities");
        let (mut named, order, _) =
            nbt::read_named_with_field_order(&self.0, Limits::templates(), &field.0)
                .map_err(invalid)?;
        datafix::update_structure(&mut named.tag);
        Ok((named.tag, order.child(&field).clone()))
    }

    /// Its template, upgraded to this version, without building the tag.
    pub fn template(
        &self,
        registry: &BlockRegistry,
        transforms: &StateTransforms,
    ) -> io::Result<StructureTemplate> {
        StructureTemplate::from_bytes_upgraded(&self.0, Limits::templates(), registry, transforms)
            .map_err(invalid)
    }
}

/// Says why template `id` was not read; a missing file is no error (`getOrCreate`).
pub fn log_refusal(id: &str, error: &io::Error) {
    if error.kind() != io::ErrorKind::NotFound {
        log::warn!("Horizon: structure template {id} was not read: {error}");
    }
}

fn max_stored() -> u64 {
    Limits::templates().max_stored_bytes() as u64
}

fn invalid(error: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

/// About the memory the template in `raw` takes at its largest: its tag; every block with its data
/// once for each palette, since each keeps its own list; and every entity once more, with the
/// fields placing it adds. Builds nothing.
fn loaded_bytes(raw: &[u8]) -> Result<usize, nbt::Error> {
    const BLOCK: usize = 64;
    const ENTITY: usize = 512;
    let Some(mut file) = Cursor::file(raw, Limits::templates())? else {
        return Ok(0);
    };
    let (mut palettes, mut blocks, mut entities) = (1, 0usize, 0usize);
    while let Some((key, id)) = file.next_key()? {
        if id != 9 {
            file.skip(id, 1)?;
            continue;
        }
        let start = file.tree_bytes();
        let (element, len) = file.list(1)?;
        if element == 10 && key.is("blocks") {
            blocks = blocks.saturating_add(len * BLOCK);
            for _ in 0..len {
                file.compound(2)?;
                while let Some((key, id)) = file.next_key()? {
                    let start = file.tree_bytes();
                    file.skip(id, 3)?;
                    // The empty name wraps a whole element (`ListTag.addAndUnwrap`).
                    if key.is("nbt") || key.is_empty() {
                        blocks = blocks.saturating_add(file.tree_bytes() - start);
                    }
                }
            }
            continue;
        }
        for _ in 0..len {
            file.skip(element, 2)?;
        }
        if key.is("palettes") {
            palettes = palettes.max(len);
        } else if key.is("entities") {
            entities = entities.saturating_add(len * ENTITY + file.tree_bytes() - start);
        }
    }
    Ok(blocks
        .saturating_mul(palettes)
        .saturating_add(entities)
        .saturating_add(file.tree_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: usize = 1 << 20;

    fn ints(values: [i32; 3]) -> Tag {
        Tag::List(values.map(Tag::Int).to_vec())
    }

    fn stored(lists: Vec<(&str, Vec<Tag>)>) -> Vec<u8> {
        let lists = lists.into_iter().map(|(key, list)| (key, Tag::List(list)));
        let named = NamedTag {
            name: "".into(),
            tag: Tag::compound([("size", ints([1, 1, 1]))].into_iter().chain(lists)),
        };
        let raw = nbt::write_named(&named, Limits::templates()).unwrap();
        Compression::Gzip.encode(&raw).unwrap()
    }

    fn block(nbt: Option<Tag>) -> Tag {
        let fields = [("pos", ints([0; 3])), ("state", Tag::Int(0))];
        Tag::compound(fields.into_iter().chain(nbt.map(|nbt| ("nbt", nbt))))
    }

    /// Small files that would take gigabytes are refused from their unpacked bytes: too many
    /// entities, palettes that each repeat every block, and block data repeated the same way.
    #[test]
    fn a_small_file_that_loads_into_gigabytes_is_refused() {
        let palette = Tag::List(Vec::new());
        let empty = || Tag::Compound(Default::default());
        let entity = Tag::compound([("nbt", empty())]);
        let text = Tag::compound([("text", Tag::String("a".repeat(60_000).as_str().into()))]);
        for lists in [
            vec![("entities", vec![entity; 1 << 20])],
            vec![
                ("blocks", vec![block(None); 1000]),
                ("palettes", vec![palette.clone(); 10_000]),
            ],
            vec![
                ("blocks", vec![block(Some(text))]),
                ("palettes", vec![palette; 10_000]),
            ],
        ] {
            let stored = stored(lists);
            assert!(stored.len() < MIB / 2, "{} bytes stored", stored.len());
            let error = TemplateFile::unpack(&stored).err().unwrap().to_string();
            assert!(error.contains("more than the 512 MiB"), "{error}");
        }
    }

    /// As many blocks as the largest template in the published mods has.
    #[test]
    fn the_largest_published_template_fits() {
        let stored = stored(vec![
            ("blocks", vec![block(None); 607_824]),
            ("palette", vec![Tag::Compound(Default::default())]),
        ]);
        let file = TemplateFile::unpack(&stored).unwrap();
        let share = loaded_bytes(&file.0).unwrap() * 100 / MAX_LOADED_BYTES;
        assert!((40..70).contains(&share), "{share} % of the budget");
    }

    /// A file is given up on at the stored and at the unpacked limit, not read or unpacked whole.
    #[test]
    fn a_file_past_the_stored_or_unpacked_limit_is_refused() {
        let zeros = vec![0; Limits::templates().max_bytes + 1];
        let stored = Compression::Gzip.encode(&zeros).unwrap();
        assert!(TemplateFile::unpack(&stored).is_err());

        let path = std::env::temp_dir().join(format!("horizon-template-{}", std::process::id()));
        let sparse = std::fs::File::create(&path).unwrap();
        sparse.set_len(max_stored() + 1).unwrap();
        let read = TemplateFile::read(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(read.err().unwrap().to_string().contains("too large"));
    }
}
