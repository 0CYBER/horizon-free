//! References in the reloadable loot registries, checked before a candidate pack stack is admitted.
//!
//! This follows the holder positions in the 26.3 codecs, rather than treating arbitrary strings
//! in JSON as references. Binding precedes cycle validation (`RegistryDataLoader` and
//! `ReloadableServerRegistries`); tags obey pack order, `replace`, and optional entries.
#[path = "registry_graph/cycles.rs"]
mod cycles;
#[path = "registry_graph/fields.rs"]
mod fields;

use horizon_assets::resource_source::ResourceSource;
use horizon_client::{
    command::args::Registries,
    datapack::{DataPack, DataStore},
    mod_content::VANILLA_ENTRIES,
};
use horizon_client_core::identifier::parse_identifier;
use horizon_world::conditions::{ItemFacts, LoadConditions};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Registry {
    Predicate,
    Modifier,
    Table,
    Float,
    Int,
    Slots,
    Advancement,
}

impl Registry {
    const ALL: [Self; 7] = [
        Self::Predicate,
        Self::Modifier,
        Self::Table,
        Self::Float,
        Self::Int,
        Self::Slots,
        Self::Advancement,
    ];

    fn directory(self) -> &'static str {
        match self {
            Self::Predicate => "predicate",
            Self::Modifier => "item_modifier",
            Self::Table => "loot_table",
            Self::Float => "context_float_provider",
            Self::Int => "context_int_provider",
            Self::Slots => "slot_source",
            Self::Advancement => "advancement",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    registry: Registry,
    id: String,
    tag: bool,
}

impl Key {
    fn element(registry: Registry, id: String) -> Self {
        Self {
            registry,
            id,
            tag: false,
        }
    }

    fn display_id(&self) -> String {
        format!("{}{}", if self.tag { "#" } else { "" }, self.id)
    }

    fn path(&self) -> String {
        format!(
            "{{{}@minecraft:{}}}",
            self.display_id(),
            self.registry.directory()
        )
    }
}

struct Reference {
    registry: Registry,
    name: String,
    path: String,
    tag: bool,
    // Bind every codec holder; traverse only those visited by the owning type's validate method.
    follow: bool,
}

struct Edge {
    target: Key,
    path: String,
    follow: bool,
}

#[derive(Debug)]
pub(in crate::game) struct Error {
    pub lines: Vec<String>,
    pub binding: bool,
    /// The definitions and tags at fault, each with its first problem.
    faulty: BTreeMap<Key, String>,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.lines.join("; "))
    }
}

impl std::error::Error for Error {}

/// The resolved predicate tags also supply the existing predicate evaluator's holder lists.
#[derive(Default)]
pub(super) struct BoundTags(BTreeMap<Key, Vec<String>>);

impl BoundTags {
    pub(super) fn expand_predicates(&self, predicates: &mut BTreeMap<String, Value>) {
        for value in predicates.values_mut() {
            self.expand_condition(value);
        }
    }

