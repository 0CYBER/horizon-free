/// The data of every enabled pack: functions, function tags, predicates.
#[derive(Default)]
pub struct DataStore {
    /// Shared so a call clones the `Arc`, not the whole function: definitions
    /// are immutable once loaded, and regions share the server's copy.
    pub functions: BTreeMap<String, Arc<Function>>,
    /// Function tag id -> entries (`ns:f`, `#ns:tag`), with `required` flags.
    pub function_tags: BTreeMap<String, Vec<TagEntryOf>>,
    pub predicates: BTreeMap<String, serde_json::Value>,
    /// `item_modifier` files, for `/item modify`.
    pub item_modifiers: BTreeMap<String, serde_json::Value>,
    /// `slot_source` definitions, evaluated against a command's live accessor.
    pub slot_sources: BTreeMap<String, serde_json::Value>,
    /// Slot-source tags belong to the same loaded snapshot as their definitions.
    pub slot_source_tags: BTreeMap<String, Vec<TagEntryOf>>,
    /// Registry-definition parse errors reject the candidate, retaining the loaded snapshot.
    pub slot_source_errors: Vec<(String, String)>,
    /// The content tables' raw files from the packs after the built-in one:
    /// Server JSON resources (recipes, loot, enchantments, songs, instruments,
    /// predicates, modifiers, advancements, registries, data maps and tags), by
    /// `<kind-dir>/<ns>:<path>`, each id's files in pack order. The tables
    /// merge them over what they read from the resource root.
    pub files: BTreeMap<String, Vec<Vec<u8>>>,
    /// Which of the loaded packs (its place in the list) supplied each version in `files`.
    pub suppliers: BTreeMap<String, Vec<usize>>,
    /// Functions that failed to parse (id, message), for logging.
    pub errors: Vec<(String, String)>,
    /// The loaded packs' `pack.mcmeta` filters, lowest pack first. Each has
    /// already hidden what it matches of the packs below it here; the tables
    /// apply them to the resource root, below every pack.
    pub filters: Vec<PackFilter>,
}
/// The mob variant registries a world's packs add entries to
/// (`RegistryDataLoader.WORLDGEN_REGISTRIES`), which `SpawnRegistries` reads.
pub const MOB_VARIANT_KINDS: [&str; 12] = [
    "pig_variant",
    "cow_variant",
    "chicken_variant",
    "cat_variant",
    "wolf_variant",
    "frog_variant",
    "zombie_nautilus_variant",
    "pig_sound_variant",
    "cow_sound_variant",
    "chicken_sound_variant",
    "cat_sound_variant",
    "wolf_sound_variant",
];
const CONTENT_KINDS: &[&str] = &[
    "advancement",
    "banner_pattern",
    "block_transformer",
    "chat_type",
    "context_float_provider",
    "context_int_provider",
    "damage_type",
    "data_maps",
    "decorated_pot_pattern",
    "dialog",
    "dimension_type",
    "dispense_behavior",
    "enchantment",
    "enchantment_provider",
    "instrument",
    "item_modifier",
    "jukebox_song",
    "loot_modifiers",
    "loot_table",
    "painting_variant",
    "predicate",
    "recipe",
    "recipe_filter",
    "sulfur_cube_archetype",
    "test_environment",
    "test_instance",
    "timeline",
    "trade_set",
    "trial_spawner",
    "trim_material",
    "trim_pattern",
    "villager_trade",
    "world_clock",
];

// Nested registries read by the content tables, including the holder IDs
// needed to bind biome and structure tags in loot conditions.
const WORLDGEN_KINDS: [&str; 3] = [
    "worldgen/biome",
    "worldgen/block_state_provider",
    "worldgen/structure",
];

