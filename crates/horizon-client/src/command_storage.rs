//! `CommandStorage`: named compounds for `/data ... storage <id>`, kept per
//! namespace in `data/<namespace>/command_storage.dat`.
use crate::{nbt_path::NbtPath, save};
use horizon_core::nbt::{Compound, JavaString, SavedOrder, SavedOrderChange, SavedTag, Tag};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CommandStorage {
    /// namespace -> path -> contents.
    namespaces: BTreeMap<String, SavedTag>,
    dirty: bool,
    // A snapshot can already be dirty. Count successful sets so the next
    // region edit can still distinguish a marked write from a failed command.
    save_revision: u64,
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
/// The accompanying order changes of a region's storage edits. A change to
/// traversal can be observable even when no field changed its value.
#[derive(Clone, Debug, Default)]
pub struct StorageOrders {
    changes: Vec<(String, SavedOrderChange)>,
    save_revision: Option<u64>,
}

impl StorageOrders {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.save_revision.is_none()
    }

    pub fn apply(&self, storage: &mut CommandStorage) {
        self.apply_with_values(storage, &[]);
    }

    /// Replay values and traversal together. Only the originating set can
    /// request a save, even when a value diff contains several changed keys.
    pub fn apply_with_values(&self, storage: &mut CommandStorage, values: &[StorageOp]) {
        for op in values {
            storage.apply_value(op);
        }
        for (ns, change) in &self.changes {
            if let Some(contents) = storage.namespaces.get_mut(ns) {
                contents.apply_order_change(change);
            }
        }
        if let Some(revision) = self.save_revision {
            storage.dirty = true;
            storage.save_revision = revision;
        }
    }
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
            let Some(contents) = save::read_storage_dat(&file(root, &namespace))
                .and_then(|mut root| root.remove(&"data".into()))
                .and_then(|mut data| data.remove(&"contents".into()))
            else {
                continue;
            };
            if matches!(contents.value(), Tag::Compound(_)) {
                // CommandStorage.Container decodes each CompoundTag.CODEC
                // through RegistryOps, then uses new HashMap<>(storage).
                s.namespaces
                    .insert(namespace, contents.copy_children().shallow_copy());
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
            // The unbounded map encoder builds fresh contents. Each value
            // also goes through CompoundTag.copy and RegistryOps conversion.
            let contents = map.copied().copy_children();
            let saved = SavedTag::compound([
                ("data", SavedTag::compound([("contents", contents)])),
                (
                    "DataVersion",
                    SavedTag::from_value(Tag::Int(horizon_world::WORLD_DATA_VERSION)),
                ),
            ]);
            if let Err(e) = save::write_storage_dat(&file(root, namespace), &saved) {
                log::warn!("command storage {namespace} was not written: {e}");
                self.dirty = true;
            }
        }
    }
    /// `get`: an empty compound when unset.
    pub fn get(&self, id: &str) -> Tag {
        self.get_saved(id).into_value()
    }
    pub fn get_saved(&self, id: &str) -> SavedTag {
        let (ns, path) = split_id(id);
        self.namespaces
            .get(ns)
            .and_then(|m| m.get(&path.into()))
            .unwrap_or_default()
    }
    /// The styled command result at this storage path, in the selected table's order.
    pub fn pretty(
        &self,
        id: &str,
        selection: Option<&NbtPath>,
        value: &Tag,
    ) -> Option<crate::text::Text> {
        Some(crate::snbt::pretty_saved(value, self.order(id, selection)?))
    }

    fn order(&self, id: &str, selection: Option<&NbtPath>) -> Option<&SavedOrder> {
        let (ns, path) = split_id(id);
        let map = self.namespaces.get(ns)?;
        let order = map.order().child(&path.into());
        match selection {
            None => Some(order),
            Some(selection) => {
                let paths = selection.saved_paths(map.value().get(path)?);
                let [path] = paths.as_slice() else {
                    return None;
                };
                Some(order.at(path))
            }
        }
    }
    /// `set`: empty contents remove the entry.
    pub fn set(&mut self, id: &str, contents: Tag) {
        let next = self.get_saved(id).edited(contents);
        self.set_saved(id, next);
    }
    pub fn set_saved(&mut self, id: &str, contents: SavedTag) {
        self.replace(id, contents);
        self.mark_for_save();
    }
    fn mark_for_save(&mut self) {
        self.dirty = true;
        self.save_revision = self.save_revision.wrapping_add(1);
    }
    fn replace(&mut self, id: &str, contents: SavedTag) {
        let (ns, path) = split_id(id);
        let map = self.namespaces.entry(ns.to_owned()).or_default();
        if matches!(contents.value(), Tag::Compound(c) if c.is_empty()) {
            map.remove(&path.into());
        } else {
            map.put(path.into(), contents);
        }
    }
    /// What an in-place edit of `get`'s compound leaves behind when no
    /// `set` follows: a command that changed the stored compound and then
    /// failed (`DataCommands.manipulateData` throws before `setData`). Only
    /// an id that is stored has a compound to edit; the storage is not
    /// marked for saving.
    pub fn set_unsaved(&mut self, id: &str, contents: Tag) {
        let (ns, path) = split_id(id);
        let name = JavaString::from(path);
        if let Some(namespace) = self.namespaces.get_mut(ns)
            && let Some(previous) = namespace.get(&name)
        {
            namespace.put(name, previous.edited(contents));
        }
    }
    pub fn set_unmarked(&mut self, id: &str, contents: SavedTag) {
        let (ns, path) = split_id(id);
        if let Some(namespace) = self.namespaces.get_mut(ns)
            && namespace.value().get(path).is_some()
        {
            namespace.put(path.into(), contents);
        }
    }
    fn paths(&self, ns: &str) -> Option<&Compound> {
        match self.namespaces.get(ns)?.value() {
            Tag::Compound(fields) => Some(fields),
            _ => None,
        }
    }
    pub fn same_snapshot(&self, other: &Self) -> bool {
        self.save_revision == other.save_revision
            && self.same_contents(other)
            && self
                .namespaces
                .iter()
                .all(|(ns, tag)| tag.order().same_history(other.namespaces[ns].order()))
    }
    pub fn order_changes(&self, now: &Self) -> StorageOrders {
        let mut batch = StorageOrders {
            changes: Vec::new(),
            save_revision: (now.save_revision != self.save_revision).then_some(now.save_revision),
        };
        for (ns, tag) in &now.namespaces {
            let before = self
                .namespaces
                .get(ns)
                .map_or_else(SavedOrder::default, |map| map.order().clone());
            if let Some(change) = tag.order_change(&before) {
                batch.changes.push((ns.clone(), change));
            }
        }
        batch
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
                self.paths(ns).unwrap_or(&empty),
                now.paths(ns).unwrap_or(&empty),
            );
            let paths: std::collections::BTreeSet<&JavaString> =
                was.keys().chain(is.keys()).collect();
            for path in paths {
                let (a, b) = (was.get(path), is.get(path));
                if a == b {
                    continue;
                }
                // An opaque path is unreachable by a resource identifier.
                // Keep it on disk without aliasing it to a valid UTF-8 path.
                let Ok(path) = path.to_string() else { continue };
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
        self.apply_value(op);
        self.mark_for_save();
    }
    fn apply_value(&mut self, op: &StorageOp) {
        let (id, value) = match op {
            StorageOp::Whole { id, contents } => (id, contents.clone()),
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
                (id, Tag::Compound(c))
            }
        };
        self.replace(id, self.get_saved(id).edited(value));
    }
    /// Every stored id (`keys`).
    pub fn keys(&self) -> Vec<String> {
        self.namespaces
            .iter()
            .flat_map(|(ns, m)| {
                let Tag::Compound(fields) = m.value() else {
                    unreachable!()
                };
                fields
                    .keys()
                    .filter_map(move |k| Some(format!("{ns}:{}", k.to_string().ok()?)))
            })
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
    fn regional_order_only_edits_keep_concurrent_changes_to_other_paths() {
        let saved = |text| horizon_core::nbt::parse_saved_snbt(text).unwrap().0;
        let mut initial = CommandStorage::default();
        initial.set_saved("x", saved("{q:1,a:2,n:[{q:3,a:4}]}"));
        let mut region = initial.clone();
        region.set_saved("x", saved("{a:2,q:1,n:[{a:4,q:3}]}"));
        assert!(initial.same_contents(&region));
        assert!(initial.diff(&region).is_empty());
        assert!(!initial.same_snapshot(&region));
        let patch = initial.order_changes(&region);
        let mut global = initial.clone();
        global.set_saved("other", saved("{q:5,a:6}"));
        let mut concurrent = global.get_saved("x");
        concurrent.put("b".into(), saved("{q:7,a:8}"));
        global.set_saved("x", concurrent);
        patch.apply(&mut global);
        let pretty = |storage: &CommandStorage, id: &str| {
            storage.pretty(id, None, &storage.get(id)).unwrap().plain()
        };
        assert_eq!(
            pretty(&global, "x"),
            "{a: 2, q: 1, b: {q: 7, a: 8}, n: [{a: 4, q: 3}]}"
        );
        assert_eq!(pretty(&global, "other"), "{q: 5, a: 6}");
        assert_eq!(pretty(&initial, "x"), "{q: 1, a: 2, n: [{q: 3, a: 4}]}");
    }

    #[test]
    fn regional_order_only_edits_save_only_after_a_successful_set() {
        let saved = |text| horizon_core::nbt::parse_saved_snbt(text).unwrap().0;
        let dir = tempfile::tempdir().unwrap();
        let mut global = CommandStorage::default();
        global.set_saved("x", saved("{n:[{q:1,a:2}]}"));
        // Simulate a region that received the snapshot before the global save.
        let base = global.clone();
        global.save(dir.path());
        let mut failed = base.clone();
        failed.set_unmarked("x", saved("{n:[{a:2,q:1}]}"));
        assert!(base.diff(&failed).is_empty());
        base.order_changes(&failed).apply(&mut global);
        let pretty = |s: &CommandStorage| s.pretty("x", None, &s.get("x")).unwrap().plain();
        assert_eq!(pretty(&global), "{n: [{a: 2, q: 1}]}");
        assert!(!global.dirty);
        global.save(dir.path());
        assert_eq!(
            pretty(&CommandStorage::load(dir.path())),
            "{n: [{q: 1, a: 2}]}"
        );

        let mut success = base.clone();
        success.set_saved("x", saved("{n:[{a:2,q:1}]}"));
        assert!(base.diff(&success).is_empty());
        base.order_changes(&success).apply(&mut global);
        assert!(global.dirty);
        global.save(dir.path());
        assert_eq!(
            pretty(&CommandStorage::load(dir.path())),
            "{n: [{a: 2, q: 1}]}"
        );
    }

    #[test]
    fn regional_resize_is_visible_at_the_next_insertion() {
        let saved = |text| horizon_core::nbt::parse_saved_snbt(text).unwrap().0;
        let mut base = CommandStorage::default();
        base.set_saved("x", saved("{q:1}"));
        let mut region = base.clone();
        let mut grown = saved("{q:1,a:2,z:3,aa:4,x:5,p:6,v:7,m:8,n:9,c:10,e:11,f:12,j:13}");
        for key in ["a", "z", "aa", "x", "p", "v", "m", "n", "c", "e", "f", "j"] {
            grown.remove(&key.into());
        }
        region.set_saved("x", grown);
        assert!(base.diff(&region).is_empty());
        base.order_changes(&region).apply(&mut base);
        base.set("x", parse_snbt("{q:1,a:2}").unwrap().0);
        // Only the larger table separates q from a.
        assert_eq!(
            base.pretty("x", None, &base.get("x")).unwrap().plain(),
            "{a: 2, q: 1}"
        );
    }

    #[test]
    fn command_storage_disk_bytes_and_reopens_match_registry_codec_copies() {
        use horizon_core::nbt::Limits;
        use horizon_world::compression::Compression;
        // Sixteen different strings with one String.hashCode. In 26.4.1
        // CommandStorage.Container.CODEC under RegistryOps, NbtIo.write
        // and the subsequent decode visit different tree bin sequences.
        let key = |i: i32| {
            (0..4)
                .map(|bit| if i & (1 << bit) == 0 { "Aa" } else { "BB" })
                .collect::<String>()
        };
        let tag = SavedTag::compound((0..16).map(|i| {
            (
                JavaString::from(key(i).as_str()),
                SavedTag::from_value(Tag::Int(i)),
            )
        }));
        let mut region = CommandStorage::default();
        for path in ["q", "a", "b"] {
            region.set_saved(path, tag.clone());
        }
        let mut storage = CommandStorage::default();
        let delta = storage.order_changes(&region);
        for op in storage.diff(&region) {
            storage.apply(&op);
        }
        delta.apply(&mut storage);
        assert!(storage.same_snapshot(&region));
        let dir = tempfile::tempdir().unwrap();
        let first = [1, 0, 8, 2, 6, 14, 10, 3, 11, 7, 15, 13, 4, 12, 5, 9];
        let reopened = [12, 6, 1, 0, 8, 2, 4, 14, 10, 3, 11, 7, 15, 13, 5, 9];
        let payload = |order: [i32; 16]| {
            let mut out = Vec::new();
            for index in order {
                out.extend([3, 0, 8]);
                out.extend(key(index).bytes());
                out.extend(index.to_be_bytes());
            }
            out.push(0);
            out
        };
        for order in [first, reopened] {
            storage.save(dir.path());
            let saved = std::fs::read(file(dir.path(), "minecraft")).unwrap();
            let raw = Compression::Gzip
                .decode(&saved, Limits::saved().max_bytes)
                .unwrap();
            let mut expected = b"\x0a\0\0\x0a\0\x04data\x0a\0\x08contents".to_vec();
            for path in b"qab" {
                expected.extend([10, 0, 1, *path]);
                expected.extend(payload(order));
            }
            expected.extend(b"\0\0\x03\0\x0bDataVersion");
            expected.extend(horizon_world::WORLD_DATA_VERSION.to_be_bytes());
            expected.push(0);
            assert_eq!(raw, expected);
            storage = CommandStorage::load(dir.path());
            let value = storage.get_saved("q");
            let mut bytes = Vec::new();
            value.write(Limits::saved(), &mut bytes).unwrap();
            assert_eq!(&bytes[3..], payload(reopened));
            storage.set_saved("q", value);
        }
    }

    #[test]
    fn plain_path_edits_retain_siblings_and_opaque_keys_across_a_gzip_save() {
        let dir = tempfile::tempdir().unwrap();
        let mut storage = CommandStorage::default();
        let value =
            horizon_core::nbt::parse_saved_snbt(r#"{q:1,a:2,x:[{q:3,a:4,"\uD800":5,"\uFFFD":6}]}"#)
                .unwrap()
                .0;
        storage.set_saved("test:x", value);
        let mut edited = storage.get("test:x");
        *edited.get_mut("q").unwrap() = Tag::Int(7);
        storage.set("test:x", edited.clone());
        storage.save(dir.path());
        let mut reopened = CommandStorage::load(dir.path());
        assert_eq!(reopened.get("test:x"), edited);
        assert!(
            reopened
                .pretty("test:x", None, &edited)
                .unwrap()
                .plain()
                .starts_with("{q: 7, a: 2, ")
        );
        let Tag::Compound(fields) = &mut edited else {
            panic!()
        };
        fields.remove(&"q".into());
        reopened.set("test:x", edited);
        let mut edited = reopened.get("test:x");
        let Tag::Compound(fields) = &mut edited else {
            panic!()
        };
        fields.insert("q".into(), Tag::Int(7));
        reopened.set("test:x", edited.clone());
        reopened.save(dir.path());
        let last = CommandStorage::load(dir.path());
        assert_eq!(last.get("test:x"), edited);
        assert!(
            last.pretty("test:x", None, &edited)
                .unwrap()
                .plain()
                .starts_with("{a: 2, q: 7, ")
        );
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