    fn expand_condition(&self, value: &mut Value) {
        match value.get("type").and_then(Value::as_str).map(fields::kind) {
            Some("all_of" | "any_of") => {
                if let Some(name) = value["terms"].as_str().and_then(|s| s.strip_prefix('#'))
                    && let Some(id) = parse_identifier(name)
                    && let Some(entries) = self.0.get(&Key {
                        registry: Registry::Predicate,
                        id,
                        tag: true,
                    })
                {
                    value["terms"] =
                        Value::Array(entries.iter().cloned().map(Value::String).collect());
                }
                match value.get_mut("terms") {
                    Some(Value::Array(terms)) => {
                        for term in terms {
                            self.expand_condition(term);
                        }
                    }
                    Some(term) => self.expand_condition(term),
                    None => {}
                }
            }
            Some("inverted") => {
                if let Some(term) = value.get_mut("term") {
                    self.expand_condition(term);
                }
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct Graph {
    fields: fields::Fields,
    errors: BTreeMap<Key, String>,
    values: BTreeMap<Key, Value>,
    tags: BTreeMap<Key, Vec<(String, bool)>>,
    /// The content mods' files among the ones above.
    mods: BTreeMap<Key, ModFile>,
    /// Each contributing mod owns its own range, even when other packs append to the tag.
    tag_mods: BTreeMap<Key, Vec<ModFile>>,
    /// What the file of a mod's own pack replaced, lowest first, with its mod file if it was one.
    under: BTreeMap<Key, Vec<Replaced>>,
    /// The pack of each definition above that is not the built-in one's.
    from: BTreeMap<Key, String>,
}

struct Replaced {
    from: Option<String>,
    result: Result<Value, String>,
    file: Option<ModFile>,
}

#[derive(Clone)]
struct ModFile {
    /// From a pack the mod registered itself, not from the content mods' data.
    registered: bool,
    supplied_bytes: bool,
    owner: String,
    path: String,
    /// Where its entries are in the tag's. Empty for a definition. The mods' files of a tag and
    /// vanilla's are one file, whose first entries are vanilla's and not in here.
    entries: std::ops::Range<usize>,
}

/// The content mods' data, which the built-in pack serves with vanilla's. The data packs that mods
/// register themselves are theirs too.
pub(super) struct ModData<'a> {
    pub source: &'a ResourceSource,
    /// The folder of vanilla's own files, for one a mod's invalid file replaces.
    pub root: &'a std::path::Path,
    /// The stack's items, which an advancement's load conditions may ask about.
    pub items: Option<&'a dyn ItemFacts>,
}

impl ModData<'_> {
    /// Whether `value` loads. Each kind's own loader judges it the same way: of these, only
    /// the advancements' (`Tree::load_with`) knows the items.
    fn allows(&self, conditions: &LoadConditions, key: &Key, value: &Value) -> bool {
        let items = (self.items).filter(|_| key.registry == Registry::Advancement);
        conditions.allows_id_with_items(value, key.registry.directory(), &key.id, items)
    }

    fn owner(&self, pack: &DataPack, path: &str) -> Option<String> {
        (pack.id == "vanilla" && self.source.contains(path))
            .then(|| self.source.owner_of(path).unwrap_or("(unknown)").to_owned())
            .or_else(|| pack.registering_mod().map(str::to_owned))
    }

    fn vanilla(&self, path: &str) -> Option<Value> {
        serde_json::from_slice(&std::fs::read(self.root.join(path)).ok()?).ok()
    }
}

/// What a load leaves out of the content mods' data.
#[derive(Default)]
pub(super) struct SkippedFiles {
    /// The invalid definitions, by `<directory>/<ns>:<path>`.
    files: BTreeMap<String, Skipped>,
    /// Slot-source tags and their entries that name nothing.
    slot_tag_entries: BTreeSet<(String, String)>,
    /// The mods' slot sources that stay.
    pub slot_sources: BTreeSet<String>,
}

#[derive(Default)]
struct Skipped {
    /// The file that now counts in its place: a lower pack's, or vanilla's.
    fallback: Option<Value>,
    /// How many copies from mods' own packs to take off the top.
    copies: usize,
    /// The content mods' file is at fault: no copy under it comes back either.
    all: bool,
}

impl SkippedFiles {
    /// Takes the skipped files out of the content tables' layers, `upper` lying over `lower`.
    pub(super) fn take_out(
        &self,
        lower: &mut BTreeMap<String, Vec<Vec<u8>>>,
        upper: &mut BTreeMap<String, Vec<Vec<u8>>>,
    ) {
        for (key, skipped) in &self.files {
            for _ in 0..skipped.copies {
                if upper.get_mut(key).and_then(Vec::pop).is_none() {
                    lower.get_mut(key).and_then(Vec::pop);
                }
            }
            // A pack above the mods with the same file would have replaced theirs. A pack below
            // the built-in one does not come back, as below any other file that wins and fails.
            for files in [&mut *lower, &mut *upper] {
                if skipped.all || files.get(key).is_some_and(Vec::is_empty) {
                    files.remove(key);
                }
            }
        }
    }

    pub(super) fn contains(&self, key: &str) -> bool {
        self.files.contains_key(key)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.files.is_empty() && self.slot_tag_entries.is_empty()
    }

    /// Takes them out of the parsed `store`.
    pub(super) fn repair(&self, store: &mut DataStore) {
        self.restore("predicate", &mut store.predicates);
        self.restore("item_modifier", &mut store.item_modifiers);
        self.restore("slot_source", &mut store.slot_sources);
        (store.slot_source_errors).retain(|(id, _)| !self.contains(&format!("slot_source/{id}")));
        for (tag, entry) in &self.slot_tag_entries {
            if let Some(entries) = store.slot_source_tags.get_mut(tag) {
                entries.retain(|(name, _, removes)| *removes || name != entry);
            }
        }
    }

    /// Leaves entry `name` out of the slot-source tag `key`; the other tags are bound here.
    fn leave_out(&mut self, key: &Key, name: &str) {
        let nested = name.strip_prefix('#');
        if key.registry == Registry::Slots
            && let Some(id) = parse_identifier(nested.unwrap_or(name))
        {
            let name = nested.map_or_else(|| id.clone(), |_| format!("#{id}"));
            self.slot_tag_entries.insert((key.id.clone(), name));
        }
    }

    fn restore(&self, directory: &str, values: &mut BTreeMap<String, Value>) {
        for (key, skipped) in &self.files {
            let id = key
                .strip_prefix(directory)
                .and_then(|id| id.strip_prefix('/'));
            match (id, &skipped.fallback) {
                (Some(id), Some(fallback)) => {
                    values.insert(id.to_owned(), fallback.clone());
                }
                (Some(id), None) => {
                    values.remove(id);
                }
                (None, _) => {}
            }
        }
    }
}

fn file_id(path: &str, directory: &str) -> Option<String> {
    let (namespace, path) = path.strip_prefix("data/")?.split_once('/')?;
    let path = path
        .strip_prefix(directory)?
        .strip_prefix('/')?
        .strip_suffix(".json")?;
    parse_identifier(&format!("{namespace}:{path}"))
}

fn tag_entries(value: &Value) -> Option<Vec<(String, bool)>> {
    if value
        .get("replace")
        .is_some_and(|replace| !replace.is_boolean())
    {
        return None;
    }
    value
        .get("values")?
        .as_array()?
        .iter()
        .map(|entry| {
            let (name, required) = if let Some(name) = entry.as_str() {
                (name, true)
            } else {
                let name = entry.get("id")?.as_str()?;
                let required = match entry.get("required") {
                    Some(required) => required.as_bool()?,
                    None => true,
                };
                (name, required)
            };
            parse_identifier(name.strip_prefix('#').unwrap_or(name))?;
            Some((name.to_owned(), required))
        })
        .collect()
}

/// One file of the registries in a pack: its key and path, whether it could be read, and what it
/// holds.
type RegistryFile = (Key, String, bool, Result<Value, String>);

/// `pack`'s files of the registries, parsed on the helpers (there are thousands), in the
/// listing's order.
fn read_files(pack: &DataPack) -> Vec<RegistryFile> {
    let mut files = Vec::new();
    for registry in Registry::ALL {
        let elements = registry.directory().to_owned();
        let tags = format!("tags/{elements}");
        for (directory, tag) in [(elements, false), (tags, true)] {
            for path in pack.list_folder(&directory) {
                if let Some(id) = file_id(&path, &directory) {
                    files.push((Key { registry, id, tag }, path));
                }
            }
        }
    }
    let lanes = horizon_client::parallel::helper_lanes().min(8);
    horizon_client::parallel::par_map_on(&files, 64, lanes, |part, out| {
        out.extend(part.iter().map(|(key, path)| {
            let (read, result) = match pack.source().read(path) {
                Ok(bytes) => (
                    true,
                    serde_json::from_slice::<Value>(&bytes).map_err(|error| error.to_string()),
                ),
                Err(error) => (false, Err(error.to_string())),
            };
            (key.clone(), path.clone(), read, result)
        }));
    })
}

/// The built-in pack's files of the registries, read while the world is prepared.
pub(in crate::game) struct PreparedFiles {
    source: ResourceSource,
    files: Vec<RegistryFile>,
}

impl PreparedFiles {
    pub(in crate::game) fn read(source: &ResourceSource) -> Self {
        let files = read_files(&DataPack::from_source("vanilla".into(), source.clone()));
        Self {
            source: source.clone(),
            files,
        }
    }

    /// Whether these are what reading `pack` now gives.
    fn of(&self, pack: &DataPack) -> bool {
        self.source.same_generation(pack.source())
    }
}

/// `RegistryDataLoader.load`: read the selected resources and bind their holders before validation.
/// Includes the same built-in registries as the candidate function library.
/// A content mod's invalid file is left out and logged instead of refusing the load, and so are its
/// slot sources in `refused`, which gives why each is invalid. `prepared` stands for reading the
/// pack it was read from.
pub(super) fn check(
    packs: &[&DataPack],
    mut prepared: Option<PreparedFiles>,
    registries: Registries,
    conditions: &LoadConditions,
    mod_data: &ModData<'_>,
    refused: &BTreeMap<String, String>,
) -> Result<(BoundTags, SkippedFiles), Error> {
    let mut graph = Graph {
        fields: fields::Fields::new(registries),
        ..Graph::default()
    };
    for pack in packs {
        if let Some(filter) = pack.filter() {
            let visible =
                |key: &Key| !filter.hides_resource(key.registry.directory(), &key.id, ".json");
            graph.values.retain(|key, _| visible(key));
            graph.errors.retain(|key, _| visible(key));
            graph.under.retain(|key, _| visible(key));
            graph.from.retain(|key, _| visible(key));
            let tag_visible = |key: &Key| {
                !filter.hides_resource(
                    &format!("tags/{}", key.registry.directory()),
                    &key.id,
                    ".json",
                )
            };
            graph.tags.retain(|key, _| tag_visible(key));
            graph.mods.retain(|key, _| visible(key));
            graph.tag_mods.retain(|key, _| tag_visible(key));
        }
        let files = match prepared.take() {
            Some(prepared) if prepared.of(pack) => prepared.files,
            other => {
                prepared = other;
                read_files(pack)
            }
        };
        for (key, path, supplied_bytes, result) in files {
            let owner = mod_data.owner(pack, &path);
            let registered = pack.registering_mod().is_some();
            if key.tag {
                let Ok(value) = result else {
                    continue;
                };
                // TagFile's codec rejects the whole file if one entry is malformed.
                let Some(additions) = tag_entries(&value) else {
                    continue;
                };
                let entries = graph.tags.entry(key.clone()).or_default();
                if value["replace"].as_bool() == Some(true) {
                    entries.clear();
                    graph.tag_mods.remove(&key);
                }
                let vanilla = value[VANILLA_ENTRIES].as_u64().unwrap_or(0) as usize;
                let start = entries.len() + vanilla.min(additions.len());
                entries.extend(additions);
                if let Some(owner) = owner {
                    let entries = start..entries.len();
                    let file = ModFile {
                        registered,
                        supplied_bytes,
                        owner,
                        path,
                        entries,
                    };
                    graph.tag_mods.entry(key).or_default().push(file);
                }
                continue;
            }
            if !registered {
                graph.under.remove(&key);
            } else if let Some(result) = graph
                .values
                .remove(&key)
                .map(Ok)
                .or_else(|| graph.errors.remove(&key).map(Err))
            {
                graph.under.entry(key.clone()).or_default().push(Replaced {
                    result,
                    file: graph.mods.remove(&key),
                    from: graph.from.remove(&key),
                });
            }
            match owner {
                Some(owner) => {
                    let file = ModFile {
                        registered,
                        supplied_bytes,
                        owner,
                        path: path.clone(),
                        entries: 0..0,
                    };
                    graph.mods.insert(key.clone(), file);
                }
                None => {
                    graph.mods.remove(&key);
                }
            }
            match result {
                Ok(value) => {
                    graph.errors.remove(&key);
                    match pack.id.as_str() {
                        "vanilla" => graph.from.remove(&key),
                        id => graph.from.insert(key.clone(), id.to_owned()),
                    };
                    graph.values.insert(key, value);
                }
                Err(error) => {
                    graph.values.remove(&key);
                    graph.errors.insert(
                        key,
                        format!(
                            "Couldn't parse data file {path} from pack {}: {error}",
                            pack.id
                        ),
                    );
                }
            }
        }
    }
    // Evaluate only winning definitions. A disabled override does not
    // uncover a hidden declaration (including an earlier read error).
    graph
        .values
        .retain(|key, value| mod_data.allows(conditions, key, value));
    for (id, error) in refused {
        let key = Key::element(Registry::Slots, id.clone());
        graph.values.remove(&key);
        graph
            .errors
            .insert(key, format!("slot_source {id}: {error}"));
    }
    let mut skipped = SkippedFiles::default();
    loop {
        graph.drop_dangling_mod_entries(&mut skipped);
        let error = match graph.validate() {
            Ok(tags) => {
                let kept = (graph.mods.into_keys())
                    .filter(|key| key.registry == Registry::Slots && !key.tag);
                skipped.slot_sources = kept.map(|key| key.id).collect();
                return Ok((tags, skipped));
            }
            Err(error) => error,
        };
        // Leaving a file out can unbind another mod's reference to it: check again until what is
        // left is sound, or only a pack's own file is at fault.
        if !graph.skip_mod_files(&error, mod_data, conditions, &mut skipped) {
            return Err(error);
        }
    }
}

impl Graph {
    /// Takes the required entries that name nothing out of the mods' tags. Vanilla refuses the
    /// load for a missing element and drops the whole tag for a missing or looping nested one.
    fn drop_dangling_mod_entries(&mut self, skipped: &mut SkippedFiles) {
        if self.tag_mods.is_empty() {
            return;
        }
        // What a tag in a loop holds is only known once the names of nothing are gone.
        for loops in [false, true] {
            let tags: BTreeSet<Key> = match loops {
                false => self.tags.keys().cloned().collect(),
                true => self.resolve_tags().into_keys().collect(),
            };
            for (key, files) in &mut self.tag_mods {
                let Some(entries) = self.tags.get_mut(key) else {
                    continue;
                };
                let mut removed = 0;
                for file in files {
                    file.entries.start -= removed;
                    file.entries.end -= removed;
                    let kept: Vec<_> = entries[file.entries.clone()]
                        .iter()
                        .filter(|(name, required)| {
                            let nested = name.starts_with('#');
                            let id = parse_identifier(name.strip_prefix('#').unwrap_or(name));
                            let found = id.is_some_and(|id| {
                                let target = Key {
                                    registry: key.registry,
                                    id,
                                    tag: nested,
                                };
                                match nested {
                                    true => tags.contains(&target),
                                    false => self.values.contains_key(&target),
                                }
                            });
                            if *required && !found {
                                let ModFile { owner, path, .. } = file;
                                log::error!(
                                    "mod {owner}: {path}: entry {name} skipped: it names nothing"
                                );
                                skipped.leave_out(key, name);
                            }
                            !*required || found
                        })
                        .cloned()
                        .collect();
                    let end = file.entries.start + kept.len();
                    entries.splice(file.entries.clone(), kept);
                    removed += file.entries.end - end;
                    file.entries.end = end;
                }
            }
        }
    }

    /// Leaves out the content mods' files `error` blames; false when it blames none.
    fn skip_mod_files(
        &mut self,
        error: &Error,
        mod_data: &ModData<'_>,
        conditions: &LoadConditions,
        skipped: &mut SkippedFiles,
    ) -> bool {
        let mut left_out = false;
        for (key, problem) in &error.faulty {
            let file = if key.tag {
                self.tag_mods.get_mut(key).and_then(Vec::pop)
            } else {
                self.mods.remove(key)
            };
            let Some(ModFile {
                registered,
                supplied_bytes,
                owner,
                path,
                entries,
            }) = file
            else {
                continue;
            };
            left_out = true;
            horizon_mod_package::skipped_data::report(&owner, &path, problem);
            if key.tag {
                if let Some(all) = self.tags.get_mut(key) {
                    let mods: Vec<_> = all.splice(entries, []).collect();
                    for (name, _) in mods.iter().filter(|entry| !all.contains(entry)) {
                        skipped.leave_out(key, name);
                    }
                }
                continue;
            }
            self.errors.remove(key);
            self.values.remove(key);
            let directory = key.registry.directory();
            let allowed = |value: &Value| mod_data.allows(conditions, key, value);
            // A mod's own pack gives way to what it replaced. The content mods' data is one
            // layer with vanilla's, so only vanilla's own file is under it.
            self.from.remove(key);
            let fallback = if registered {
                // A filter may have removed the lower definition. Only restore what
                // the selected stack actually contained, including a lower parse error.
                self.under
                    .get_mut(key)
                    .and_then(Vec::pop)
                    .and_then(|below| {
                        if let Some(pack) = below.from {
                            self.from.insert(key.clone(), pack);
                        }
                        if let Some(file) = below.file {
                            self.mods.insert(key.clone(), file);
                        }
                        match below.result {
                            Ok(value) => Some(value).filter(allowed),
                            Err(error) => {
                                self.errors.insert(key.clone(), error);
                                None
                            }
                        }
                    })
            } else {
                mod_data.vanilla(&path).filter(allowed)
            };
            if let Some(value) = &fallback {
                self.values.insert(key.clone(), value.clone());
            }
            let record = (skipped.files)
                .entry(format!("{directory}/{}", key.id))
                .or_default();
            record.fallback = fallback;
            record.copies += usize::from(registered && supplied_bytes);
            record.all |= !registered;
        }
        left_out
    }

    /// `TagLoader.build`: resolve nested tags; missing optional entries contribute no holders.
    fn resolve_tag(
        &self,
        key: &Key,
        active: &mut BTreeSet<Key>,
        resolved_tags: &mut BTreeMap<Key, Option<Vec<String>>>,
    ) -> Option<Vec<String>> {
        if let Some(resolved) = resolved_tags.get(key) {
            return resolved.clone();
        }
        let entries = self.tags.get(key)?;
        if !active.insert(key.clone()) {
            return None;
        }
        let mut resolved = Vec::new();
        for (name, required) in entries {
            let nested = name.starts_with('#');
            let id = parse_identifier(name.strip_prefix('#').unwrap_or(name));
            let target = id.map(|id| Key {
                registry: key.registry,
                id,
                tag: nested,
            });
            let values = target.and_then(|target| {
                if nested {
                    self.resolve_tag(&target, active, resolved_tags)
                } else {
                    // A required entry uses the writable registry lookup, creating an unbound
                    // holder when missing. Registry.freeze reports that value, not a missing tag.
                    (*required || self.values.contains_key(&target)).then_some(vec![target.id])
                }
            });
            match values {
                Some(values) => {
                    for id in values {
                        if !resolved.contains(&id) {
                            resolved.push(id);
                        }
                    }
                }
                None if *required => {
                    active.remove(key);
                    resolved_tags.insert(key.clone(), None);
                    return None;
                }
                None => {}
            }
        }
        active.remove(key);
        resolved_tags.insert(key.clone(), Some(resolved.clone()));
        Some(resolved)
    }

    /// What every tag that resolves holds.
    fn resolve_tags(&self) -> BTreeMap<Key, Vec<String>> {
        let mut resolved = BTreeMap::new();
        for key in self.tags.keys() {
            let _ = self.resolve_tag(key, &mut BTreeSet::new(), &mut resolved);
        }
        (resolved.into_iter())
            .filter_map(|(key, ids)| Some((key, ids?)))
            .collect()
    }

    /// `ReloadableServerRegistries.validateLootRegistries`: check the fully bound holder graph.
    fn validate(&mut self) -> Result<BoundTags, Error> {
        let tags = BoundTags(self.resolve_tags());
        let mut graph = BTreeMap::<Key, Vec<Edge>>::new();
        let mut origins = BTreeMap::new();
        let mut missing = BTreeMap::<(Registry, bool), BTreeSet<String>>::new();
        let mut errors: Vec<_> = self.errors.values().cloned().collect();
        let mut faulty = self.errors.clone();
        let unbound = |target: &Key| {
            let directory = target.registry.directory();
            format!("no {directory} {} exists", target.display_id())
        };
        // Writable lookups create every required element holder, even in a tag whose other
        // entries fail to resolve. Freeze then reports these before unbound tag holders.
        for (key, entries) in &self.tags {
            for (name, required) in entries {
                if *required
                    && !name.starts_with('#')
                    && let Some(id) = parse_identifier(name)
                    && let target = Key::element(key.registry, id)
                    && !self.values.contains_key(&target)
                {
                    let ids = missing.entry((key.registry, false)).or_default();
                    ids.insert(target.id);
                }
            }
        }
        for (key, value) in &self.values {
            let mut edges = Vec::new();
            let references = match fields::references(value, key.registry, &mut self.fields) {
                Ok(references) => references,
                Err(problems) => {
                    faulty.insert(key.clone(), problems.join("; "));
                    errors.extend(problems.into_iter().map(|problem| {
                        let (ns, name) = key.id.split_once(':').expect("canonical resource id");
                        let pack = self.from.get(key).map_or("vanilla", String::as_str);
                        format!(
                            "Couldn't parse data file data/{ns}/{}/{name}.json from pack {pack} {}{problem}",
                            key.registry.directory(),
                            key.path()
                        )
                    }));
                    continue;
                }
            };
            for reference in references {
                let reference = match reference {
                    fields::Reference::Holder(reference) => reference,
                    fields::Reference::Origin(path) => {
                        origins.entry(key.clone()).or_insert(path);
                        continue;
                    }
                };
                let Some(id) = parse_identifier(&reference.name) else {
                    (faulty.entry(key.clone()))
                        .or_insert_with(|| format!("invalid identifier {}", reference.name));
                    errors.push(format!(
                        "Couldn't parse data file {}{}: Invalid identifier {}",
                        key.path(),
                        reference.path,
                        reference.name
                    ));
                    continue;
                };
                let target = Key {
                    registry: reference.registry,
                    id,
                    tag: reference.tag,
                };
                let bound = if target.tag {
                    tags.0.contains_key(&target)
                } else {
                    self.values.contains_key(&target)
                };
                if !bound {
                    (faulty.entry(key.clone())).or_insert_with(|| unbound(&target));
                    missing
                        .entry((target.registry, target.tag))
                        .or_default()
                        .insert(target.id.clone());
                }
                edges.push(Edge {
                    target,
                    path: reference.path,
                    follow: reference.follow,
                });
            }
            graph.insert(key.clone(), edges);
        }
        for ((registry, tag), ids) in missing {
            errors.push(format!(
                "Unbound {} in registry ResourceKey[minecraft:root / minecraft:{}]: [{}]",
                if tag { "tags" } else { "values" },
                registry.directory(),
                ids.into_iter().collect::<Vec<_>>().join(", "),
            ));
        }
        if !errors.is_empty() {
            return Err(Error {
                lines: errors,
                binding: true,
                faulty,
            });
        }
        for (key, entries) in &tags.0 {
            graph.insert(
                key.clone(),
                entries
                    .iter()
                    .enumerate()
                    .map(|(index, id)| Edge {
                        target: Key::element(key.registry, id.clone()),
                        path: format!("[{index}]"),
                        follow: true,
                    })
                    .collect(),
            );
        }
        let mut problems = Vec::new();
        if !origins.is_empty() {
            for (root, table) in &self.values {
                // `LootDataType.TABLE`: the root table sets the context for
                // all holders it validates. These are the sets without ORIGIN.
                if root.registry == Registry::Table
                    && matches!(
                        table["type"].as_str().map(fields::kind),
                        Some("empty" | "barter" | "entity_interact" | "enchanted_item")
                    )
                    && let Some(path) = required_origin(&graph, &origins, root)
                {
                    let problem = "Parameters [<parameter minecraft:origin>] are not provided in this context";
                    faulty.insert(root.clone(), problem.to_owned());
                    problems.push(format!("  {path}: [Error] {problem}"));
                }
            }
        }
        let mut acyclic = BTreeSet::new();
        let mut cycles = cycles::Report::default();
        for root in self
            .values
            .keys()
            .filter(|key| key.registry != Registry::Advancement)
        {
            walk(
                &graph,
                root,
                None,
                &mut BTreeMap::new(),
                &mut acyclic,
                &mut cycles,
                &mut |key, active, start| {
                    // One of the mods' files in the loop has to go: the one that closes it, if
                    // any, and a tag, which vanilla and other mods share, only for want of another.
                    let members = active
                        .iter()
                        .filter_map(|(key, depth)| (*depth >= start).then_some(key));
                    let files = std::iter::once(key).chain(members);
                    let key = files
                        .filter(|key| {
                            self.mods.contains_key(key)
                                || self
                                    .tag_mods
                                    .get(key)
                                    .is_some_and(|files| !files.is_empty())
                        })
                        .min_by_key(|key| key.tag);
                    if let Some(key) = key {
                        faulty.insert(key.clone(), "it refers to itself".to_owned());
                    }
                },
            );
        }
        let report = match (cycles.message(), problems.is_empty()) {
            (None, true) => None,
            (Some(report), true) => Some(report),
            (cycle_report, false) => {
                let mut report = cycle_report
                    .unwrap_or_else(|| String::from("Found validation problems in loot data: :"));
                for problem in problems {
                    report.push('\n');
                    report.push_str(&problem);
                }
                Some(report)
            }
        };
        if let Some(report) = report {
            Err(Error {
                lines: vec![report],
                binding: false,
                faulty,
            })
        } else {
            Ok(tags)
        }
    }
}

/// `LootContextUser.validateContextUsage` through the holders that
/// `Validatable.validateHolder` follows, including named number providers.
fn required_origin(
    graph: &BTreeMap<Key, Vec<Edge>>,
    origins: &BTreeMap<Key, String>,
    root: &Key,
) -> Option<String> {
    let mut pending = vec![(root, root.path())];
    let mut seen = BTreeSet::new();
    while let Some((key, path)) = pending.pop() {
        if !seen.insert(key) {
            continue;
        }
        if let Some(at) = origins.get(key) {
            return Some(format!("{path}{at}"));
        }
        for edge in graph[key].iter().filter(|edge| edge.follow) {
            pending.push((
                &edge.target,
                format!("{path}{}->{}", edge.path, edge.target.path()),
            ));
        }
    }
    None
}

fn walk(
    graph: &BTreeMap<Key, Vec<Edge>>,
    key: &Key,
    parent: Option<&cycles::Step<'_>>,
    active: &mut BTreeMap<Key, usize>,
    acyclic: &mut BTreeSet<Key>,
    cycles: &mut cycles::Report,
    closes_loop: &mut impl FnMut(&Key, &BTreeMap<Key, usize>, usize),
) {
    if acyclic.contains(key) {
        return;
    }
    active.insert(key.clone(), active.len());
    let before = cycles.count;
    for edge in &graph[key] {
        if !edge.follow {
            continue;
        }
        let here = cycles::Step { parent, key, edge };
        if let Some(&start) = active.get(&edge.target) {
            closes_loop(key, active, start);
            cycles.record(&here);
        } else {
            walk(
                graph,
                &edge.target,
                Some(&here),
                active,
                acyclic,
                cycles,
                closes_loop,
            );
        }
    }
    active.remove(key);
    if before == cycles.count {
        acyclic.insert(key.clone());
    }
}

#[cfg(test)]
#[path = "registry_graph/tests.rs"]
mod tests;