/// `<kind-dir>/<ns>:<path>` for a pack file the content tables read (entries in
/// [`CONTENT_KINDS`], [`MOB_VARIANT_KINDS`], and `tags/<sub>/`, where the id
/// keeps the sub path so a nested tag kind stays addressable).
fn content_id(file: &str) -> Option<String> {
    let rest = file.strip_prefix("data/")?;
    let (ns, rest) = rest.split_once('/')?;
    let (kind, rest) = rest.split_once('/')?;
    if kind == "worldgen" {
        return WORLDGEN_KINDS.into_iter().find_map(|dir| {
            let id = resource_id(file, dir, ".json")?;
            Some(format!("{dir}/{id}"))
        });
    }
    // A tag id is `{ns}:{path-under-tags}` (`tags/worldgen/biome/
    // test:sub/mytag`), the whole path after the namespace, so nested
    // registries keep their directory (`TagLoader`'s id shape).
    if kind == "tags" {
        return Some(format!("tags/{ns}:{}", rest.strip_suffix(".json")?));
    }
    let path = rest.strip_suffix(".json")?;
    (CONTENT_KINDS.contains(&kind) || MOB_VARIANT_KINDS.contains(&kind))
        .then(|| format!("{kind}/{ns}:{path}"))
}
/// Whether `filter` hides the file a [`DataStore::files`] key names:
/// `<kind>/<ns>:<path>` is `data/<ns>/<kind>/<path>.json`, tags included
/// (`tags/<ns>:<registry>/<path>`).
pub fn hides_content(filter: &PackFilter, key: &str) -> bool {
    // The last slash before the namespace separator ends the kind, even
    // for a nested registry and a resource with slashes in its path.
    key.split_once(':')
        .and_then(|(head, _)| head.rfind('/'))
        .map(|at| (&key[..at], &key[at + 1..]))
        .is_some_and(|(kind, id)| filter.hides_resource(kind, id, ".json"))
}
/// `ns:path` for a file `data/<ns>/<kind>/<path>.<ext>`.
fn resource_id(file: &str, kind: &str, ext: &str) -> Option<String> {
    let rest = file.strip_prefix("data/")?;
    let (ns, rest) = rest.split_once('/')?;
    let path = rest
        .strip_prefix(kind)?
        .strip_prefix('/')?
        .strip_suffix(ext)?;
    Some(format!("{ns}:{path}"))
}
/// The entry files of mods' datapack registries in `packs`, lowest pack first: each file
/// `data/<entry namespace>/<registry namespace>/<registry path>/<entry>.json` of a registry
/// in `registries` (`(namespace, path)` of its key), by that path, each path's versions in
/// pack order, each with its pack's id. Only the highest accepted version is read into
/// the returned map. `fallback` permits trying lower versions after a condition refusal;
/// registered conditions disable fallback so losing callbacks never run. The folders
/// are the mods' own, so the fixed kinds `DataStore` lists never cover them.
pub fn registry_files(
    packs: &[&DataPack],
    registries: &[(&str, &str)],
    fallback: bool,
    mut accepts: impl FnMut(&str, &str, &[u8]) -> bool,
) -> Result<BTreeMap<String, Vec<(String, Vec<u8>)>>, Box<mod_api::DatapackLoadError>> {
    let mut kinds: Vec<&str> = registries.iter().map(|(namespace, _)| *namespace).collect();
    kinds.sort_unstable();
    kinds.dedup();
    let mut sources: BTreeMap<String, Vec<&DataPack>> = BTreeMap::new();
    for pack in packs {
        for file in pack.list_kinds(&kinds) {
            let in_registry = file
                .strip_prefix("data/")
                .and_then(|rest| rest.split_once('/'))
                .is_some_and(|(_, rest)| {
                    file.ends_with(".json")
                        && registries.iter().any(|(namespace, path)| {
                            rest.strip_prefix(namespace)
                                .and_then(|rest| rest.strip_prefix('/'))
                                .and_then(|rest| rest.strip_prefix(path))
                                .is_some_and(|rest| rest.starts_with('/'))
                        })
                });
            if in_registry {
                sources.entry(file).or_default().push(pack);
            }
        }
    }
    let mut files = BTreeMap::new();
    let mut total = 0;
    for (file, packs) in sources {
        for pack in packs.into_iter().rev() {
            // Read at most the custom-registry limit plus a refusal byte, including
            // decompressed output. No losing payload remains resident.
            let bytes = pack
                .source
                .read_head(&file, mod_api::MAX_DATAPACK_ENTRY_BYTES as u64 + 1)
                .unwrap_or_default();
            let oversized = bytes.len() > mod_api::MAX_DATAPACK_ENTRY_BYTES;
            if oversized || accepts(&file, &pack.id, &bytes) {
                total += bytes.len();
                if !oversized && total > mod_api::MAX_SNAPSHOT_BYTES {
                    let (namespace, path) = registries
                        .iter()
                        .find(|(namespace, path)| {
                            file.splitn(3, '/').nth(2).is_some_and(|rest| {
                                rest.starts_with(&format!("{namespace}/{path}/"))
                            })
                        })
                        .expect("listed custom registry file");
                    let rest = file.strip_prefix("data/").unwrap();
                    let (entry_namespace, rest) = rest.split_once('/').unwrap();
                    let entry = rest
                        .strip_prefix(&format!("{namespace}/{path}/"))
                        .unwrap()
                        .strip_suffix(".json")
                        .unwrap();
                    return Err(Box::new(mod_api::DatapackLoadError {
                        registry: format!("{namespace}:{path}"),
                        entry: format!("{entry_namespace}:{entry}"),
                        file,
                        pack: pack.id.clone(),
                        reason: mod_api::DatapackLoadReason::CandidateTooLarge,
                    }));
                }
                files.insert(file.clone(), vec![(pack.id.clone(), bytes)]);
                break;
            }
            if !fallback {
                break;
            }
        }
    }
    Ok(files)
}

