//! `level.regenerate_chunks`: chunks of the level in place generated again from its own generator and seed, on the
//! server thread, and put where the resident ones stand.
use super::Game;
use horizon_client::streaming::{ChunkGenerator, Proto};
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
        let wanted: BTreeSet<(i32, i32)> = chunks.iter().map(|&[x, z]| (x, z)).collect();
        if wanted.len() > REGEN_MAX {
            return Err(RegenRefusal::TooManyChunks {
                asked: wanted.len().min(u32::MAX as usize) as u32,
                max: REGEN_MAX as u32,
            });
        }
        if wanted.iter().any(|k| !self.world.chunks.contains_key(k)) {
            return Err(RegenRefusal::NotLoaded);
        }
        let terrain = self.end.locator().ok_or(RegenRefusal::NoGenerator)?;
        if wanted.is_empty() {
            return Ok(0);
        }
        let mut worker = terrain.worker();
        let mut protos: HashMap<(i32, i32), Proto> = HashMap::new();
        for &(x, z) in &wanted {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let key = (x + dx, z + dz);
                    protos
                        .entry(key)
                        .or_insert_with(|| terrain.proto(&mut worker, key.0, key.1));
                }
            }
        }
        for &(x, z) in &wanted {
            let keys: Vec<(i32, i32)> = (-1..=1)
                .flat_map(|dz| (-1..=1).map(move |dx| (x + dx, z + dz)))
                .collect();
            let mut region: [Proto; 9] = std::array::from_fn(|i| {
                std::mem::replace(
                    protos.get_mut(&keys[i]).expect("ring generated"),
                    Box::new(()),
                )
            });
            terrain.decorate(&mut worker, &mut region);
            for (key, proto) in keys.into_iter().zip(region) {
                protos.insert(key, proto);
            }
        }
        let mut replaced = 0;
        for key in wanted {
            let chunk = terrain.finish(protos.remove(&key).expect("generated"));
            self.streaming.replace_regenerated(&mut self.world, chunk);
            replaced += 1;
        }
        Ok(replaced)
    }
}
