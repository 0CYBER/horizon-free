// Both cullers keep their type declarations in place for the native mod scanner.
const MAX_SNAPSHOT_CHUNKS: i64 = 4_096;

impl OcclusionSnapshot {
    fn capture(
        world: &World,
        bounds: ChunkBounds,
        cache: &mut Option<Arc<[bool]>>,
        facts: &BlockFacts,
    ) -> Arc<Self> {
        let mut snapshot = Self {
            chunks: Vec::new(),
            ghosts: Arc::clone(&world.ghosts),
            opaque_states: snapshot::opaque_states(cache, facts),
        };
        snapshot.refresh_chunks(world, bounds);
        Arc::new(snapshot)
    }

    fn refresh_chunks(&mut self, world: &World, bounds: ChunkBounds) {
        snapshot::refresh(
            &mut self.chunks,
            &mut self.ghosts,
            world,
            bounds.min_x..=bounds.max_x,
            bounds.min_z..=bounds.max_z,
        );
    }

    fn opaque<const GHOSTS: bool>(&self, pos: [i32; 3], slot: &mut snapshot::ChunkSlot) -> bool {
        let Some(chunk) = slot.get(&self.chunks, snapshot::chunk_key(pos)) else {
            return false;
        };
        snapshot::opaque::<GHOSTS>(pos, chunk, &self.ghosts, &self.opaque_states)
    }
}

#[cfg(test)]
fn wall(hole: Option<[i32; 3]>) -> (Arc<OcclusionSnapshot>, Vec<Arc<Chunk>>) {
    let (chunks, live) = snapshot::wall(hole);
    (
        Arc::new(OcclusionSnapshot {
            chunks,
            ghosts: Default::default(),
            opaque_states: Arc::from([false, true]),
        }),
        live,
    )
}