impl DataStore {
    pub fn load(packs: &[&DataPack]) -> Self {
        Self::load_impl(packs, None)
    }
    /// Command resources and function tags share the owning server load's
    /// conditions; raw JSON stacks remain intact for world-table readers.
    pub fn load_with_conditions(
        packs: &[&DataPack],
        conditions: &horizon_world::conditions::LoadConditions,
    ) -> Self {
        Self::load_impl(packs, Some(conditions))
    }
    fn load_impl(
        packs: &[&DataPack],
        conditions: Option<&horizon_world::conditions::LoadConditions>,
    ) -> Self {
        let mut s = Self::default();
        // Ids with an entry in `s.errors`, so an override scans the errors only
        // when a lower pack's copy of that function failed.
        let mut failed_functions = std::collections::BTreeSet::<String>::new();
        for (place, pack) in packs.iter().enumerate() {
            // `MultiPackResourceManager`: a pack's filter hides the matching
            // files of every pack pushed before it.
            if let Some(filter) = pack.filter() {
                s.hide_lower(&filter);
                s.filters.push(filter);
            }
            // `tags` walks the whole tags tree, so a `tags/function` file is
            // listed by both kinds: handle every file once.
            let mut seen = std::collections::BTreeSet::new();
            let builtin = pack.id == "vanilla";
            // `list_kinds` walks them in name order.
            // When the built-in pack is loaded with no lower pack files to
            // shadow (`s.files.is_empty()`), the content-id branch below is
            // never entered, so only command/predicate/slot-source kinds are
            // needed.
            let mut load_kinds: Vec<&str> = if builtin && s.files.is_empty() {
                vec![
                    "function",
                    "item_modifier",
                    "predicate",
                    "slot_source",
                    "tags/function",
                    "tags/slot_source",
                ]
            } else {
                CONTENT_KINDS
                    .iter()
                    .copied()
                    .chain(MOB_VARIANT_KINDS)
                    .chain(["function", "slot_source", "tags"])
                    .chain(WORLDGEN_KINDS)
                    .collect()
            };
            load_kinds.sort_unstable();
            for f in pack.list_kinds(&load_kinds) {
                if !seen.insert(f.clone()) {
                    continue;
                }
                // Preserve JSON stacks independently of the command views
                // below. World-table readers evaluate the winning resource's
                // conditions using their captured server inventory.
                // The tables read the built-in pack from the resource root,
                // under every pack. A pack selected below it still loses to
                // it, so its file for a path the built-in pack has is
                // followed by the built-in one (`MultiPackResourceManager`
                // opens the selected packs lowest first).
                if let Some(id) = content_id(&f)
                    && (!builtin || s.files.contains_key(&id))
                    && let Some(bytes) = pack.read(&f)
                {
                    s.suppliers.entry(id.clone()).or_default().push(place);
                    s.files.entry(id).or_default().push(bytes);
                }
                if let Some(id) = resource_id(&f, "function", ".mcfunction") {
                    // `ServerFunctionLibrary.reload` compiles only the top
                    // pack's file (`listMatchingResources`): when it cannot be
                    // read or fails `CommandFunction.fromLines`, the function
                    // is gone, and a lower pack's copy or error never counts.
                    s.functions.remove(&id);
                    if failed_functions.remove(&id) {
                        s.errors.retain(|(old, _)| old != &id);
                    }
                    match pack
                        .source
                        .read(&f)
                        .map_err(|error| error.to_string())
                        .and_then(|bytes| parse_function(&id, &String::from_utf8_lossy(&bytes)))
                    {
                        Ok(func) => {
                            s.functions.insert(id, Arc::new(func));
                        }
                        Err(e) => {
                            failed_functions.insert(id.clone());
                            s.errors.push((id, e));
                        }
                    }
                } else if let Some(id) = resource_id(&f, "tags/function", ".json")
                    && let Some(bytes) = pack.read(&f)
                    && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes)
                {
                    merge_tag(s.function_tags.entry(id).or_default(), &v);
                } else if let Some(id) = resource_id(&f, "predicate", ".json")
                    && let Some(bytes) = pack.read(&f)
                    && let Ok(v) = serde_json::from_slice(&bytes)
                {
                    s.predicates.insert(id, v);
                } else if let Some(id) = resource_id(&f, "item_modifier", ".json")
                    && let Some(bytes) = pack.read(&f)
                    && let Ok(v) = serde_json::from_slice(&bytes)
                {
                    s.item_modifiers.insert(id, v);
                } else if let Some(id) = resource_id(&f, "tags/slot_source", ".json")
                    && let Some(bytes) = pack.read(&f)
                    && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes)
                {
                    merge_tag(s.slot_source_tags.entry(id).or_default(), &v);
                } else if let Some(id) = resource_id(&f, "slot_source", ".json") {
                    // ResourceManagerRegistryLoadTask.load decodes only the
                    // winning resource, not shadowed definitions or errors:
                    // one it cannot read fails the load (PendingRegistration.loadFromResource).
                    s.slot_sources.remove(&id);
                    s.slot_source_errors.retain(|(old, _)| old != &id);
                    match pack
                        .source
                        .read(&f)
                        .map_err(|error| error.to_string())
                        .and_then(|bytes| {
                            serde_json::from_slice(&bytes).map_err(|error| error.to_string())
                        }) {
                        Ok(value) => {
                            s.slot_sources.insert(id, value);
                        }
                        Err(error) => s.slot_source_errors.push((id, error)),
                    }
                }
            }
        }
        if let Some(conditions) = conditions {
            s.predicates
                .retain(|id, value| conditions.allows_id(value, "predicate", id));
            s.item_modifiers
                .retain(|id, value| conditions.allows_id(value, "item_modifier", id));
        }
        s
    }
    /// Drops what the packs loaded so far hold of the files `filter` hides
    /// (`FallbackResourceManager`'s `PackEntry.filterAll`): a filtering
    /// pack and the packs above it start those ids afresh.
    fn hide_lower(&mut self, filter: &PackFilter) {
        self.files.retain(|key, _| !hides_content(filter, key));
        self.suppliers.retain(|key, _| !hides_content(filter, key));
        self.functions
            .retain(|id, _| !filter.hides_resource("function", id, ".mcfunction"));
        self.errors
            .retain(|(id, _)| !filter.hides_resource("function", id, ".mcfunction"));
        self.function_tags
            .retain(|id, _| !filter.hides_resource("tags/function", id, ".json"));
        self.predicates
            .retain(|id, _| !filter.hides_resource("predicate", id, ".json"));
        self.item_modifiers
            .retain(|id, _| !filter.hides_resource("item_modifier", id, ".json"));
        self.slot_sources
            .retain(|id, _| !filter.hides_resource("slot_source", id, ".json"));
        self.slot_source_errors
            .retain(|(id, _)| !filter.hides_resource("slot_source", id, ".json"));
        self.slot_source_tags
            .retain(|id, _| !filter.hides_resource("tags/slot_source", id, ".json"));
    }
    /// `ServerFunctionLibrary.getTag`: only valid function tags expand
    /// (nested tags included, each function once, each tag resolved once).
    pub fn tag_functions(&self, id: &str) -> Vec<String> {
        let invalid = self.invalid_function_tags(id);
        self.expand(id, &invalid)
            .into_iter()
            .map(str::to_owned)
            .collect()
    }
    /// Whether `TagLoader.tryBuildTag` refused this function tag: a required
    /// member (or a required child tag, transitively) is missing or invalid.
    /// `FunctionArgument`'s runtime lookup reports such a tag, and an unknown
    /// one, as `arguments.function.tag.unknown`.
    pub fn function_tag_invalid(&self, id: &str) -> bool {
        self.invalid_function_tags(id).contains(id)
    }
    /// `TagLoader.tryBuildTag`: missing required members invalidate their tag and
    /// required parents. Optional invalid children contribute nothing.
    /// Resolve against the current accepted function map, without caching a
    /// candidate store or changing the existing expansion's cycle handling.
    fn invalid_function_tags<'a>(&'a self, id: &'a str) -> std::collections::HashSet<&'a str> {
        let mut invalid = std::collections::HashSet::new();
        let mut parents: std::collections::HashMap<&str, Vec<&str>> =
            std::collections::HashMap::new();
        let mut seen = std::collections::HashSet::new();
        let mut pending = vec![id];
        while let Some(tag) = pending.pop() {
            if !seen.insert(tag) {
                continue;
            }
            let Some(entries) = self.function_tags.get(tag) else {
                invalid.insert(tag);
                continue;
            };
            for (entry, required, remove) in entries {
                if *remove {
                    continue;
                }
                if let Some(child) = entry.strip_prefix('#') {
                    pending.push(child);
                    if *required {
                        parents.entry(child).or_default().push(tag);
                    }
                } else if *required && !self.functions.contains_key(entry) {
                    invalid.insert(tag);
                }
            }
        }
        pending.extend(invalid.iter().copied());
        while let Some(child) = pending.pop() {
            for &parent in parents.get(child).into_iter().flatten() {
                if invalid.insert(parent) {
                    pending.push(parent);
                }
            }
        }
        invalid
    }
    /// Expands a tag keeping first-seen order, as if every reference were expanded afresh
    /// with the tags being expanded at that moment (the stack of open tags) disabled: a tag
    /// that is open again contributes nothing, which ends reference cycles.
    ///
    /// The walk uses an explicit stack, so a long chain cannot overflow the call stack, and a
    /// finished tag is remembered so that a shared tag is not walked again, with two limits:
    /// - Only a tag that is on no cycle is remembered: its walk reaches no tag that can be
    ///   open when it is asked for again (such a tag would reach it back), so its list is the
    ///   same whenever it is built. A tag on a cycle (its list can be cut short by the tags
    ///   open above it) is handed to the entry that asked for it and walked again by the
    ///   next one.
    /// - A remembered list is freed once its last reference has been applied (references are
    ///   counted in a first pass), and what stays is charged by the storage it holds, capped
    ///   at `cache_cap` list slots: a list that would pass the cap is not remembered, and
    ///   its tag is walked again, so the result is the same, only slower.
    ///
    /// A walk of more than [`MAX_EXPAND_STEPS`] entries (only a crafted pack with cycles
    /// gets there) is refused with a warning: the tag resolves to no functions.
    fn expand<'a>(
        &'a self,
        root: &'a str,
        invalid: &std::collections::HashSet<&'a str>,
    ) -> Vec<&'a str> {
        self.expand_with(root, invalid, MAX_RETAINED_TAG_MEMBERS)
    }
    fn expand_with<'a>(
        &'a self,
        root: &'a str,
        invalid: &std::collections::HashSet<&'a str>,
        cache_cap: usize,
    ) -> Vec<&'a str> {
        use std::collections::{HashMap, HashSet};
        struct Frame<'a> {
            id: &'a str,
            entries: &'a [TagEntryOf],
            next: usize,
            out: Vec<&'a str>,
            seen: HashSet<&'a str>,
        }
        struct Finished<'a> {
            id: &'a str,
            list: Vec<&'a str>,
        }
        // How many entries still have to read each tag's finished members, and which tags
        // are on a cycle (Tarjan's strongly connected components, without recursion).
        let mut refs: HashMap<&'a str, usize> = HashMap::new();
        let mut cyclic: HashSet<&'a str> = HashSet::new();
        if !invalid.contains(root)
            && let Some(entries) = self.function_tags.get(root)
        {
            let mut index: HashMap<&'a str, usize> = HashMap::from([(root, 0)]);
            let mut low: HashMap<&'a str, usize> = HashMap::from([(root, 0)]);
            let mut members: Vec<&'a str> = vec![root];
            let mut on_members: HashSet<&'a str> = HashSet::from([root]);
            let mut calls: Vec<(&'a str, &'a [TagEntryOf], usize)> = vec![(root, entries, 0)];
            while let Some(top) = calls.last_mut() {
                let (tag, entries, at) = (top.0, top.1, top.2);
                top.2 += 1;
                let Some((e, _, _)) = entries.get(at) else {
                    calls.pop();
                    if low[tag] == index[tag] {
                        let mut component = Vec::new();
                        while let Some(n) = members.pop() {
                            on_members.remove(n);
                            component.push(n);
                            if n == tag {
                                break;
                            }
                        }
                        if component.len() > 1 {
                            cyclic.extend(component);
                        }
                    }
                    if let Some(&(parent, _, _)) = calls.last() {
                        let lowest = low[parent].min(low[tag]);
                        low.insert(parent, lowest);
                    }
                    continue;
                };
                let Some(inner) = e.strip_prefix('#').filter(|inner| !invalid.contains(inner))
                else {
                    continue;
                };
                let Some(inner_entries) = self.function_tags.get(inner) else {
                    continue;
                };
                *refs.entry(inner).or_default() += 1;
                if inner == tag {
                    cyclic.insert(tag);
                } else if let Some(&seen_at) = index.get(inner) {
                    if on_members.contains(inner) {
                        let lowest = low[tag].min(seen_at);
                        low.insert(tag, lowest);
                    }
                } else {
                    let n = index.len();
                    index.insert(inner, n);
                    low.insert(inner, n);
                    members.push(inner);
                    on_members.insert(inner);
                    calls.push((inner, inner_entries, 0));
                }
            }
        }
        let mut done: HashMap<&'a str, Vec<&'a str>> = HashMap::new();
        let mut retained = 0usize;
        // Open tags and where they are on the stack.
        let mut open: HashMap<&'a str, usize> = HashMap::new();
        let mut stack: Vec<Frame<'a>> = Vec::new();
        let start =
            |id: &'a str, stack: &mut Vec<Frame<'a>>, open: &mut HashMap<&'a str, usize>| {
                if let Some(entries) = self.function_tags.get(id) {
                    open.insert(id, stack.len());
                    stack.push(Frame {
                        id,
                        entries,
                        next: 0,
                        out: Vec::new(),
                        seen: HashSet::new(),
                    });
                }
            };
        if !invalid.contains(root) {
            start(root, &mut stack, &mut open);
        }
        let mut finished: Option<Finished<'a>> = None;
        let mut steps = 0usize;
        let mut result = Vec::new();
        while let Some(frame) = stack.last_mut() {
            let Some((e, _required, remove)) = frame.entries.get(frame.next) else {
                let frame = stack.pop().expect("frame was just borrowed");
                open.remove(frame.id);
                if stack.is_empty() {
                    result = frame.out;
                } else {
                    finished = Some(Finished {
                        id: frame.id,
                        list: frame.out,
                    });
                }
                continue;
            };
            steps += 1;
            if steps > MAX_EXPAND_STEPS {
                log::warn!(
                    "Horizon: function tag {root} takes more than {MAX_EXPAND_STEPS} steps to \
                     expand; it resolves to no functions"
                );
                return Vec::new();
            }
            let inner = e.strip_prefix('#').filter(|inner| !invalid.contains(inner));
            let mut taken: Option<Finished<'a>> = None;
            if let Some(inner) = inner {
                if finished.as_ref().is_some_and(|f| f.id == inner) {
                    taken = finished.take();
                } else if open.contains_key(inner) {
                    // Open again: contributes nothing.
                } else if !done.contains_key(inner) && self.function_tags.contains_key(inner) {
                    // Expand the child first; this entry is revisited afterwards.
                    start(inner, &mut stack, &mut open);
                    continue;
                }
            }
            let members: &[&'a str] = match (&taken, inner) {
                (Some(f), _) => &f.list,
                (None, Some(inner)) => done.get(inner).map_or(&[], Vec::as_slice),
                (None, None) => &[],
            };
            // A removal (a `remove` list's entry, after the file's values)
            // takes an id or a tag's members out of the set built so far; it
            // is optional: an unknown id removes nothing and never
            // invalidates the tag.
            if *remove {
                if e.starts_with('#') {
                    let gone: HashSet<&str> = members.iter().copied().collect();
                    frame.out.retain(|f| !gone.contains(f));
                    frame.seen.retain(|f| !gone.contains(f));
                } else if frame.seen.remove(e.as_str()) {
                    frame.out.retain(|f| *f != e.as_str());
                }
            } else if e.starts_with('#') {
                for &member in members {
                    if frame.seen.insert(member) {
                        frame.out.push(member);
                    }
                }
            } else if let Some((key, _)) = self.functions.get_key_value(e)
                && frame.seen.insert(key)
            {
                frame.out.push(key);
            }
            frame.next += 1;
            // The last entry that reads a tag's members frees them; until then they are kept
            // when they fit the cache.
            let Some(inner) = inner else { continue };
            let left = refs.get_mut(inner).map(|n| {
                *n = n.saturating_sub(1);
                *n
            });
            match taken {
                Some(Finished { mut list, .. })
                    if !cyclic.contains(inner) && left.is_some_and(|n| n > 0) =>
                {
                    // `retain` leaves the allocation; the cache is charged what it holds.
                    list.shrink_to_fit();
                    if retained + list.capacity() <= cache_cap {
                        retained += list.capacity();
                        done.insert(inner, list);
                    }
                }
                Some(_) => {}
                None => {
                    if left == Some(0)
                        && let Some(list) = done.remove(inner)
                    {
                        retained -= list.capacity();
                    }
                }
            }
        }
        result
    }
}
/// Most list slots the expansion of one function tag keeps for tags still to be read (4 Mi,
/// 64 MiB): real tags keep a few; only a crafted pack gets near it. Past it a list is not kept
/// and its tag is walked again.
const MAX_RETAINED_TAG_MEMBERS: usize = 1 << 22;
/// Most tag entries one expansion walks (8 Mi). Real packs walk thousands; only cycles that
/// make shared tags depend on the open tags need more than a few times the entries.
const MAX_EXPAND_STEPS: usize = 1 << 23;
fn normalize(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}
/// An entry of a tag file's `values` or `remove`: its id, whether it is
/// required, and whether it removes (`TagLoader.EntryWithSource.remove`).
type TagEntryOf = (String, bool, bool);

fn merge_tag(slot: &mut Vec<TagEntryOf>, tag: &serde_json::Value) {
    if tag["replace"].as_bool() == Some(true) {
        slot.clear();
    }
    for (key, remove) in [("values", false), ("remove", true)] {
        let Some(entries) = tag[key].as_array() else {
            continue;
        };
        slot.extend(entries.iter().filter_map(|e| {
            match e {
                serde_json::Value::String(s) => Some((hash_normalize(s), true, remove)),
                serde_json::Value::Object(o) => Some((
                    hash_normalize(o.get("id")?.as_str()?),
                    o.get("required")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(true),
                    remove || o.get("remove").and_then(serde_json::Value::as_bool) == Some(true),
                )),
                _ => None,
            }
        }));
    }
}
fn hash_normalize(s: &str) -> String {
    match s.strip_prefix('#') {
        Some(rest) => format!("#{}", normalize(rest)),
        None => normalize(s),
    }
}
