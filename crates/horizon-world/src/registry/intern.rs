//! Share equal imported tables and live installations, without becoming an owner.
use super::{BlockRegistry, RegistryInstallation, data::Data};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

struct Snapshot {
    mods: usize,
    data: Weak<Data>,
    installations: HashMap<usize, Weak<RegistryInstallation>>,
}

static SNAPSHOTS: Mutex<Vec<Snapshot>> = Mutex::new(Vec::new());

impl BlockRegistry {
    /// Intern a freshly imported registry for an immutable host installation.
    ///
    /// This is host plumbing, not a mod API. `mods` identifies the retained mod list;
    /// `parts` identifies its immutable Parts installation. Without a Parts identity,
    /// a future metadata owner is unknown, so only imported data may be shared.
    /// Worker resources and saved-state caches remain attached to each registry wrapper.
    #[doc(hidden)]
    pub fn intern(mut self, (mods, parts): (usize, Option<usize>)) -> Self {
        let mut snapshots = SNAPSHOTS.lock().unwrap_or_else(|error| error.into_inner());
        // A new game can have a new mod-list identity as well as a new Parts
        // epoch. Prune both, including dead epochs of still-shared data.
        snapshots.retain_mut(|snapshot| {
            snapshot
                .installations
                .retain(|_, owner| owner.strong_count() != 0);
            snapshot.data.strong_count() != 0
        });
        let found = snapshots
            .iter_mut()
            .filter(|s| s.mods == mods)
            .find_map(|s| {
                let data = s.data.upgrade()?;
                (*data == *self.data).then_some((s, data))
            });
        let (snapshot, data) = if let Some(found) = found {
            found
        } else {
            snapshots.push(Snapshot {
                mods,
                data: Arc::downgrade(&self.data),
                installations: HashMap::new(),
            });
            (snapshots.last_mut().unwrap(), self.data.clone())
        };
        if let Some(parts) = parts
            && let Some(live) = snapshot.installations.get(&parts).and_then(Weak::upgrade)
        {
            return Self(live);
        }
        // The normal importer supplies a fresh, unique registry. Reuse that
        // allocation, but never republish worker resources across epochs.
        let registry = match Arc::get_mut(&mut self.0) {
            Some(owner)
                if owner.mod_worker_resource.get().is_none()
                    && owner.code_block_owners.get().is_none()
                    && owner.structure_block_entity_transform.get().is_none() =>
            {
                owner.data = data;
                self
            }
            _ => Self::from_data(data),
        };
        if let Some(parts) = parts {
            snapshot
                .installations
                .insert(parts, Arc::downgrade(&registry.0));
        }
        registry
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::BlockStateId;

    fn registry(default: u32, reversed: bool) -> BlockRegistry {
        let states = if reversed {
            r#"[["",false,false,"",{"id":"test:lamp","properties":{"lit":"true"}}],["",false,false,"",{"id":"test:lamp","properties":{"lit":"false"}}]]"#
        } else {
            r#"[["",false,false,"",{"id":"test:lamp","properties":{"lit":"false"}}],["",false,false,"",{"id":"test:lamp","properties":{"lit":"true"}}]]"#
        };
        BlockRegistry::from_facts_json(
            format!(r#"{{"defaults":{{"test:lamp":{default}}},"states":{states}}}"#).as_bytes(),
        )
        .unwrap()
    }

    #[test]
    fn same_installation_reuses_wrapper_but_new_epoch_only_shares_data() {
        let first = registry(0, false).intern((101, Some(1)));
        assert!(first.mod_worker_resource.set(Arc::new(42_u32)).is_ok());
        let same = registry(0, false).intern((101, Some(1)));
        assert!(first.same_installation(&same));
        assert_eq!(
            same.mod_worker_resource
                .get()
                .unwrap()
                .downcast_ref::<u32>(),
            Some(&42)
        );
        let next = registry(0, false).intern((101, Some(2)));
        assert!(!first.same_installation(&next));
        assert!(Arc::ptr_eq(&first.data, &next.data));
        assert!(next.mod_worker_resource.get().is_none());
    }

    #[test]
    fn owners_release_worker_data_and_prune_finished_games_even_with_a_shared_table() {
        let first = registry(0, false).intern((105, Some(1)));
        let table = first.state_table_identity();
        let worker = Arc::new(String::from("first"));
        let weak_worker = Arc::downgrade(&worker);
        assert!(first.mod_worker_resource.set(worker).is_ok());
        let retained = first.clone();
        drop(first);
        let next = registry(0, false).intern((105, Some(2)));
        assert!(next.mod_worker_resource.get().is_none());
        assert!(table.ptr_eq(&next.state_table_identity()));
        assert_eq!(
            weak_worker.upgrade().as_deref().map(String::as_str),
            Some("first")
        );
        drop(retained);
        assert!(weak_worker.upgrade().is_none());

        for epoch in 3..35 {
            let game = registry(0, false).intern((105, Some(epoch)));
            assert!(game.mod_worker_resource.get().is_none());
            assert!(table.ptr_eq(&game.state_table_identity()));
            let weak_game = Arc::downgrade(&game.0);
            drop(game);
            assert!(weak_game.upgrade().is_none());
        }
        let last = registry(0, false).intern((105, Some(35)));
        {
            let snapshots = SNAPSHOTS.lock().unwrap();
            let active = snapshots.iter().find(|s| s.mods == 105).unwrap();
            assert_eq!(active.installations.len(), 2);
        }
        drop((next, last));
        assert!(table.upgrade().is_none());
    }

    #[test]
    fn simultaneous_loaders_share_one_live_installation() {
        let gates = Arc::new(std::sync::Barrier::new(3));
        let loaders = [0, 1, 2].map(|_| {
            let gates = gates.clone();
            std::thread::spawn(move || {
                let loaded = registry(0, false);
                gates.wait();
                loaded.intern((106, Some(1)))
            })
        });
        let [first, second, third] = loaders.map(|loader| loader.join().unwrap());
        assert!(first.same_installation(&second));
        assert!(first.same_installation(&third));
    }

    #[test]
    fn re_interning_a_retained_handle_never_moves_its_worker_state_to_a_new_epoch() {
        let original = registry(0, false).intern((107, Some(1)));
        assert!(original.code_block_owners.set(Box::new([7])).is_ok());
        let next = original.clone().intern((107, Some(2)));
        assert!(next.code_block_owners.get().is_none());
        assert!(!next.same_installation(&original));
        assert_eq!(&**original.code_block_owners.get().unwrap(), &[7]);
    }

    #[test]
    fn different_mods_order_and_defaults_keep_distinct_payloads() {
        let first = registry(0, false).intern((102, Some(1)));
        let other_mods = registry(0, false).intern((103, Some(1)));
        let reordered = registry(1, true).intern((102, Some(1)));
        let defaults = registry(1, false).intern((102, Some(1)));
        for other in [&other_mods, &reordered, &defaults] {
            assert!(!first.same_installation(other));
            assert!(!Arc::ptr_eq(&first.data, &other.data));
        }
        assert_eq!(first.default_state("test:lamp"), Some(BlockStateId(0)));
        assert_eq!(defaults.default_state("test:lamp"), Some(BlockStateId(1)));
        assert_eq!(
            first
                .state(BlockStateId(0))
                .unwrap()
                .properties
                .get("lit")
                .unwrap(),
            "false"
        );
        assert_eq!(
            reordered
                .state(BlockStateId(0))
                .unwrap()
                .properties
                .get("lit")
                .unwrap(),
            "true"
        );
    }

    #[test]
    fn unknown_installations_never_share_worker_owners() {
        let first = registry(0, false).intern((104, None));
        let next = registry(0, false).intern((104, None));
        assert!(!first.same_installation(&next));
        assert!(Arc::ptr_eq(&first.data, &next.data));
    }
}
