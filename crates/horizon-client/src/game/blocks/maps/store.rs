//! The maps' data (`MapItemSavedData`) a game holds, each map behind a lock of its own.
//!
//! Without regions every map is this game's. With regions on (docs/hosting.md, "Shared level data") every game of
//! the server, the server's own and each region's, reads and writes one table of the level's maps: the server's
//! game owns it and saves it, and a region takes a map from it the first time one of its players uses it. Two
//! regions whose players carry the same map paint it and mark their players on it at the same time; each change
//! takes the map's own lock for as long as it lasts, so neither waits for the other's tick and nothing comes home.
use super::MapData;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// One map's data, as every game that uses it holds it.
pub(in crate::game) type SharedMap = Arc<Mutex<MapData>>;
/// The level's maps, as the server's game and every region game hold them.
pub(in crate::game) type MapTable = Arc<Mutex<HashMap<i32, SharedMap>>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A map read without `&mut`: the map this game holds, locked, or a copy of one only the shared table holds yet.
pub(in crate::game) enum MapRead<'a> {
    Locked(MutexGuard<'a, MapData>),
    Copied(Box<MapData>),
}

impl std::ops::Deref for MapRead<'_> {
    type Target = MapData;
    fn deref(&self) -> &MapData {
        match self {
            MapRead::Locked(m) => m,
            MapRead::Copied(m) => m,
        }
    }
}

/// The maps a game holds, and the level's table when it shares one with region games.
#[derive(Default)]
pub(in crate::game) struct MapStore {
    local: HashMap<i32, SharedMap>,
    shared: Option<MapTable>,
}

impl MapStore {
    /// Map `id` as this game or the shared table holds it.
    fn find(&self, id: i32) -> Option<SharedMap> {
        if let Some(m) = self.local.get(&id) {
            return Some(Arc::clone(m));
        }
        self.shared
            .as_ref()
            .and_then(|t| lock(t).get(&id).map(Arc::clone))
    }

    /// Map `id` for reading.
    pub(in crate::game) fn get(&self, id: i32) -> Option<MapRead<'_>> {
        if let Some(m) = self.local.get(&id) {
            return Some(MapRead::Locked(lock(m)));
        }
        let m = self.find(id)?;
        let copy = Box::new(lock(&m).clone());
        Some(MapRead::Copied(copy))
    }

    /// Map `id` for changing it, taken from the shared table into this game's on first use.
    pub(in crate::game) fn get_mut(&mut self, id: i32) -> Option<MutexGuard<'_, MapData>> {
        if !self.local.contains_key(&id) {
            let m = self.find(id)?;
            self.local.insert(id, m);
        }
        self.local.get(&id).map(|m| lock(m))
    }

    /// Whether this game or the shared table holds map `id`.
    pub(in crate::game) fn contains_key(&self, id: i32) -> bool {
        self.local.contains_key(&id) || self.find(id).is_some()
    }

    /// Map `id`'s data: a map made or read from its file here. When another game put one under the same id into
    /// the shared table first (both read its file at once), that one is kept and this one dropped.
    pub(in crate::game) fn insert(&mut self, id: i32, data: MapData) {
        let made = Arc::new(Mutex::new(data));
        let kept = match &self.shared {
            Some(t) => Arc::clone(lock(t).entry(id).or_insert(made)),
            None => made,
        };
        self.local.insert(id, kept);
    }

    /// Whether this game holds no map.
    #[cfg(test)]
    pub(in crate::game) fn is_empty(&self) -> bool {
        self.local.is_empty() && self.shared.as_ref().is_none_or(|t| lock(t).is_empty())
    }

    /// Every map of the level, each passed to `f` locked, in id order: the shared table's when there is one.
    pub(in crate::game) fn for_each(&self, mut f: impl FnMut(i32, &mut MapData)) {
        let mut all: Vec<(i32, SharedMap)> = match &self.shared {
            Some(t) => lock(t).iter().map(|(&id, m)| (id, Arc::clone(m))).collect(),
            None => Vec::new(),
        };
        for (&id, m) in &self.local {
            if !all.iter().any(|(i, _)| *i == id) {
                all.push((id, Arc::clone(m)));
            }
        }
        all.sort_unstable_by_key(|(id, _)| *id);
        for (id, m) in all {
            f(id, &mut lock(&m));
        }
    }

    /// The level's table, made from this game's maps the first time a region game is lent them.
    pub(in crate::game) fn table(&mut self) -> MapTable {
        if let Some(t) = &self.shared {
            return Arc::clone(t);
        }
        let table: MapTable = Arc::new(Mutex::new(
            self.local
                .iter()
                .map(|(&id, m)| (id, Arc::clone(m)))
                .collect(),
        ));
        self.shared = Some(Arc::clone(&table));
        table
    }

    /// A region game's maps: the level's table, and none of its own from an earlier lend.
    pub(in crate::game) fn share(&mut self, table: MapTable) {
        self.local.clear();
        self.shared = Some(table);
    }

    /// The maps a region game used, given up when its part of the level goes back.
    pub(in crate::game) fn forget_local(&mut self) {
        self.local.clear();
    }
}
