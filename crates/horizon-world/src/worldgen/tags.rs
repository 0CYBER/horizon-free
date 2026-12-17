//! Version-pinned tag codecs, resource-stack merging and dependency resolution.
use super::{DecodeError, Object, optional, required};
use horizon_core::random::java_string_hash;
use serde_json::value::RawValue;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagEntry {
    pub id: String,
    pub tag: bool,
    pub required: bool,
}
impl TagEntry {
    pub fn from_json(json: &str) -> Result<Self, DecodeError> {
        let raw: Box<RawValue> = serde_json::from_str(json)?;
        let (name, mandatory) = if raw.get().starts_with('"') {
            (serde_json::from_str::<String>(raw.get())?, true)
        } else {
            let object: Object = serde_json::from_str(raw.get())?;
            (
                serde_json::from_str(required(&object, "id")?.get())?,
                optional(&object, "required")
                    .map(|v| serde_json::from_str(v.get()))
                    .transpose()?
                    .unwrap_or(true),
            )
        };
        let (tag, name) = name
            .strip_prefix('#')
            .map_or((false, name.as_str()), |s| (true, s));
        Ok(Self {
            id: identifier(name)?,
            tag,
            required: mandatory,
        })
    }
    pub fn display(&self) -> String {
        format!(
            "{}{}{}",
            if self.tag { "#" } else { "" },
            self.id,
            if self.required { "" } else { "?" }
        )
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagFile {
    pub entries: Vec<TagEntry>,
    pub replace: bool,
    /// NeoForge's `TagFile.remove`: entries taken out after this file's `entries`.
    pub remove: Vec<TagEntry>,
    entry_removals: Vec<bool>,
}
impl TagFile {
    pub fn from_json(json: &str) -> Result<Self, DecodeError> {
        let object: Object = serde_json::from_str(json)?;
        let list = |raw: &RawValue| -> Result<Vec<TagEntry>, DecodeError> {
            let values: Vec<Box<RawValue>> = serde_json::from_str(raw.get())?;
            values
                .iter()
                .map(|v| TagEntry::from_json(v.get()))
                .collect()
        };
        let raw_entries: Vec<serde_json::Value> =
            serde_json::from_str(required(&object, "values")?.get())?;
        let entry_removals = raw_entries
            .iter()
            .map(|entry| entry.get("remove").and_then(serde_json::Value::as_bool) == Some(true))
            .collect();
        let entries = list(required(&object, "values")?)?;
        let replace = optional(&object, "replace")
            .map(|v| serde_json::from_str(v.get()))
            .transpose()?
            .unwrap_or(false);
        let remove = optional(&object, "remove").map(list).transpose()?;
        Ok(Self {
            entries,
            replace,
            remove: remove.unwrap_or_default(),
            entry_removals,
        })
    }
}
// Identifier.CODEC permits the empty path as well as an omitted namespace.
pub(crate) fn identifier(name: &str) -> Result<String, DecodeError> {
    let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
    let namespace = if namespace.is_empty() {
        "minecraft"
    } else {
        namespace
    };
    let valid = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_.-".contains(&c);
    if !namespace.bytes().all(valid) || !path.bytes().all(|c| valid(c) || c == b'/') {
        return Err(DecodeError::Registry(format!(
            "invalid tag identifier: {name}"
        )));
    }
    Ok(format!("{namespace}:{path}"))
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagEntryWithSource {
    pub entry: TagEntry,
    pub source: String,
    /// A `remove` entry (NeoForge's `TagLoader.EntryWithSource.remove`).
    pub remove: bool,
}
#[derive(Clone, Debug, Default)]
pub struct TagDefinitions {
    entries: BTreeMap<String, Vec<TagEntryWithSource>>,
    insertion_order: Vec<String>,
}
#[derive(Clone, Debug)]
pub struct BuiltTags<T> {
    pub tags: BTreeMap<String, Vec<T>>,
    pub missing: BTreeMap<String, Vec<TagEntryWithSource>>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagBuildError {
    HashTreeBucket,
}
impl std::fmt::Display for TagBuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::HashTreeBucket => "tag identifiers require an unsupported Java hash tree bucket",
        })
    }
}
impl std::error::Error for TagBuildError {}
impl TagDefinitions {
    /// Seed optional members directly, before any file can replace them.
    pub fn add_convention(&mut self, name: &str, ids: &[&str]) -> Result<(), DecodeError> {
        let entries = ids
            .iter()
            .map(|id| {
                Ok(TagEntry {
                    id: identifier(id.trim_start_matches('#'))?,
                    tag: id.starts_with('#'),
                    required: false,
                })
            })
            .collect::<Result<_, DecodeError>>()?;
        self.add(
            name,
            "conventions",
            TagFile {
                entries,
                replace: false,
                remove: Vec::new(),
                entry_removals: vec![false; ids.len()],
            },
        )
    }

