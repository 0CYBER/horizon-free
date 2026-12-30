//! The block and item ids a world's readers read as another id: those of a mod that is not
//! loaded and named a vanilla one (`without_mod`, horizon-rust/horizon#30612). The world's open
//! sets them from its `level.dat`, in place of the last world's.
use std::{
    collections::BTreeMap,
    sync::{
        RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

/// Old id to new id, blocks then items.
type Tables = (BTreeMap<String, String>, BTreeMap<String, String>);

static TABLES: RwLock<Tables> = RwLock::new((BTreeMap::new(), BTreeMap::new()));
/// Whether either table has an entry, so a world without any costs one load per read.
static ANY: AtomicBool = AtomicBool::new(false);

/// Replaces both tables.
pub fn set(blocks: BTreeMap<String, String>, items: BTreeMap<String, String>) {
    let any = !blocks.is_empty() || !items.is_empty();
    *TABLES.write().unwrap_or_else(|e| e.into_inner()) = (blocks, items);
    ANY.store(any, Ordering::Release);
}

/// Whether either table has an entry.
pub fn any() -> bool {
    ANY.load(Ordering::Acquire)
}

fn get(pick: fn(&Tables) -> &BTreeMap<String, String>, id: &str) -> Option<String> {
    if !any() {
        return None;
    }
    pick(&TABLES.read().unwrap_or_else(|e| e.into_inner()))
        .get(id)
        .cloned()
}

/// The block read in place of `id`.
pub fn block(id: &str) -> Option<String> {
    get(|tables| &tables.0, id)
}

/// The item read in place of `id`.
pub fn item(id: &str) -> Option<String> {
    get(|tables| &tables.1, id)
}
