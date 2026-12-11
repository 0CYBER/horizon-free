//! The clientbound play packet ids mods rule on (`server_packet`), for every connection: one set for
//! the server, kept per owner so mods can watch the same id and each stop on its own. A packet of
//! an id nobody watches is never held. With nothing watched a send reads one relaxed atomic.
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

static ANY: AtomicBool = AtomicBool::new(false);
/// The ids each owner (a mod's id) watches; an id is watched while any owner has it.
static IDS: Mutex<Option<HashMap<String, HashSet<i32>>>> = Mutex::new(None);

/// Start (`on`) or stop watching each of `ids`, for no particular owner.
pub fn watch(ids: &[i32], on: bool) {
    watch_for("", ids, on);
}

/// Start (`on`) or stop watching each of `ids` for `owner`. Turning off an id `owner` does not
/// watch changes nothing, and so does turning one on twice; other owners' watches are untouched.
pub fn watch_for(owner: &str, ids: &[i32], on: bool) {
    let mut guard = IDS.lock().unwrap_or_else(PoisonError::into_inner);
    let map = guard.get_or_insert_with(HashMap::new);
    if on {
        map.entry(owner.to_owned()).or_default().extend(ids);
    } else if let Some(set) = map.get_mut(owner) {
        for id in ids {
            set.remove(id);
        }
        if set.is_empty() {
            map.remove(owner);
        }
    }
    ANY.store(!map.is_empty(), Ordering::Relaxed);
}

/// Forget every watched id (the server stopped).
pub fn clear() {
    *IDS.lock().unwrap_or_else(PoisonError::into_inner) = None;
    ANY.store(false, Ordering::Relaxed);
}

/// Whether any id is watched.
pub fn any() -> bool {
    ANY.load(Ordering::Relaxed)
}

/// Whether the encoded packet `body` (id as a leading varint) is of a watched id.
pub fn watched_body(body: &[u8]) -> bool {
    let Ok(id) = horizon_protocol::buf::Reader::new(body).varint() else {
        return false;
    };
    IDS.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .is_some_and(|map| map.values().any(|ids| ids.contains(&id)))
}

/// Held by a test while it uses the process-wide registry, so tests in other modules that watch ids
/// at the same time cannot add or clear ids in between its steps.
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_watched_until_every_watcher_stopped() {
        let _lock = test_lock();
        clear();
        assert!(!any() && !watched_body(&[5]));
        watch_for("a", &[5, 6], true);
        watch_for("b", &[5], true);
        assert!(any() && watched_body(&[5, 1]) && watched_body(&[6]) && !watched_body(&[7]));
        watch_for("b", &[5], false);
        assert!(watched_body(&[5]));
        // A mod that never watched id 5 cannot end another's watch, however often it tries.
        watch_for("c", &[5], false);
        watch_for("c", &[5], false);
        assert!(watched_body(&[5]));
        watch_for("a", &[5, 6], false);
        assert!(!any() && !watched_body(&[5]));
        clear();
    }
}