    /// Apply resources in their pack priority order. A successfully decoded
    /// replace file clears earlier entries; a rejected file changes nothing.
    pub fn add(&mut self, name: &str, source: &str, file: TagFile) -> Result<(), DecodeError> {
        let name = identifier(name)?;
        if !self.entries.contains_key(&name) {
            self.insertion_order.push(name.clone());
        }
        let entries = self.entries.entry(name).or_default();
        if file.replace {
            entries.clear();
        }
        entries.extend(file.entries.into_iter().zip(file.entry_removals).map(
            |(mut entry, remove)| {
                if remove {
                    entry.required = false;
                }
                TagEntryWithSource {
                    entry,
                    source: source.into(),
                    remove,
                }
            },
        ));
        // Removals are optional: a missing id or tag removes nothing.
        entries.extend(file.remove.into_iter().map(|entry| TagEntryWithSource {
            entry: TagEntry {
                required: false,
                ..entry
            },
            source: source.into(),
            remove: true,
        }));
        Ok(())
    }
    /// A valid JSON resource with a codec error still creates an empty tag in
    /// vanilla's resource loader; existing entries are retained on that error.
    pub fn apply_json(&mut self, name: &str, source: &str, json: &str) -> Result<(), DecodeError> {
        let _: Box<RawValue> = serde_json::from_str(json)?;
        let name = identifier(name)?;
        if !self.entries.contains_key(&name) {
            self.insertion_order.push(name.clone());
            self.entries.insert(name.clone(), Vec::new());
        }
        self.add(&name, source, TagFile::from_json(json)?)
    }
    pub fn definitions(&self) -> &BTreeMap<String, Vec<TagEntryWithSource>> {
        &self.entries
    }
    /// `TagLoader.build` for gameplay and network tags. ResourceManager lists
    /// stacks in file order (path first, then namespace), regardless of the
    /// order in which namespaces or packs supplied their layers.
    pub fn build_resources<T: Clone + Ord>(
        mut self,
        lookup: impl Fn(&str) -> Option<T>,
    ) -> BTreeMap<String, Vec<T>> {
        self.insertion_order.sort_by_cached_key(|id| {
            let (ns, path) = id.split_once(':').expect("canonical tag identifier");
            (format!("{path}.json"), ns.to_owned())
        });
        // Keep cycle pruning even on a Java tree bin. The strict worldgen
        // entry point instead reports when the fast bucket simulation ends.
        let Ok(built) = self.build_with_tree_order(
            |id, _| lookup(id),
            |names| {
                let mut map = horizon_core::java_hash_map::JavaHashMap::default();
                for &name in &names {
                    let Ok(key) = horizon_core::identifier::Identifier::parse(name) else {
                        // The tag codec permits a '..' namespace; the filesystem
                        // identifier type does not. Retain the supplied order.
                        return Ok::<_, std::convert::Infallible>(names);
                    };
                    map.put(key, name);
                }
                Ok(map.entries().map(|(_, name)| *name).collect())
            },
        );
        for (id, missing) in built.missing {
            let missing: Vec<_> = missing.iter().map(|entry| entry.entry.display()).collect();
            log::error!(
                "Couldn't load tag {id} as it is missing following references: {}",
                missing.join(", ")
            );
        }
        built.tags
    }

    /// Missing required references invalidate their own tags, not unrelated tags.
    /// Element lookup receives the entry's required flag, as in vanilla.
    pub fn build<T: Clone + Ord>(
        &self,
        lookup: impl FnMut(&str, bool) -> Option<T>,
    ) -> Result<BuiltTags<T>, TagBuildError> {
        self.build_with_tree_order(lookup, |_| Err(TagBuildError::HashTreeBucket))
    }

