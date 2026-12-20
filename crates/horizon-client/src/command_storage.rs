//! `CommandStorage`: named compounds for `/data ... storage <id>`, kept per
//! namespace in `data/<namespace>/command_storage.dat`.
use crate::save;
use horizon_core::nbt::{Compound, Tag};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CommandStorage {
    /// namespace -> path -> contents.
    namespaces: BTreeMap<String, BTreeMap<String, Tag>>,
    dirty: bool,
}
/// One change to the command storage ([`CommandStorage::diff`]).
#[derive(Clone, Debug, PartialEq)]
pub enum StorageOp {
    /// One top-level key of the compound stored under `id` is `value` now, or is gone.
    Key {
        id: String,
        key: horizon_core::nbt::JavaString,
        value: Option<Tag>,
    },
    /// What is stored under `id` is `contents` now (an empty compound: nothing).
    Whole { id: String, contents: Tag },
}
fn split_id(id: &str) -> (&str, &str) {
    id.split_once(':').unwrap_or(("minecraft", id))
}
fn file(root: &Path, namespace: &str) -> PathBuf {
    root.join("data")
        .join(namespace)
        .join("command_storage.dat")
}
impl CommandStorage {
    /// Read every `data/<namespace>/command_storage.dat` under a world.
    pub fn load(root: &Path) -> Self {
        let mut s = Self::default();
        let Ok(dirs) = std::fs::read_dir(root.join("data")) else {
            return s;
        };
        for dir in dirs.flatten() {
            let namespace = dir.file_name().to_string_lossy().into_owned();
            let Some(data) =
                save::read_saved_dat(&file(root, &namespace)).and_then(|t| t.get("data").cloned())
            else {
                continue;
            };
            if let Some(Tag::Compound(contents)) = data.get("contents") {
                let map = contents
                    .iter()
                    .map(|(k, v)| (k.to_string_lossy(), v.clone()))
                    .collect();
                s.namespaces.insert(namespace, map);
            }
        }
        s
    }
    pub fn save(&mut self, root: &Path) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        for (namespace, map) in &self.namespaces {
            let contents: Compound = map
                .iter()
                .map(|(k, v)| (k.as_str().into(), v.clone()))
                .collect();
            if let Err(e) = save::write_dat(
                &file(root, namespace),
                Tag::compound([
                    (
                        "data",
                        Tag::compound([("contents", Tag::Compound(contents))]),
                    ),
                    ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
                ]),
            ) {
                log::warn!("command storage {namespace} was not written: {e}");
            }
        }
    }
    /// `get`: an empty compound when unset.
    pub fn get(&self, id: &str) -> Tag {
        let (ns, path) = split_id(id);
        self.namespaces
            .get(ns)
            .and_then(|m| m.get(path))
            .cloned()
            .unwrap_or_else(|| Tag::Compound(Compound::new()))
    }
    /// `set`: empty contents remove the entry.
    pub fn set(&mut self, id: &str, contents: Tag) {
        let (ns, path) = split_id(id);
        let empty = matches!(&contents, Tag::Compound(c) if c.is_empty());
        let map = self.namespaces.entry(ns.to_owned()).or_default();
        if empty {
            map.remove(path);
        } else {
            map.insert(path.to_owned(), contents);
        }
        self.dirty = true;
    }
    /// What an in-place edit of `get`'s compound leaves behind when no
    /// `set` follows: a command that changed the stored compound and then
    /// failed (`DataCommands.manipulateData` throws before `setData`). Only
    /// an id that is stored has a compound to edit; the storage is not
    /// marked for saving.
    pub fn set_unsaved(&mut self, id: &str, contents: Tag) {
        let (ns, path) = split_id(id);
        if let Some(stored) = self.namespaces.get_mut(ns).and_then(|m| m.get_mut(path)) {
            *stored = contents;
        }
    }
    /// Whether the stored compounds are the same (whatever waits to be saved).
    pub fn same_contents(&self, other: &Self) -> bool {
        self.namespaces == other.namespaces
    }
    /// What `now` changed since `self`, one top-level key of a stored compound at a time: two regions that write
    /// different keys of one storage in the same tick both keep theirs (docs/server-levels.md#the-global-tick).
    pub fn diff(&self, now: &Self) -> Vec<StorageOp> {
        let mut ops = Vec::new();
        if self.namespaces == now.namespaces {
            return ops;
        }
        let empty = BTreeMap::new();
        let spaces: std::collections::BTreeSet<&String> = self
            .namespaces
            .keys()
            .chain(now.namespaces.keys())
            .collect();
        for ns in spaces {
            let (was, is) = (
                self.namespaces.get(ns).unwrap_or(&empty),
                now.namespaces.get(ns).unwrap_or(&empty),
            );
            let paths: std::collections::BTreeSet<&String> = was.keys().chain(is.keys()).collect();
            for path in paths {
                let (a, b) = (was.get(path), is.get(path));
                if a == b {
                    continue;
                }
                let id = format!("{ns}:{path}");
                // Nothing stored is an empty compound: a storage made or emptied is a change of each key too.
                let nothing = Tag::Compound(Compound::new());
                match (a.unwrap_or(&nothing), b.unwrap_or(&nothing)) {
                    (Tag::Compound(a), Tag::Compound(b)) => {
                        let keys: std::collections::BTreeSet<_> =
                            a.keys().chain(b.keys()).collect();
                        for key in keys {
                            if a.get(key) != b.get(key) {
                                ops.push(StorageOp::Key {
                                    id: id.clone(),
                                    key: key.clone(),
                                    value: b.get(key).cloned(),
                                });
                            }
                        }
                    }
                    (_, b) => ops.push(StorageOp::Whole {
                        id,
                        contents: b.clone(),
                    }),
                }
            }
        }
        ops
    }
    /// Takes in one change another copy made ([`CommandStorage::diff`]); the storage is saved with its next save.
    pub fn apply(&mut self, op: &StorageOp) {
        match op {
            StorageOp::Whole { id, contents } => self.set(id, contents.clone()),
            StorageOp::Key { id, key, value } => {
                let mut c = match self.get(id) {
                    Tag::Compound(c) => c,
                    _ => Compound::new(),
                };
                match value {
                    Some(v) => {
                        c.insert(key.clone(), v.clone());
                    }
                    None => {
                        c.remove(key);
                    }
                }
                self.set(id, Tag::Compound(c));
            }
        }
    }
    /// Every stored id (`keys`).
    pub fn keys(&self) -> Vec<String> {
        self.namespaces
            .iter()
            .flat_map(|(ns, m)| m.keys().map(move |k| format!("{ns}:{k}")))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::parse_snbt;

    #[test]
    fn stores_per_namespace_and_persists() {
        let dir = std::env::temp_dir().join(format!("hz-storage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = CommandStorage::default();
        assert_eq!(s.get("minecraft:x"), Tag::Compound(Compound::new()));
        s.set("minecraft:x", parse_snbt("{a:1}").unwrap().0);
        s.set("my:pack/y", parse_snbt("{b:[1,2]}").unwrap().0);
        s.save(&dir);
        let back = CommandStorage::load(&dir);
        assert_eq!(back.get("x"), parse_snbt("{a:1}").unwrap().0);
        assert_eq!(back.get("my:pack/y"), parse_snbt("{b:[1,2]}").unwrap().0);
        assert_eq!(back.keys(), vec!["minecraft:x", "my:pack/y"]);
        // Empty contents delete.
        let mut s = back;
        s.set("x", Tag::Compound(Compound::new()));
        assert_eq!(s.keys(), vec!["my:pack/y"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_regions_that_write_one_storage_in_the_same_tick_keep_both_keys() {
        let mut global = CommandStorage::default();
        global.set("test:data", parse_snbt("{kept:1,gone:2}").unwrap().0);
        let (mut a, mut b) = (global.clone(), global.clone());
        a.set("test:data", parse_snbt("{kept:1,gone:2,a:3}").unwrap().0);
        a.set("test:new", parse_snbt("{x:1}").unwrap().0);
        b.set("test:data", parse_snbt("{kept:1,b:4}").unwrap().0);
        b.set("test:new", parse_snbt("{y:2}").unwrap().0);
        let mut out = global.clone();
        for op in global.diff(&a).iter().chain(&global.diff(&b)) {
            out.apply(op);
        }
        assert_eq!(
            out.get("test:data"),
            parse_snbt("{kept:1,a:3,b:4}").unwrap().0
        );
        // A storage both made from nothing: each one's key stands.
        assert_eq!(out.get("test:new"), parse_snbt("{x:1,y:2}").unwrap().0);
    }
}
