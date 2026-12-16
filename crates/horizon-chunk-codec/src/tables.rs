use crate::{invalid, native::put_varint};
use horizon_client_lib::biome::Biomes;
use horizon_world::{
    fluid::{FluidKind, ModFluidType, with_mod_fluid_types},
    registry::{BlockRegistry, BlockStateId},
};
use std::{
    collections::HashMap,
    io,
    sync::{RwLock, Weak},
};
use xxhash_rust::xxh3::xxh3_64;

type CountedHash = (usize, u64);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct TableHashes {
    pub blocks: CountedHash,
    pub biomes: CountedHash,
    pub fluids: CountedHash,
}

#[derive(Default)]
pub(crate) struct TableCache {
    blocks: Option<(Weak<dyn Send + Sync>, CountedHash)>,
    biome_names: Vec<String>,
    biome_hash: u64,
    fluid_names: Vec<&'static str>,
    fluid_hash: u64,
}

impl TableCache {
    pub(crate) fn get(
        cache: &RwLock<Self>,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> io::Result<TableHashes> {
        let identity = registry.state_table_identity();
        {
            let cache = cache.read().unwrap();
            if let Some(hashes) =
                with_mod_fluid_types(|fluids| cache.cached(&identity, biomes, fluids))
            {
                return Ok(hashes);
            }
        }
        let mut cache = cache.write().unwrap();
        with_mod_fluid_types(|fluids| cache.refresh(registry, identity, biomes, fluids))
    }

    fn cached(
        &self,
        identity: &Weak<dyn Send + Sync>,
        biomes: &Biomes,
        fluids: &[&'static ModFluidType],
    ) -> Option<TableHashes> {
        let (previous, blocks) = self.blocks.as_ref()?;
        (Weak::ptr_eq(previous, identity) && self.biomes_match(biomes) && self.fluids_match(fluids))
            .then(|| self.hashes(*blocks))
    }

    fn refresh(
        &mut self,
        registry: &BlockRegistry,
        identity: Weak<dyn Send + Sync>,
        biomes: &Biomes,
        fluids: &[&'static ModFluidType],
    ) -> io::Result<TableHashes> {
        let blocks = match &self.blocks {
            Some((previous, hash)) if Weak::ptr_eq(previous, &identity) => *hash,
            _ => {
                let hash = blocks(registry);
                self.blocks = Some((identity, hash));
                hash
            }
        };
        if !self.biomes_match(biomes) {
            let names = biome_names(biomes)?;
            self.biome_hash = hash_names(&names);
            self.biome_names = names.into_iter().map(str::to_owned).collect();
        }
        if !self.fluids_match(fluids) {
            let names: Vec<_> = fluid_names(fluids).collect();
            self.fluid_hash = hash_names(&names);
            self.fluid_names = names;
        }
        Ok(self.hashes(blocks))
    }

    fn biomes_match(&self, biomes: &Biomes) -> bool {
        !self.biome_names.is_empty()
            && self.biome_names.len() == biomes.list.len()
            && biomes
                .list
                .iter()
                .zip(&self.biome_names)
                .enumerate()
                .all(|(id, (biome, name))| {
                    &biome.name == name && usize::from(biomes.id(name)) == id
                })
    }

    fn fluids_match(&self, fluids: &[&'static ModFluidType]) -> bool {
        self.fluid_names.iter().copied().eq(fluid_names(fluids))
    }

    fn hashes(&self, blocks: CountedHash) -> TableHashes {
        TableHashes {
            blocks,
            biomes: (self.biome_names.len(), self.biome_hash),
            fluids: (self.fluid_names.len(), self.fluid_hash),
        }
    }
}

/// Unseeded XXH3-64 of the prototype RegistryMap body. First come the state
/// count and interned string count, then the strings (UTF-8 byte length and
/// bytes), then one row per numeric state ID: interned block name, property
/// count and interned key/value pairs. All integers are unsigned LEB128.
/// Properties sort lexicographically by key then value; strings are interned
/// on first use visiting each row's name, then each key and value in order.
/// SaveTables derives block tick IDs from the same rows, counting consecutive
/// runs of a block name in state ID order.
pub(crate) fn blocks(registry: &BlockRegistry) -> (usize, u64) {
    let mut strings = Vec::new();
    let mut index = HashMap::new();
    let mut string_count = 0;
    let mut intern = |text: &str| {
        if let Some(&id) = index.get(text) {
            return id;
        }
        let id = string_count;
        string_count += 1;
        put_varint(&mut strings, text.len() as u32);
        strings.extend_from_slice(text.as_bytes());
        index.insert(text.to_owned(), id);
        id
    };
    let mut rows = Vec::new();
    let mut previous = None;
    let mut block_count = 0;
    for id in 0..registry.len() as u32 {
        let state = registry.state(BlockStateId(id)).expect("registry state");
        let name = state.name.as_str();
        if previous != Some(name) {
            previous = Some(name);
            block_count += 1;
        }
        put_varint(&mut rows, intern(name));
        // Property lists are a handful of pairs; keep the common case on the
        // stack and spill to a Vec only beyond it. Sorting `&str` pairs orders
        // exactly as the `&String` pairs did.
        let mut packed = [("", ""); 8];
        let mut count = 0usize;
        let mut spilled: Vec<(&str, &str)> = Vec::new();
        for (key, value) in &state.properties {
            if spilled.is_empty() && count < packed.len() {
                packed[count] = (key, value);
                count += 1;
                continue;
            }
            if spilled.is_empty() {
                spilled.extend_from_slice(&packed[..count]);
            }
            spilled.push((key, value));
        }
        let props: &mut [(&str, &str)] = if spilled.is_empty() {
            &mut packed[..count]
        } else {
            &mut spilled
        };
        props.sort_unstable();
        put_varint(&mut rows, props.len() as u32);
        for (key, value) in props.iter().copied() {
            put_varint(&mut rows, intern(key));
            put_varint(&mut rows, intern(value));
        }
    }
    let mut body = Vec::with_capacity(10 + strings.len() + rows.len());
    put_varint(&mut body, registry.len() as u32);
    put_varint(&mut body, string_count);
    body.extend(strings);
    body.extend(rows);
    (block_count, xxh3_64(&body))
}

fn biome_names(biomes: &Biomes) -> io::Result<Vec<&str>> {
    let mut names = biomes.registry_order();
    names.sort_unstable_by_key(|name| biomes.id(name));
    if names.is_empty()
        || names
            .iter()
            .enumerate()
            .any(|(id, name)| usize::from(biomes.id(name)) != id)
    {
        return Err(invalid("invalid biome ID table"));
    }
    Ok(names)
}

fn fluid_names<'a>(fluids: &'a [&'static ModFluidType]) -> impl Iterator<Item = &'static str> + 'a {
    FluidKind::ALL.into_iter().map(FluidKind::name).chain(
        fluids
            .iter()
            .flat_map(|fluid| [fluid.id.as_str(), fluid.flowing_id.as_str()]),
    )
}

fn hash_names(names: &[&str]) -> u64 {
    let mut body = Vec::new();
    put_varint(&mut body, names.len() as u32);
    for name in names {
        put_varint(&mut body, name.len() as u32);
        body.extend_from_slice(name.as_bytes());
    }
    xxh3_64(&body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_world::fluid::ModFluidRules;

    #[test]
    fn warm_fluid_names_detect_registration_and_replacement() {
        let fluid = |flowing_id: &str| -> &'static ModFluidType {
            Box::leak(Box::new(ModFluidType {
                id: "test:fluid".into(),
                flowing_id: flowing_id.into(),
                bucket: None,
                rules: ModFluidRules {
                    tick_delay: 5,
                    drop_off: 1,
                    slope_find_distance: 4,
                    converts_to_source: false,
                },
            }))
        };
        let first = [fluid("test:flowing_fluid")];
        let cache = TableCache {
            fluid_names: fluid_names(&first).collect(),
            ..TableCache::default()
        };
        assert!(cache.fluids_match(&first));
        assert!(!cache.fluids_match(&[]));
        assert!(!cache.fluids_match(&[fluid("test:other_flowing_fluid")]));
    }
}