    /// `TagEntry.build` contributes a member or an already built tag;
    /// only a missing required reference fails the tag being built.
    fn build_with_tree_order<T: Clone + Ord, E>(
        &self,
        mut lookup: impl FnMut(&str, bool) -> Option<T>,
        tree_order: impl for<'a> Fn(Vec<&'a str>) -> Result<Vec<&'a str>, E>,
    ) -> Result<BuiltTags<T>, E> {
        // DependencySorter.orderByDependencies uses a fresh default-sized
        // HashMap. All required edges are considered before any optional edge.
        // The resource loader creates keys with HashMap.computeIfAbsent,
        // which inserts at the head of a bucket. DependencySorter then copies
        // that map with put (tail insertion), retaining the reversed order of
        // colliding resource keys. Resizing preserves each split chain's order.
        let order = java_bucket_order(
            self.insertion_order.iter().rev().map(String::as_str),
            16,
            &tree_order,
        )?;
        let mut edges: HashMap<&str, Vec<&str>> = HashMap::new();
        for mandatory in [true, false] {
            for &name in &order {
                for entry in &self.entries[name] {
                    let e = &entry.entry;
                    if e.tag && e.required == mandatory && !reaches(&edges, &e.id, name) {
                        let children = edges.entry(name).or_default();
                        if !children.contains(&e.id.as_str()) {
                            children.push(&e.id);
                        }
                    }
                }
            }
        }
        // Guava HashMultimap value sets start with capacity four (two expected
        // values). Their native bucket order matters when cycles are pruned.
        let edges = edges
            .into_iter()
            .map(|(key, children)| Ok((key, java_bucket_order(children, 4, &tree_order)?)))
            .collect::<Result<BTreeMap<_, _>, E>>()?;
        let sorted = visit(order, &edges);
        let mut result: BuiltTags<T> = BuiltTags {
            tags: BTreeMap::new(),
            missing: BTreeMap::new(),
        };
        for name in sorted {
            let Some(entries) = self.entries.get(name) else {
                continue;
            };
            let mut seen = BTreeSet::new();
            let mut values = Vec::new();
            let mut missing = Vec::new();
            for sourced in entries {
                let entry = &sourced.entry;
                if entry.tag {
                    if let Some(children) = result.tags.get(&entry.id) {
                        for value in children {
                            apply(&mut values, &mut seen, value, sourced.remove);
                        }
                    } else if entry.required {
                        missing.push(sourced.clone());
                    }
                } else if let Some(value) = lookup(&entry.id, entry.required) {
                    apply(&mut values, &mut seen, &value, sourced.remove);
                } else if entry.required {
                    missing.push(sourced.clone());
                }
            }
            if missing.is_empty() {
                result.tags.insert(name.into(), values);
            } else {
                result.missing.insert(name.into(), missing);
            }
        }
        Ok(result)
    }
}
/// One entry's value into a tag being built: added at the end, or removed
/// (`values::add` or NeoForge's `values::remove` on the tag's ordered set).
fn apply<T: Clone + Ord>(values: &mut Vec<T>, seen: &mut BTreeSet<T>, value: &T, remove: bool) {
    if !remove {
        if seen.insert(value.clone()) {
            values.push(value.clone());
        }
    } else if seen.remove(value) {
        values.retain(|v| v != value);
    }
}
fn reaches<'a>(edges: &HashMap<&'a str, Vec<&'a str>>, from: &'a str, target: &str) -> bool {
    let mut visited = HashSet::from([from]);
    let mut pending = vec![from];
    while let Some(tag) = pending.pop() {
        #[cfg(test)]
        crate::tag_layers::work_budget::check_step();
        if let Some(children) = edges.get(tag) {
            for &child in children {
                if child == target {
                    return true;
                }
                if visited.insert(child) {
                    pending.push(child);
                }
            }
        }
    }
    false
}
fn visit<'a>(
    roots: impl IntoIterator<Item = &'a str>,
    edges: &BTreeMap<&'a str, Vec<&'a str>>,
) -> Vec<&'a str> {
    enum Step<'a> {
        Enter(&'a str),
        Exit(&'a str),
    }
    let mut visited = HashSet::new();
    let mut sorted = Vec::new();
    let mut stack = Vec::new();
    for root in roots {
        if visited.contains(root) {
            continue;
        }
        stack.push(Step::Enter(root));
        while let Some(step) = stack.pop() {
            #[cfg(test)]
            crate::tag_layers::work_budget::check_step();
            match step {
                Step::Enter(name) if visited.insert(name) => {
                    stack.push(Step::Exit(name));
                    if let Some(children) = edges.get(name) {
                        for &child in children.iter().rev() {
                            if !visited.contains(child) {
                                stack.push(Step::Enter(child));
                            }
                        }
                    }
                }
                Step::Exit(name) => sorted.push(name),
                Step::Enter(_) => {}
            }
        }
    }
    sorted
}
fn hash(name: &str) -> u32 {
    let (namespace, path) = name.split_once(':').expect("canonical tag identifier");
    let raw = java_string_hash(namespace.encode_utf16())
        .wrapping_mul(31)
        .wrapping_add(java_string_hash(path.encode_utf16())) as u32;
    raw ^ (raw >> 16)
}
fn bucket_counts(hashes: &[u32], capacity: usize) -> Vec<u32> {
    let mut counts = vec![0; capacity];
    for &hash in hashes {
        counts[hash as usize & (capacity - 1)] += 1;
    }
    counts
}
fn java_bucket_order<'a, E>(
    names: impl IntoIterator<Item = &'a str>,
    initial: usize,
    tree_order: impl FnOnce(Vec<&'a str>) -> Result<Vec<&'a str>, E>,
) -> Result<Vec<&'a str>, E> {
    let names: Vec<_> = names.into_iter().collect();
    let hashes: Vec<u32> = names.iter().map(|name| hash(name)).collect();
    let mut capacity = initial;
    // Bucket occupancy of the prefix processed so far at the current
    // capacity, rebuilt only when a doubling changes the capacity. This
    // keeps the simulation of HashMap's resizing and treeify threshold
    // linear instead of rescanning the prefix for every entry.
    let mut counts = vec![0; capacity];
    for (index, &entry_hash) in hashes.iter().enumerate() {
        let count = index + 1;
        let bucket = entry_hash as usize & (capacity - 1);
        counts[bucket] += 1;
        if counts[bucket] >= 9 {
            if capacity < 64 {
                capacity *= 2;
                counts = bucket_counts(&hashes[..count], capacity);
            } else {
                return tree_order(names);
            }
        }
        if count > capacity * 3 / 4 {
            capacity *= 2;
            counts = bucket_counts(&hashes[..count], capacity);
        }
    }
    let mut ordered: Vec<_> = names.into_iter().zip(hashes).collect();
    ordered.sort_by_key(|&(_, entry_hash)| entry_hash as usize & (capacity - 1));
    Ok(ordered.into_iter().map(|(name, _)| name).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tag_layers::work_budget;
    use serde_json::json;

    #[test]
    fn optional_edge_into_deep_diamond_visits_shared_descendants_once_per_search() {
        let mut definitions = TagDefinitions::default();
        let mut add = |name: &str, definition: serde_json::Value| {
            definitions
                .apply_json(name, "fixture", &definition.to_string())
                .unwrap();
        };
        for depth in 0..40 {
            for side in ["left", "right"] {
                add(
                    &format!("test:{side}/{depth}"),
                    json!({"values": [format!("#test:join/{}", depth + 1)]}),
                );
            }
            add(
                &format!("test:join/{depth}"),
                json!({"values": [format!("#test:left/{depth}"), format!("#test:right/{depth}")]}),
            );
        }
        add("test:join/40", json!({"values": ["test:damage"]}));
        add(
            "test:probe",
            json!({"values": [{"id": "#test:join/0", "required": false}]}),
        );

        let built =
            work_budget::with_limit(25_000, || definitions.build(|id, _| Some(id.to_owned())))
                .unwrap();
        assert_eq!(built.tags["test:probe"], ["test:damage"]);
        assert!(built.missing.is_empty());
    }

    #[test]
    fn colliding_resource_names_do_not_drop_optional_cycle_members() {
        let mut definitions = TagDefinitions::default();
        // "an" and "c0" have the same Java string hash. A tree bin
        // elsewhere in the registry must not change how cycles are bound.
        for mask in 0..16 {
            let suffix: String = (0..4)
                .map(|bit| if mask & (1 << bit) == 0 { "an" } else { "c0" })
                .collect();
            definitions
                .apply_json(&format!("test:{suffix}"), "fixture", r#"{"values":[]}"#)
                .unwrap();
        }
        definitions
            .add_convention("c:ingots", &["#c:ingots/gold"])
            .unwrap();
        definitions
            .add_convention("c:ingots/gold", &["gold_ingot"])
            .unwrap();
        definitions
            .apply_json(
                "c:ingots/gold",
                "fixture",
                r##"{"values":[{"id":"#c:ingots","required":false},"gold_nugget"]}"##,
            )
            .unwrap();
        let tags = definitions.build_resources(|id| Some(id.to_owned()));
        assert_eq!(
            tags["c:ingots/gold"],
            ["minecraft:gold_ingot", "minecraft:gold_nugget"]
        );
    }

    #[test]
    fn invalid_replacement_keeps_entries_and_codec_error_can_create_empty_tag() {
        let mut definitions = TagDefinitions::default();
        definitions
            .apply_json("a", "first", r##"{"values":["one","two","one"]}"##)
            .unwrap();
        assert!(
            definitions
                .apply_json("a", "bad", r##"{"replace":true,"values":[false]}"##)
                .is_err()
        );
        assert!(definitions.apply_json("empty", "bad", "{}").is_err());
        assert!(definitions.apply_json("syntax", "bad", "{").is_err());
        let built = definitions.build(|id, _| Some(id.to_owned())).unwrap();
        assert_eq!(
            built.tags["minecraft:a"],
            vec!["minecraft:one", "minecraft:two"]
        );
        assert_eq!(built.tags["minecraft:empty"], Vec::<String>::new());
        assert!(!built.tags.contains_key("minecraft:syntax"));
        definitions
            .apply_json(
                "a",
                "replacement",
                r##"{"replace":true,"values":["three"]}"##,
            )
            .unwrap();
        let built = definitions.build(|id, _| Some(id.to_owned())).unwrap();
        assert_eq!(built.tags["minecraft:a"], vec!["minecraft:three"]);
    }
    #[test]
    fn a_higher_packs_remove_takes_entries_and_tag_members_out() {
        let mut definitions = TagDefinitions::default();
        for (name, source, json) in [
            ("things", "a", r##"{"values":["stone","dirt","#other"]}"##),
            ("other", "a", r##"{"values":["sand"]}"##),
            (
                "things",
                "b",
                r##"{"values":[],"remove":["dirt","#other",{"id":"absent","required":true}]}"##,
            ),
        ] {
            definitions.apply_json(name, source, json).unwrap();
        }
        let built = definitions
            .build(|id, _| (!id.ends_with("absent")).then(|| id.to_owned()))
            .unwrap();
        assert_eq!(built.tags["minecraft:things"], vec!["minecraft:stone"]);
        assert!(built.missing.is_empty());
    }
    #[test]
    fn ordered_removal_objects_survive_the_worldgen_codec() {
        let mut definitions = TagDefinitions::default();
        definitions.apply_json("things", "fixture", r##"{"values":["stone", {"id":"stone","remove":true}, "stone", {"id":"stone","remove":true}, {"id":"absent","remove":true}]}"##).unwrap();
        let built = definitions
            .build(|id, _| (!id.ends_with("absent")).then(|| id.to_owned()))
            .unwrap();
        assert!(built.tags["minecraft:things"].is_empty());
        assert!(built.missing.is_empty());
    }

    #[test]
    fn required_edges_precede_optional_edges_and_missing_tags_do_not_poison_siblings() {
        let mut definitions = TagDefinitions::default();
        for (name, json) in [
            ("a", r##"{"values":[{"id":"#b","required":false},"one"]}"##),
            ("b", r##"{"values":["#a","two"]}"##),
            ("bad", r##"{"values":["absent","also_absent"]}"##),
            (
                "c",
                r##"{"values":[{"id":"#bad","required":false},"two"]}"##,
            ),
        ] {
            definitions.apply_json(name, "fixture", json).unwrap();
        }
        let built = definitions
            .build(|id, _| (!id.ends_with("absent")).then(|| id.to_owned()))
            .unwrap();
        assert_eq!(built.tags["minecraft:a"], vec!["minecraft:one"]);
        assert_eq!(
            built.tags["minecraft:b"],
            vec!["minecraft:one", "minecraft:two"]
        );
        assert_eq!(built.tags["minecraft:c"], vec!["minecraft:two"]);
        assert_eq!(
            built.missing["minecraft:bad"]
                .iter()
                .map(|e| e.entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["minecraft:absent", "minecraft:also_absent"]
        );
    }

    #[test]
    fn builds_more_than_8192_block_tag_definitions_in_full() {
        let mut definitions = TagDefinitions::default();
        for index in 0..8193 {
            definitions
                .apply_json(
                    &format!("test:block_tag/{index}"),
                    "fixture",
                    &format!(r##"{{"values":["test:block/{index}"]}}"##),
                )
                .unwrap();
        }
        let built = definitions.build(|id, _| Some(id.to_owned())).unwrap();
        assert_eq!(built.tags.len(), 8193);
        assert!(built.missing.is_empty());
        assert_eq!(built.tags["test:block_tag/0"], ["test:block/0"]);
        assert_eq!(built.tags["test:block_tag/8192"], ["test:block/8192"]);
    }

    #[test]
    fn builds_more_than_8192_fluid_tag_definitions_in_full() {
        let mut definitions = TagDefinitions::default();
        for index in 0..8193 {
            definitions
                .apply_json(
                    &format!("test:fluid_tag/{index}"),
                    "fixture",
                    &format!(r##"{{"values":["test:fluid/{index}"]}}"##),
                )
                .unwrap();
        }
        let built = definitions
            .build(|id, _| {
                id.rsplit('/')
                    .next()
                    .and_then(|suffix| suffix.parse::<u32>().ok())
            })
            .unwrap();
        assert_eq!(built.tags.len(), 8193);
        assert!(built.missing.is_empty());
        assert_eq!(built.tags["test:fluid_tag/0"], [0]);
        assert_eq!(built.tags["test:fluid_tag/8192"], [8192]);
    }

    #[test]
    fn builds_deep_tag_chain_in_large_bundle_preserving_order_and_missing_refusals() {
        const CHAIN_LEN: usize = 300;
        const TOTAL_TAGS: usize = 8193;

        let mut definitions = TagDefinitions::default();
        for index in 0..CHAIN_LEN {
            let values = if index + 1 < CHAIN_LEN {
                json!([
                    format!("#test:chain/{}", index + 1),
                    format!("test:item/{index}")
                ])
            } else {
                json!([format!("test:item/{index}")])
            };
            definitions
                .apply_json(
                    &format!("test:chain/{index}"),
                    "fixture",
                    &json!({"values": values}).to_string(),
                )
                .unwrap();
        }
        definitions
            .apply_json(
                "test:broken_chain",
                "fixture",
                &json!({"values": ["#test:chain/0", "test:absent"]}).to_string(),
            )
            .unwrap();
        definitions
            .apply_json(
                "test:depends_on_broken",
                "fixture",
                &json!({"values": ["#test:broken_chain", "test:item/ok"]}).to_string(),
            )
            .unwrap();
        definitions
            .apply_json(
                "test:optional_on_broken",
                "fixture",
                &json!({"values": [{"id": "#test:broken_chain", "required": false}, "test:item/ok"]})
                    .to_string(),
            )
            .unwrap();
        for index in (CHAIN_LEN + 3)..TOTAL_TAGS {
            definitions
                .apply_json(
                    &format!("test:extra/{index}"),
                    "fixture",
                    &json!({"values": [format!("test:item/extra/{index}")]}).to_string(),
                )
                .unwrap();
        }

        let built = definitions
            .build(|id, _| (id != "test:absent").then(|| id.to_owned()))
            .unwrap();
        let expected_chain: Vec<String> = (0..CHAIN_LEN)
            .rev()
            .map(|index| format!("test:item/{index}"))
            .collect();
        assert_eq!(built.tags["test:chain/0"], expected_chain);
        assert_eq!(built.tags["test:optional_on_broken"], ["test:item/ok"]);
        assert!(!built.tags.contains_key("test:broken_chain"));
        assert!(!built.tags.contains_key("test:depends_on_broken"));
        assert_eq!(
            built.missing["test:broken_chain"]
                .iter()
                .map(|entry| entry.entry.id.as_str())
                .collect::<Vec<_>>(),
            ["test:absent"]
        );
        assert_eq!(
            built.missing["test:depends_on_broken"]
                .iter()
                .map(|entry| entry.entry.id.as_str())
                .collect::<Vec<_>>(),
            ["test:broken_chain"]
        );
        assert_eq!(built.tags.len() + built.missing.len(), TOTAL_TAGS);
    }
}
