use horizon_chunk_codec::{
    BlockMap, ChunkCodec, MAX_MAP_BYTES, NameMap, TableResolver, table_snapshots,
};
use horizon_chunk_store::vfs::{Vfs, read_exact_at};
use horizon_client_lib::save::BackendContext;
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const BLOCKS_PREFIX: &str = "reg.blocks";
const BIOMES_PREFIX: &str = "reg.biomes";
const FLUIDS_PREFIX: &str = "reg.fluids";

#[derive(Default)]
struct SavedSet {
    blocks: HashSet<u64>,
    biomes: HashSet<u64>,
    fluids: HashSet<u64>,
}

/// Persists and resolves the block, biome, and fluid table maps kept beside a
/// native dimension's sector store as flat regular files inside `chunks.horizon/`
/// (`reg.{blocks,biomes,fluids}.<hash>.bin`).
pub(crate) struct RegistryStore {
    vfs: Arc<dyn Vfs>,
    root: PathBuf,
    read_only: bool,
    saved: Mutex<SavedSet>,
}

impl RegistryStore {
    pub(crate) fn new(vfs: Arc<dyn Vfs>, store_root: &Path, read_only: bool) -> Self {
        Self {
            vfs,
            root: store_root.to_path_buf(),
            read_only,
            saved: Mutex::default(),
        }
    }

    /// Ensure the active block, biome, and fluid table maps for `context` are
    /// durably stored before any native record referencing their hashes is published.
    pub(crate) fn ensure_saved(
        &self,
        codec: &ChunkCodec,
        context: &BackendContext<'_>,
    ) -> io::Result<()> {
        if self.read_only {
            return Err(io::Error::new(
                io::ErrorKind::ReadOnlyFilesystem,
                "cannot write registry maps to a read-only native store",
            ));
        }
        let [blocks_hash, biomes_hash, fluids_hash] = codec.table_hashes(context)?;
        {
            let saved = self.saved.lock().unwrap();
            if saved.blocks.contains(&blocks_hash)
                && saved.biomes.contains(&biomes_hash)
                && saved.fluids.contains(&fluids_hash)
            {
                return Ok(());
            }
        }
        let snapshots = table_snapshots(context)?;
        let mut saved = self.saved.lock().unwrap();
        if !saved.blocks.contains(&snapshots.blocks.0) {
            self.persist_map(
                BLOCKS_PREFIX,
                snapshots.blocks.0,
                &snapshots.blocks.1,
                |bytes| {
                    let map = BlockMap::decode(bytes)?;
                    check_hash(map.hash(), snapshots.blocks.0, "block registry map")
                },
            )?;
            saved.blocks.insert(snapshots.blocks.0);
        }
        if !saved.biomes.contains(&snapshots.biomes.0) {
            self.persist_map(
                BIOMES_PREFIX,
                snapshots.biomes.0,
                &snapshots.biomes.1,
                |bytes| {
                    let map = NameMap::decode(bytes)?;
                    check_hash(map.hash(), snapshots.biomes.0, "biome table map")
                },
            )?;
            saved.biomes.insert(snapshots.biomes.0);
        }
        if !saved.fluids.contains(&snapshots.fluids.0) {
            self.persist_map(
                FLUIDS_PREFIX,
                snapshots.fluids.0,
                &snapshots.fluids.1,
                |bytes| {
                    let map = NameMap::decode(bytes)?;
                    check_hash(map.hash(), snapshots.fluids.0, "fluid table map")
                },
            )?;
            saved.fluids.insert(snapshots.fluids.0);
        }
        Ok(())
    }

    fn persist_map(
        &self,
        prefix: &str,
        hash: u64,
        bytes: &[u8],
        verify: impl FnOnce(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let name = map_file_name(prefix, hash);
        let target = self.root.join(&name);
        if let Some(existing) = self.read_file(&target)? {
            verify(&existing)?;
            self.vfs.sync_existing_file_names(&self.root)?;
            return Ok(());
        }
        // A map the reader refuses would leave every chunk saved with it unreadable.
        verify(bytes)?;
        self.vfs.create_dir_all_durable(&self.root)?;
        let temporary = self.root.join(format!(".{name}.tmp"));
        match self.vfs.remove(&temporary) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let file = self.vfs.create_new(&temporary)?;
        let write_result = (|| -> io::Result<()> {
            file.write_at(bytes, 0)?;
            file.sync()?;
            Ok(())
        })();
        drop(file);
        if let Err(error) = write_result {
            let _ = self.vfs.remove(&temporary);
            return Err(error);
        }
        if let Err(error) = self.vfs.rename(&temporary, &target) {
            let _ = self.vfs.remove(&temporary);
            return Err(error);
        }
        self.vfs.sync_dir(&self.root)?;
        Ok(())
    }

    fn read_file(&self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        let file = match self.vfs.open_read_only(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let raw_len = file.len()?;
        if raw_len > MAX_MAP_BYTES as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "registry map exceeds size limit",
            ));
        }
        let mut bytes = vec![0; raw_len as usize];
        read_exact_at(&*file, &mut bytes, 0)?;
        Ok(Some(bytes))
    }

    fn map_path(&self, prefix: &str, hash: u64) -> PathBuf {
        self.root.join(map_file_name(prefix, hash))
    }
}

