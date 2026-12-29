//! `level.regenerate_chunks`: chunks of the level in place generated again from its own generator and seed, on the
//! server thread, and put where the resident ones stand.
use super::Game;
use horizon_client::{
    chunk::Chunk,
    streaming::{ChunkGenerator, Proto},
    world::World,
};
use mod_api::{LevelRef, RegenRefusal};
use std::collections::{BTreeSet, HashMap};

/// The most chunks one call regenerates: each needs its ring generated too, all on the server thread.
pub(super) const REGEN_MAX: usize = 64;

impl Game<'_> {
    /// Generate each loaded chunk of `chunks` again (terrain, then decoration over its 3x3, which may spill into the
    /// ring but not past it), replace the resident column with the result and return how many were replaced.
    /// Refused whole, before any chunk changes, by [`RegenRefusal`].
    pub(super) fn level_regenerate_chunks(
        &mut self,
        level: LevelRef,
        chunks: &[[i32; 2]],
    ) -> Result<u32, RegenRefusal> {
        use mod_api::LevelReadError;
        if !self.is_logical_server() {
            return Err(RegenRefusal::Client);
        }
        match self.native_level_world_result(level) {
            Err(LevelReadError::Unavailable) => return Err(RegenRefusal::Client),
            Err(_) => return Err(RegenRefusal::Stale),
            Ok(_) if level.dimension() != self.dim.key() => return Err(RegenRefusal::NotInPlace),
            Ok(_) => {}
        }
        regenerate(
            &mut self.world,
            chunks,
            self.end.locator().as_deref(),
            |world, chunk| self.streaming.replace_regenerated(world, chunk),
        )
    }
}

fn regenerate(
    world: &mut World,
    chunks: &[[i32; 2]],
    terrain: Option<&impl ChunkGenerator>,
    mut replace: impl FnMut(&mut World, Chunk),
) -> Result<u32, RegenRefusal> {
    let wanted: BTreeSet<_> = chunks
        .iter()
        .map(|&[x, z]| world.chunks.canonical((x, z)))
        .collect();
    if wanted.len() > REGEN_MAX {
        return Err(RegenRefusal::TooManyChunks {
            asked: wanted.len().min(u32::MAX as usize) as u32,
            max: REGEN_MAX as u32,
        });
    }
    if wanted.iter().any(|k| !world.chunks.contains_key(k)) {
        return Err(RegenRefusal::NotLoaded);
    }
    let terrain = terrain.ok_or(RegenRefusal::NoGenerator)?;
    if wanted.is_empty() {
        return Ok(0);
    }
    let mut worker = terrain.worker();
    let mut protos: HashMap<(i32, i32), Proto> = HashMap::new();
    // Decoration needs the stored neighbours in row-major order, even across an aliased edge.
    let ring = |(x, z): (i32, i32)| -> [(i32, i32); 9] {
        std::array::from_fn(|i| {
            let i = i as i32;
            world.chunks.canonical((x + (i % 3 - 1), z + (i / 3 - 1)))
        })
    };
    for &center in &wanted {
        for key in ring(center) {
            protos
                .entry(key)
                .or_insert_with(|| terrain.proto(&mut worker, key.0, key.1));
        }
    }
    if protos.values().any(|proto| !terrain.generated(proto)) {
        return Err(RegenRefusal::NoGenerator);
    }
    for &center in &wanted {
        let keys = ring(center);
        let mut region: [Proto; 9] = std::array::from_fn(|_| Box::new(()) as Proto);
        for (slot, key) in region.iter_mut().zip(keys) {
            // A ring that folds onto itself cannot supply nine distinct columns.
            *slot = protos.remove(&key).ok_or(RegenRefusal::NoGenerator)?;
        }
        terrain.decorate(&mut worker, &mut region);
        if terrain.decorates() && !terrain.is_decorated(&region[4]) {
            return Err(RegenRefusal::NoGenerator);
        }
        for (key, proto) in keys.into_iter().zip(region) {
            protos.insert(key, proto);
        }
    }
    let mut replaced = 0;
    for key in wanted {
        let chunk = terrain.finish(protos.remove(&key).expect("generated"));
        replace(world, chunk);
        replaced += 1;
    }
    Ok(replaced)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::chunk_alias::{LevelAlias, RepeatX};
    use horizon_world::registry::BlockStateId;
    use std::sync::Arc;

    enum Terrain {
        Ready,
        Failed((i32, i32)),
        Undecorated,
    }

    impl ChunkGenerator for Terrain {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
            Box::new((x, z))
        }
        fn generated(&self, proto: &Proto) -> bool {
            !matches!(self, Self::Failed(pos) if proto.downcast_ref() == Some(pos))
        }
        fn decorates(&self) -> bool {
            true
        }
        fn is_decorated(&self, _: &Proto) -> bool {
            !matches!(self, Self::Undecorated)
        }
        fn finish(&self, proto: Proto) -> Chunk {
            let (x, z) = *proto.downcast::<(i32, i32)>().unwrap();
            Chunk::empty(x, z)
        }
    }

    fn install(world: &mut World, chunk: Chunk) {
        world.chunks.insert((chunk.x, chunk.z), Arc::new(chunk));
    }

    #[test]
    fn a_failed_target_or_neighbour_leaves_the_whole_batch_in_place() {
        let mut world = World::new(BlockStateId(0), 0);
        let first = Arc::new(Chunk::empty(0, 0));
        let second = Arc::new(Chunk::empty(4, 0));
        world.chunks.insert((0, 0), first.clone());
        world.chunks.insert((4, 0), second.clone());
        for terrain in [
            Terrain::Failed((4, 0)),
            Terrain::Failed((5, 1)),
            Terrain::Undecorated,
        ] {
            let result = regenerate(&mut world, &[[0, 0], [4, 0]], Some(&terrain), install);
            assert!(Arc::ptr_eq(&first, &world.chunks[&(0, 0)]));
            assert!(Arc::ptr_eq(&second, &world.chunks[&(4, 0)]));
            assert_eq!(result, Err(RegenRefusal::NoGenerator));
        }
    }

    #[test]
    fn regeneration_counts_a_stored_chunk_once_and_uses_its_stored_neighbours() {
        let mut world = World::new(BlockStateId(0), 0);
        world.set_alias(LevelAlias::new(Some(Arc::new(RepeatX(64)))));
        install(&mut world, Chunk::empty(0, 0));
        let chunks = [[0, 0], [64, 0]];
        assert_eq!(
            regenerate(&mut world, &chunks, Some(&Terrain::Ready), install),
            Ok(1)
        );
        assert_eq!(world.chunks[&(64, 0)].x, 0);
        let terrain = Terrain::Failed((63, 0));
        assert_eq!(
            regenerate(&mut world, &chunks, Some(&terrain), install),
            Err(RegenRefusal::NoGenerator)
        );
    }
}
