//! Sections a single-player server thread sends its own window, shared
//! instead of copied. The server and the window each held every column they
//! both see: the server its level, the window what the chunk packets decoded
//! to, the same blocks, biomes and light. When the server sends a column to a
//! player on its memory connection it offers the column's sections here, as
//! `Weak` references; the window's decoder takes each one whose blocks,
//! biomes and light are the same as what it decoded, and drops its own copy.
//!
//! Nothing changes what either side sees. The packet is still sent and
//! decoded, and a section is taken only when it equals the decoded one. A
//! `Weak` keeps no section alive, and a server edit to an offered section
//! moves it (`Arc::make_mut`), which the window's `Weak` no longer reaches;
//! once taken, a section either side edits is copied for that side alone.
//!
//! The server also hands its window the columns it changed in bulk (`World::edit_runs`) without sending them: ones
//! the window doesn't hold, whose far terrain still draws them as the window last saw them (`changed`,
//! `take_changed`).
use crate::chunk::{Chunk, Section};
use crate::fast_hash::FxHashMap;
use horizon_core::LevelName;
use std::sync::{Arc, Mutex, Weak};

/// Columns offered and not taken yet before the dead ones are swept.
const SWEEP: usize = 1 << 13;

struct Offer {
    /// The minimum block Y of `sections[0]`.
    min_y: i32,
    sections: Vec<Weak<Section>>,
}

static OFFERED: Mutex<Option<FxHashMap<(i32, i32), Offer>>> = Mutex::new(None);

/// Columns changed in bulk and not sent to the window, the latest of each, until the window takes them.
static CHANGED: Mutex<Option<Changes>> = Mutex::new(None);

#[derive(Default)]
struct Changes {
    level: LevelName,
    columns: FxHashMap<(i32, i32), Arc<Chunk>>,
}

/// Bound the snapshots held while the owner waits for a source. Repeated edits still replace the same column.
const CHANGED_MAX: usize = 1 << 13;

/// The server changed a column in bulk without sending it to the integrated owner.
pub fn changed(level: LevelName, chunk: &Arc<Chunk>) {
    let Ok(mut changed) = CHANGED.lock() else {
        return;
    };
    let changed = changed.get_or_insert_with(Changes::default);
    // Only the integrated owner publishes here. It can enter the next
    // level before its window has handled the respawn.
    if changed.level != level {
        changed.columns.clear();
        changed.level = level;
    }
    let key = (chunk.x, chunk.z);
    if changed.columns.len() < CHANGED_MAX || changed.columns.contains_key(&key) {
        changed.columns.insert(key, chunk.clone());
    }
}

/// A column sent to the owner supersedes an unsent snapshot, even if the
/// window forgets it again before its far terrain source arrives.
pub(super) fn sent(level: LevelName, keys: impl Iterator<Item = (i32, i32)>) {
    if let Ok(mut changed) = CHANGED.lock()
        && let Some(changed) = changed.as_mut()
        && changed.level == level
    {
        for key in keys {
            changed.columns.remove(&key);
        }
    }
}

/// The columns changed in bulk since the window last asked (`changed`), each once, as it was last changed.
pub fn take_changed(level: &str) -> Vec<Arc<Chunk>> {
    CHANGED
        .lock()
        .ok()
        .and_then(|mut changed| changed.take_if(|c| c.level == level))
        .map(|c| c.columns.into_values().collect())
        .unwrap_or_default()
}

/// The server sends `chunk` to a player on its memory connection.
pub fn offer(chunk: &Chunk) {
    let Ok(mut offered) = OFFERED.lock() else {
        return;
    };
    let offered = offered.get_or_insert_with(Default::default);
    if offered.len() >= SWEEP {
        offered.retain(|_, o| o.sections.iter().any(|w| w.strong_count() > 0));
        if offered.len() >= SWEEP / 2 {
            offered.clear();
        }
    }
    offered.insert(
        (chunk.x, chunk.z),
        Offer {
            min_y: chunk.min_y(),
            sections: chunk.sections.iter().map(Arc::downgrade).collect(),
        },
    );
}