impl TableResolver for RegistryStore {
    fn blocks(&self, hash: u64) -> io::Result<Option<BlockMap>> {
        let path = self.map_path(BLOCKS_PREFIX, hash);
        let Some(bytes) = self.read_file(&path)? else {
            return Ok(None);
        };
        let map = BlockMap::decode(&bytes)?;
        check_hash(map.hash(), hash, "block registry map")?;
        Ok(Some(map))
    }

    fn biomes(&self, hash: u64) -> io::Result<Option<NameMap>> {
        let path = self.map_path(BIOMES_PREFIX, hash);
        let Some(bytes) = self.read_file(&path)? else {
            return Ok(None);
        };
        let map = NameMap::decode(&bytes)?;
        check_hash(map.hash(), hash, "biome table map")?;
        Ok(Some(map))
    }

    fn fluids(&self, hash: u64) -> io::Result<Option<NameMap>> {
        let path = self.map_path(FLUIDS_PREFIX, hash);
        let Some(bytes) = self.read_file(&path)? else {
            return Ok(None);
        };
        let map = NameMap::decode(&bytes)?;
        check_hash(map.hash(), hash, "fluid table map")?;
        Ok(Some(map))
    }
}

fn map_file_name(prefix: &str, hash: u64) -> String {
    format!("{prefix}.{hash:016x}.bin")
}

fn check_hash(actual: u64, expected: u64, what: &str) -> io::Result<()> {
    if actual != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{what} hash {actual:016x} disagrees with file name {expected:016x}"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_chunk_store::vfs::{RealVfs, SyncMode};
    use horizon_world::fluid::FluidKind;

    #[test]
    fn a_map_its_reader_refuses_is_not_written() {
        let root = tempfile::tempdir().unwrap();
        let store = RegistryStore::new(Arc::new(RealVfs::new(SyncMode::Full)), root.path(), false);
        let refuse = |_: &[u8]| Err(io::Error::other("too many entries"));
        let error = store.persist_map(FLUIDS_PREFIX, 1, b"map", refuse);
        assert_eq!(error.unwrap_err().to_string(), "too many entries");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
        let same = |bytes: &[u8]| {
            assert_eq!(bytes, b"map");
            Ok(())
        };
        store.persist_map(FLUIDS_PREFIX, 1, b"map", same).unwrap();
        assert!(store.map_path(FLUIDS_PREFIX, 1).exists());
    }

    /// A fluid table as 32,768 mod fluids make it, saved in one session and read in the next. It is
    /// encoded here because registering that many fluids would reach every other test.
    #[test]
    fn a_fluid_table_past_65536_names_is_read_by_the_next_session() {
        fn varint(out: &mut Vec<u8>, mut value: usize) {
            while value >= 0x80 {
                out.push(value as u8 | 0x80);
                value >>= 7;
            }
            out.push(value as u8);
        }
        let mut names: Vec<String> = FluidKind::ALL.map(|kind| kind.name().into()).into();
        names.extend(
            (0..1 << 15).flat_map(|i| [format!("test:f{i}"), format!("test:flowing_f{i}")]),
        );
        assert!(names.len() > 1 << 16);
        let mut body = Vec::new();
        varint(&mut body, names.len());
        for name in &names {
            varint(&mut body, name.len());
            body.extend_from_slice(name.as_bytes());
        }
        let hash = xxhash_rust::xxh3::xxh3_64(&body);
        let mut bytes = b"HZNAMMP1".to_vec();
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&hash.to_le_bytes());
        bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&body);

        let root = tempfile::tempdir().unwrap();
        let session =
            || RegistryStore::new(Arc::new(RealVfs::new(SyncMode::Full)), root.path(), false);
        let verify =
            |bytes: &[u8]| check_hash(NameMap::decode(bytes)?.hash(), hash, "fluid table map");
        session()
            .persist_map(FLUIDS_PREFIX, hash, &bytes, verify)
            .unwrap();
        let next = session();
        let read = next.fluids(hash).unwrap().unwrap();
        assert!(read.names().iter().map(|name| &**name).eq(names));
        // Saving with the same table again accepts the file that is there.
        next.persist_map(FLUIDS_PREFIX, hash, &bytes, verify)
            .unwrap();
    }
}
