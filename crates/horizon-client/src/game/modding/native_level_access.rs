//! Level access for native mods: chunks requested and held without sending them to anyone
//! (`level_request_chunk`), the time a saved chunk was last written, a backup before chunks are
//! erased and a loaded chunk's heightmaps.
use super::Game;
use super::native_level_refs::{calling_mod_owns, chunk_in_world};
use horizon_client::mod_chunk_tickets::TransientTicket;
use mod_api::{
    ChunkRef, ChunkRequestTicket, ChunkTicketState, Heightmap, LevelRef, TicketController,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

/// Chunk requests that wait for their mod at once.
const MAX_REQUESTS: usize = 1024;
/// The most regions one `level_delete_chunks_with_backup` copies files of.
const MAX_BACKUP_REGIONS: usize = 32;
/// The tag in the high bits of a request's ticket operation, so it never meets an operation a mod
/// names itself for `chunk_set_transient_forced`.
const OPERATION_TAG: u128 = 0x4348_4b52_5551 << 64;

/// One live chunk request.
#[derive(Clone, Copy)]
struct Request {
    level: LevelRef,
    chunk: (i32, i32),
    controller: TicketController,
    owner: Option<&'static str>,
    operation: u128,
    /// Whether a ticket was placed: false for a request that did not ask for generation and found
    /// no finished chunk in the save.
    held: bool,
}

impl Request {
    fn ticket(&self) -> TransientTicket {
        TransientTicket {
            controller: self.controller.slot(),
            operation: self.operation,
            chunk: self.chunk,
            natural_spawning: false,
        }
    }
}

thread_local! {
    /// The requests of the server thread, by id.
    static REQUESTS: RefCell<HashMap<u64, Request>> = RefCell::new(HashMap::new());
    static NEXT_REQUEST: Cell<u64> = const { Cell::new(1) };
}

impl Game<'_> {
    /// `chunk_heightmap`: the 256 column heights of a loaded chunk, `x + z * 16`.
    pub(super) fn chunk_heightmap(&self, chunk: ChunkRef, kind: Heightmap) -> Option<Vec<i16>> {
        let world = self.native_level_view_world(chunk.level())?;
        let [cx, cz] = chunk.pos();
        if !world.chunks.contains_key(&(cx, cz)) {
            return None;
        }
        let mut heights = Vec::with_capacity(256);
        for dz in 0..16 {
            for dx in 0..16 {
                let y = self.edit_height_in(world, kind, cx * 16 + dx, cz * 16 + dz);
                heights.push(y.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16);
            }
        }
        Some(heights)
    }

    /// The save folder of an open level, in place or parked.
    fn level_save_dir(&self, level: LevelRef) -> Option<&horizon_client::save::SaveDir> {
        self.native_level_world(level)?;
        if level.dimension() == self.dim.key() {
            return Some(&self.save);
        }
        self.levels
            .parked_save_of(level.dimension_id())
            .map(|save| &**save)
    }

    /// `level_saved_chunk_modified`: the storage backend's timestamp of the saved chunk.
    pub(super) fn level_saved_chunk_modified(&self, level: LevelRef, pos: [i32; 2]) -> Option<i64> {
        if !chunk_in_world(pos) {
            return None;
        }
        self.level_save_dir(level)?
            .saved_chunk_modified(pos[0], pos[1])
    }

    /// `level_delete_chunks_with_backup`: copy the files first, erase only when the copy worked.
    pub(super) fn level_delete_chunks_with_backup(
        &mut self,
        level: LevelRef,
        chunks: &[(i32, i32)],
    ) -> Option<usize> {
        if !self.level_in_place(level) || chunks.len() > 4096 {
            return None;
        }
        // The chunks `level_delete_chunks` would erase: the backup holds those and no others.
        let erasable: Vec<(i32, i32)> = chunks
            .iter()
            .copied()
            // On an aliased level a chunk's records are its stored chunk's.
            .map(|(x, z)| self.world.chunks.canonical((x, z)))
            .filter(|&(x, z)| {
                chunk_in_world([x, z])
                    && !self.world.chunks.contains_key(&(x, z))
                    && !self.streaming.is_commanded(x, z)
                    && !self.streaming.mod_holds(x, z)
                    && !self.chunk_owned_elsewhere((x, z))
            })
            .collect();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        if !erasable.is_empty() {
            let copied = self
                .save
                .back_up_chunks(&erasable, stamp, MAX_BACKUP_REGIONS);
            if let Err(error) = copied {
                log::warn!("Horizon: chunk backup before an erase failed: {error}");
                return None;
            }
        }
        self.level_delete_chunks(level, chunks)
    }

    /// `level_request_chunk`: hold the chunk `pos` for the calling mod without sending it.
    pub(super) fn level_request_chunk(
        &mut self,
        level: LevelRef,
        pos: [i32; 2],
        controller: TicketController,
        generate: bool,
    ) -> Option<ChunkRequestTicket> {
        if !self.is_logical_server() || !calling_mod_owns(controller) || !chunk_in_world(pos) {
            return None;
        }
        // A stale handle and a level the server has not opened both end here.
        self.native_level_streaming(level)?;
        if REQUESTS.with(|r| r.borrow().len()) >= MAX_REQUESTS {
            return None;
        }
        let id = NEXT_REQUEST.get();
        NEXT_REQUEST.set(id + 1);
        let chunk = (pos[0], pos[1]);
        let wanted = generate
            || self.chunk(level, pos).is_some()
            || self
                .level_save_dir(level)
                .is_some_and(|save| save.saved_chunk_is_full(chunk.0, chunk.1));
        let mut request = Request {
            level,
            chunk,
            controller,
            owner: mod_api::content::crash::current_native_mod(),
            operation: OPERATION_TAG | u128::from(id),
            held: false,
        };
        if wanted {
            let ticket = request.ticket();
            let chunk_ref = mod_api::__private::game::chunk_ref(level, pos);
            request.held = self
                .mod_ticket_streaming(chunk_ref, controller)?
                .set_transient_forced(ticket, controller.footprint(), true);
        }
        REQUESTS.with(|r| r.borrow_mut().insert(id, request));
        Some(ChunkRequestTicket::new(level, id))
    }

    /// The live request a handle names, for the mod that made it.
    fn chunk_request_of(&self, ticket: ChunkRequestTicket) -> Option<Request> {
        let request = REQUESTS.with(|r| r.borrow().get(&ticket.id()).copied())?;
        let owner = mod_api::content::crash::current_native_mod();
        (request.level == ticket.level()
            && self.level_handle_current(request.level)
            && (request.owner == owner))
            .then_some(request)
    }

    /// `chunk_request_ticket_state`.
    pub(super) fn chunk_request_ticket_state(
        &self,
        ticket: ChunkRequestTicket,
    ) -> Option<ChunkTicketState> {
        let request = self.chunk_request_of(ticket)?;
        if !self.is_logical_server() {
            return None;
        }
        if !request.held {
            return Some(ChunkTicketState::Absent);
        }
        let streaming = self.native_level_streaming(request.level)?;
        if !streaming.mod_tickets().holds_transient(&request.ticket()) {
            return None;
        }
        let loaded = self
            .chunk(request.level, [request.chunk.0, request.chunk.1])
            .is_some();
        Some(if loaded {
            ChunkTicketState::Ready
        } else {
            ChunkTicketState::Pending
        })
    }

    /// `chunk_request_ticket_release`.
    pub(super) fn chunk_request_ticket_release(&mut self, ticket: ChunkRequestTicket) -> bool {
        let Some(request) = self.chunk_request_of(ticket) else {
            return false;
        };
        REQUESTS.with(|r| r.borrow_mut().remove(&ticket.id()));
        if request.held {
            let chunk = mod_api::__private::game::chunk_ref(
                request.level,
                [request.chunk.0, request.chunk.1],
            );
            if let Some(streaming) = self.mod_ticket_streaming(chunk, request.controller) {
                streaming.set_transient_forced(
                    request.ticket(),
                    request.controller.footprint(),
                    false,
                );
            }
        }
        true
    }

    /// `level_load_chunk`: synchronously load or generate `pos` to `FULL` (resident and lit) in
    /// any open server level, holding it under a 1-tick `UNKNOWN` ticket and firing `chunk_load`
    /// before returning.
    pub(super) fn level_load_chunk(&mut self, level: LevelRef, pos: [i32; 2]) -> bool {
        if !self.is_logical_server()
            || !horizon_client::streaming::chunk_pos_is_valid(pos[0], pos[1])
            || !self.level_handle_current(level)
        {
            return false;
        }
        let dimension = level.dimension_id();
        if dimension != self.dim.id() && self.levels.parked_of(dimension).is_none() {
            return false;
        }
        self.load_full_chunk(dimension, (pos[0], pos[1]))
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use crate::game::Dim;
    use horizon_client::chunk::Chunk;
    use mod_api::Heightmap;
    use std::sync::Arc;

    /// Open the Nether, load a chunk in it, and put the Overworld back in place.
    fn park_the_nether(game: &mut super::Game<'_>) -> mod_api::LevelRef {
        game.enter_level(Dim::Nether).unwrap();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.enter_level(Dim::Overworld).unwrap();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.level("minecraft:the_nether").unwrap()
    }

    /// `chunk_heightmap` gives 256 heights, one above the highest block of each column, and reads
    /// a parked level's chunk too.
    #[test]
    #[ignore = "daily"]
    fn chunk_heightmaps_read_loaded_chunks_of_either_level() {
        with_game(|game| {
            let nether = park_the_nether(game);
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.set(3, 70, 5, stone).unwrap();
            let level = game.level(game.dim.id()).unwrap();
            let chunk = game.level_chunk_ref(level, [0, 0]).unwrap();
            let heights = game
                .chunk_heightmap(chunk, Heightmap::WorldSurface)
                .unwrap();
            assert_eq!(heights.len(), 256);
            assert_eq!(heights[3 + 5 * 16], 71);
            let bottom = heights[0];
            assert_eq!(heights.iter().filter(|&&h| h != bottom).count(), 1);
            let parked = game.level_chunk_ref(nether, [0, 0]).unwrap();
            let heights = game
                .chunk_heightmap(parked, Heightmap::WorldSurface)
                .unwrap();
            assert!(
                heights.iter().all(|&h| h == bottom),
                "nothing was set there"
            );
            let far = game.level_chunk_ref(level, [9, 9]).unwrap();
            assert_eq!(game.chunk_heightmap(far, Heightmap::WorldSurface), None);
        });
    }

    /// A chunk that was saved reads a timestamp, one that was not reads none; erasing with a
    /// backup copies the region file first and the erase still happens.
    #[test]
    #[ignore = "daily"]
    fn saved_chunks_have_a_timestamp_and_a_backup_precedes_the_erase() {
        with_game(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let registry = &game.pack.assets.registry.clone();
            let mut saved = Chunk::empty(3, 3);
            saved.lit = true;
            game.save
                .save(&[Arc::new(saved)], registry, game.res.biomes())
                .unwrap();
            game.save.flush().unwrap();
            let stamp = game.level_saved_chunk_modified(level, [3, 3]).unwrap();
            assert!(
                stamp > 1_700_000_000,
                "a time in seconds since the epoch: {stamp}"
            );
            assert_eq!(game.level_saved_chunk_modified(level, [40, 40]), None);
            #[cfg(unix)]
            {
                let external = game.save.root.join("entities/c.3.3.mcc");
                std::fs::create_dir_all(external.parent().unwrap()).unwrap();
                std::os::unix::fs::symlink(&external, &external).unwrap();
                assert_eq!(game.level_delete_chunks_with_backup(level, &[(3, 3)]), None);
                assert!(game.save.load(3, 3, registry, game.res.biomes()).is_some());
                std::fs::remove_file(external).unwrap();
            }
            let backups = game.save.root.join("backups/delete_chunks");
            let previous: std::collections::HashSet<_> = std::fs::read_dir(&backups)
                .into_iter()
                .flatten()
                .map(|entry| entry.unwrap().path())
                .collect();
            let erased = game
                .level_delete_chunks_with_backup(level, &[(3, 3), (40, 40)])
                .unwrap();
            assert_eq!(erased, 2, "a chunk never saved counts as erased");
            let copy = std::fs::read_dir(&backups)
                .unwrap()
                .map(|entry| entry.unwrap())
                .find(|entry| !previous.contains(&entry.path()))
                .unwrap();
            assert!(copy.path().join("region/r.0.0.mca").is_file());
            game.save.flush().unwrap();
            assert!(game.save.load(3, 3, registry, game.res.biomes()).is_none());
            assert_eq!(game.level_saved_chunk_modified(level, [3, 3]), None);
        });
    }
}
