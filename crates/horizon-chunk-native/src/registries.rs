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
        verify_existing: impl FnOnce(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let name = map_file_name(prefix, hash);
        let target = self.root.join(&name);
        if let Some(existing) = self.read_file(&target)? {
            verify_existing(&existing)?;
            self.vfs.sync_existing_file_names(&self.root)?;
            return Ok(());
        }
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