/// The window decoded `chunk` from a packet: each of its sections the same
/// as the server's offered one at that height becomes the server's. Returns
/// how many did.
pub fn take(chunk: &mut Chunk) -> usize {
    let offer = match OFFERED.lock() {
        Ok(mut offered) => offered.as_mut().and_then(|o| o.remove(&(chunk.x, chunk.z))),
        Err(_) => None,
    };
    let Some(offer) = offer else {
        return 0;
    };
    let offset = (chunk.min_y() - offer.min_y) >> 4;
    let mut taken = 0;
    for (i, section) in chunk.sections.iter_mut().enumerate() {
        let Some(theirs) = usize::try_from(i as i32 + offset)
            .ok()
            .and_then(|j| offer.sections.get(j))
            .and_then(Weak::upgrade)
        else {
            continue;
        };
        if Arc::ptr_eq(section, &theirs) {
            continue;
        }
        if theirs.same_as(section) {
            *section = theirs;
            taken += 1;
        }
    }
    taken
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::{BLOCK_BIOME_STRATEGY, Light, MIN_Y};
    use horizon_core::paletted::PalettedContainer;

    fn column(x: i32) -> Chunk {
        let mut chunk = Chunk::empty(x, 7);
        chunk.set(1, MIN_Y + 3, 2, 5);
        chunk.set(4, 70, 4, 9);
        Arc::make_mut(&mut chunk.sections[2]).light =
            Light::packed(Box::new(std::array::from_fn(|i| {
                if i % 3 == 0 { 0xF2 } else { 0x70 }
            })));
        chunk
    }

    #[test]
    fn equal_sections_are_shared_and_edits_stay_apart() {
        let server = column(901);
        offer(&server);
        let mut window = column(901);
        let taken = take(&mut window);
        // The two edited sections and the lit one; the uniform ones were
        // already the same shared allocation.
        assert_eq!(taken, 3);
        for (a, b) in server.sections.iter().zip(&window.sections) {
            assert!(Arc::ptr_eq(a, b));
        }
        let mut edited = window.clone();
        edited.set(1, MIN_Y + 3, 2, 6);
        assert_eq!(server.get(1, MIN_Y + 3, 2), 5);
        assert_eq!(edited.get(1, MIN_Y + 3, 2), 6);
        // Taken once: a second decode of the column has nothing to take.
        assert_eq!(take(&mut column(901)), 0);
    }

    #[test]
    fn differing_or_edited_sections_are_kept() {
        let mut server = column(902);
        offer(&server);
        // Edited after the offer: the server's section moved.
        server.set(1, MIN_Y + 3, 2, 8);
        let mut window = column(902);
        window.set(4, 70, 4, 10);
        let taken = take(&mut window);
        // Only the lit section is still the same on both sides.
        assert_eq!(taken, 1);
        assert_eq!(window.get(1, MIN_Y + 3, 2), 5);
        assert_eq!(window.get(4, 70, 4), 10);
    }

    #[test]
    fn baked_block_biomes_share_across_the_integrated_handoff() {
        let mut server = column(904);
        let section = Arc::make_mut(&mut server.sections[2]);
        section.biomes = PalettedContainer::new(BLOCK_BIOME_STRATEGY, 3);
        section.biomes.set(0, 7);
        section.biomes.set(1, 9);
        offer(&server);
        let mut window = server.clone();
        for (index, section) in window.sections.iter_mut().enumerate() {
            Arc::make_mut(section).biomes = PalettedContainer::new(BLOCK_BIOME_STRATEGY, 0);
            if index != 2 {
                Arc::make_mut(section).blocks =
                    PalettedContainer::new(crate::chunk::block_strategy(), 0);
            }
        }
        Arc::make_mut(&mut window.sections[2]).biomes = server.sections[2].biomes.clone();
        assert_eq!(take(&mut window), 1);
        assert!(Arc::ptr_eq(&window.sections[2], &server.sections[2]));
        assert_eq!(window.sections[2].biomes.get(0), 7);
        assert_eq!(window.sections[2].biomes.get(1), 9);
    }

    #[test]
    fn columns_changed_unsent_are_taken_once_as_last_changed() {
        let first = Arc::new(column(903));
        let mut again = column(903);
        again.set(1, MIN_Y + 3, 2, 9);
        let other = Arc::new(column(904));
        let level = LevelName::OVERWORLD;
        changed(level, &first);
        changed(level, &other);
        changed(level, &Arc::new(again));
        let mut taken = take_changed(&level);
        taken.sort_by_key(|c| (c.x, c.z));
        assert_eq!(taken.len(), 2);
        assert_eq!(
            taken[0].get(1, MIN_Y + 3, 2),
            9,
            "the column as it was last changed"
        );
        assert!(Arc::ptr_eq(&taken[1], &other));
        assert!(take_changed(&level).is_empty(), "taken once");

        // A pending lookup outlives a send, then a change of level.
        changed(level, &first);
        sent(level, std::iter::once((first.x, first.z)));
        assert!(
            take_changed(&level).is_empty(),
            "sent column supersedes the edit"
        );
        changed(level, &first);
        changed(LevelName::END, &other);
        assert!(
            take_changed(&level).is_empty(),
            "cancel only the old lookup"
        );
        let destination = take_changed(&LevelName::END);
        assert_eq!(destination.len(), 1);
        assert!(Arc::ptr_eq(&destination[0], &other));
    }
}
