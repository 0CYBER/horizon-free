//! Data packs in the game: functions (`/function`, `/return`, tick and load
//! tags, `/schedule`), predicates, `/reload` and `/datapack`.
#[path = "functions/loading.rs"]
mod loading;
#[path = "functions/registry_graph.rs"]
mod registry_graph;
pub(super) use registry_graph::PreparedFiles;
#[path = "functions/slot_sources.rs"]
mod slot_sources;

use super::{
    Game,
    commands::{
        R, Target, err,
        execute::{ExecState, Source},
    },
};
use horizon_assets::resource_source::{Resource, ResourceSource};
use horizon_client::{
    command::{Arg, Context},
    crafting::mod_recipes::SkippedRecipes,
    creative::Creative,
    datapack::{self, DataPack, DataStore, Function},
    save,
    scoreboard::bracketed,
    text::{self, Text},
};
use horizon_core::nbt::Tag;
use horizon_world::pack_filter::PackFilter;
use mod_api::__private::reload::ReloadStageError;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// Vanilla `TimerQueue`: scheduled function/tag events ordered by `(time, seq)`
/// with an `(id, time)` index so non-due ticks inspect only the earliest entry,
/// due-event bursts pop in `O(log n)`, duplicate `(id, time)` scheduling is
/// suppressed in `O(1)`, and `remove(id)` clears only that id's entries.
#[derive(Clone, Debug, Default)]
pub(super) struct TimerQueue {
    /// Pending events ordered by `(trigger_time, seq)`.
    queue: BTreeMap<(i64, u64), Arc<str>>,
    /// Maps each scheduled `id` (`ns:function` or `#ns:tag`) to `trigger_time -> seq`.
    by_id: HashMap<Arc<str>, HashMap<i64, u64>>,
    next_seq: u64,
}

impl TimerQueue {
    pub(super) fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.queue.len()
    }

    #[cfg(test)]
    pub(super) fn clear(&mut self) {
        self.queue.clear();
        self.by_id.clear();
    }

    /// Schedule `id` at `time`, ignoring an existing `(id, time)` entry as in
    /// vanilla `TimerQueue.schedule`.
    pub(super) fn schedule(&mut self, id: &str, time: i64) -> bool {
        if let Some((existing, times)) = self.by_id.get_key_value(id) {
            if times.contains_key(&time) {
                return false;
            }
            let key = Arc::clone(existing);
            self.next_seq = self.next_seq.wrapping_add(1);
            let seq = self.next_seq;
            self.by_id
                .get_mut(id)
                .expect("id checked present")
                .insert(time, seq);
            self.queue.insert((time, seq), key);
            return true;
        }
        self.next_seq = self.next_seq.wrapping_add(1);
        let seq = self.next_seq;
        let key: Arc<str> = Arc::from(id);
        let mut times = HashMap::with_capacity(1);
        times.insert(time, seq);
        self.by_id.insert(Arc::clone(&key), times);
        self.queue.insert((time, seq), key);
        true
    }

    /// Remove every pending entry for `id` (`TimerQueue.remove`), returning how
    /// many were removed.
    pub(super) fn remove(&mut self, id: &str) -> usize {
        let Some(times) = self.by_id.remove(id) else {
            return 0;
        };
        let count = times.len();
        for (time, seq) in times {
            self.queue.remove(&(time, seq));
        }
        count
    }

    /// Whether at least one event is due at or before `now`.
    pub(super) fn has_due(&self, now: i64) -> bool {
        self.queue
            .first_key_value()
            .is_some_and(|(&(time, _), _)| time <= now)
    }

    /// Pop the earliest event due at or before `now` in `(time, seq)` order.
    pub(super) fn pop_due(&mut self, now: i64) -> Option<Arc<str>> {
        let entry = self.queue.first_entry()?;
        let (time, _) = *entry.key();
        if time > now {
            return None;
        }
        let id = entry.remove();
        if let Some(times) = self.by_id.get_mut(&id) {
            times.remove(&time);
            if times.is_empty() {
                self.by_id.remove(&id);
            }
        }
        Some(id)
    }

    /// Pending events in `(time, seq)` order: `(id, time, seq)`.
    pub(super) fn iter(&self) -> impl Iterator<Item = (&str, i64, u64)> {
        self.queue
            .iter()
            .map(|(&(time, seq), id)| (id.as_ref(), time, seq))
    }

    /// Distinct scheduled event ids (`TimerQueue.getEventsIds`).
    pub(super) fn event_ids(&self) -> impl Iterator<Item = &str> {
        self.by_id.keys().map(Arc::as_ref)
    }
}

/// One successful server data reload, shared by every resident region.
pub(super) type DataResources = Arc<[(ResourceSource, Option<PackFilter>)]>;

type PredicateTags = HashMap<String, HashMap<String, std::collections::HashSet<String>>>;
type DataFiles = BTreeMap<String, Vec<Vec<u8>>>;

#[derive(Default)]
pub(super) struct FnState {
    /// Expanded fallback tags, including misses, for the current data pack selection.
    pub(super) predicate_tags: std::sync::Mutex<PredicateTags>,
    pub store: DataStore,
    /// Raw data-pack files are immutable after a load. Regions share this snapshot with the
    /// server instead of cloning every file on a reload handoff.
    files: Arc<DataFiles>,
    /// Monotonically changes whenever the server installs a new function store.
    revision: u64,
    /// The `#minecraft:tick` functions, resolved once per store (`ServerFunctionManager`
    /// keeps `ticking` from the last reload): `None` until the first tick after the store was
    /// replaced.
    ticking: Option<Arc<[String]>>,
    packs: Vec<Arc<DataPack>>,
    /// The published resource manager, lowest priority first. Keep each filter
    /// with its source: it hides lower layers but never the pack's own files.
    resources: DataResources,
    /// Enabled pack ids, in load order (later overrides earlier).
    enabled: Vec<String>,
    /// How many of `enabled` sit below the built-in pack (`PackStack::below_vanilla`).
    below_vanilla: usize,
    loaded: bool,
    /// Run the `minecraft:load` tag on the next tick.
    load_pending: bool,
    pub schedule: TimerQueue,
    /// The world's saved queue has been read once: it is the live
    /// `TimerQueue` `SavedData`, so a later reload keeps it as it is.
    schedule_loaded: bool,
    /// A dedicated server's `function-permission-level`.
    pub permission: Option<u8>,
    /// A `/reload` asked inside a permission answer, done at the next tick
    /// (`run_deferred_reload`).
    pub(in crate::game) reload_deferred: bool,
    /// The `/datapack enable` and `disable` commands asked inside a permission answer, in order:
    /// done against the live selection at the next tick (`run_deferred_reload`).
    pack_changes_waiting: Vec<(String, Context)>,
}
impl FnState {
    /// Raw data-pack files from the active snapshot.
    pub(super) fn data_files(&self) -> &DataFiles {
        &self.files
    }
    /// A region's game takes what the server's game loaded from the world's packs: the functions, their tags, the
    /// predicates and item modifiers they name. A region never loads packs itself (a reload is the server
    /// thread's); it is copied when the server installs a new revision, not at every lend.
    pub(super) fn share_from(&mut self, from: &FnState) -> bool {
        if self.loaded && self.revision == from.revision {
            return false;
        }
        self.store.functions.clone_from(&from.store.functions);
        self.predicate_tags = Default::default();
        self.store
            .function_tags
            .clone_from(&from.store.function_tags);
        self.store.predicates.clone_from(&from.store.predicates);
        self.store
            .item_modifiers
            .clone_from(&from.store.item_modifiers);
        self.files = Arc::clone(&from.files);
        self.ticking = None;
        self.permission = from.permission;
        self.revision = from.revision;
        self.loaded = true;
        true
    }
    /// Resident regions do not necessarily return to the server between
    /// commands. Take the new sources before consulting even a cached miss.
    pub(super) fn refresh_resources(&mut self, global: &super::global_tick::GlobalTick) -> bool {
        let current = global
            .template_sources
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if Arc::ptr_eq(&self.resources, &current) {
            return false;
        }
        let next = Arc::clone(&current);
        drop(current);
        self.resources = next;
        self.predicate_tags = Default::default();
        true
    }
    /// Installs a reloaded store; what was resolved from the old one is dropped.
    fn replace_store(&mut self, mut store: DataStore) {
        self.files = Arc::new(std::mem::take(&mut store.files));
        self.store = store;
        self.revision = self.revision.wrapping_add(1);
        self.predicate_tags = Default::default();
        self.ticking = None;
    }
    /// The functions of `#minecraft:tick`, resolved when first asked for after a reload.
    fn ticking(&mut self) -> Arc<[String]> {
        let store = &self.store;
        Arc::clone(
            self.ticking
                .get_or_insert_with(|| store.tag_functions("minecraft:tick").into()),
        )
    }
}
/// What a function reported through `return`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    NoReturn,
    Value(i32),
    Fail,
}

#[derive(Clone)]
struct FunctionCall {
    functions: Vec<Arc<Function>>,
    args: Option<Tag>,
}
/// One owned call for the still-live parsed invocation, not a generic queue.
/// The context address is compared only, never dereferenced or persisted.
pub(in crate::game) struct PreparedFunctionCall {
    invocation: usize,
    source: Source,
    call: std::sync::Arc<FunctionCall>,
}
impl PreparedFunctionCall {
    fn matches(&self, ctx: &Context, source: Source) -> bool {
        let s = self.source;
        self.invocation == ctx as *const Context as usize
            && s.entity == source.entity
            && s.pos.map(f64::to_bits) == source.pos.map(f64::to_bits)
            && s.rot.map(f32::to_bits) == source.rot.map(f32::to_bits)
            && s.eyes == source.eyes
            && s.silent == source.silent
            && s.store == source.store
            && s.dimension == source.dimension
            && s.level == source.level
            && s.block == source.block
            && s.cart == source.cart
    }
}

/// The world's pack stack: the built-in pack (unless disabled), the packs
/// of `<world>/datapacks` and the resources root's feature packs, with the
/// enabled ids the world's saved selection makes (`PackRepository.reload`,
/// `MinecraftServer.configurePackRepository`).
pub(super) struct PackStack {
    pub builtin: Option<DataPack>,
    pub(super) content: DataPack,
    pub packs: Vec<Arc<DataPack>>,
    pub enabled: Vec<String>,
    /// How many of `enabled` are selected below the built-in pack
    /// (`/datapack enable … first`, or `before vanilla`): they lose to it.
    pub below_vanilla: usize,
    pub(super) feature_flags: Box<[String]>,
    /// The predicate tags `PackStack::validate` bound (loading.rs).
    tags: std::sync::OnceLock<registry_graph::BoundTags>,
    /// The content mods' invalid recipes `PackStack::validate` found (loading.rs): no table
    /// built from this stack reads them.
    skipped_recipes: std::sync::OnceLock<SkippedRecipes>,
    /// The same for the mods' loot tables, predicates, advancements and the like.
    skipped_files: std::sync::OnceLock<registry_graph::SkippedFiles>,
    /// The registries' files of the built-in pack, when they were read ahead (loading.rs).
    prepared: std::sync::Mutex<Option<PreparedFiles>>,
}
impl PackStack {
    /// The enabled packs in `enabled` (the selected) order, later overriding
    /// earlier: `PackRepository.openAllSelected` keeps the selected order.
    pub(super) fn enabled_packs(&self) -> impl Iterator<Item = &DataPack> {
        self.enabled
            .iter()
            .filter_map(|id| self.packs.iter().find(|p| &p.id == id).map(Arc::as_ref))
    }
    /// The enabled packs below the built-in pack, then those above it, each
    /// lowest priority first.
    fn enabled_split(&self) -> (Vec<&DataPack>, Vec<&DataPack>) {
        let at = self.below_vanilla.min(self.enabled.len());
        let find = |id: &String| self.packs.iter().find(|p| &p.id == id).map(Arc::as_ref);
        (
            self.enabled[..at].iter().filter_map(find).collect(),
            self.enabled[at..].iter().filter_map(find).collect(),
        )
    }
    /// Every selected pack, lowest priority first, the built-in one at its
    /// place among the world's (`PackRepository.openAllSelected`).
    pub(super) fn selected_packs(&self) -> Vec<&DataPack> {
        let (mut packs, above) = self.enabled_split();
        packs.extend(self.builtin.as_ref());
        packs.extend(above);
        packs
    }
    /// The layers the content tables merge over the resource root's own data,
    /// lowest first: the packs below the built-in pack, the built-in pack
    /// again for the paths they share with it (so it still wins), the
    /// passive content, then the packs above.
    pub(super) fn overlay_layers(&self) -> (Vec<&DataPack>, Vec<&DataPack>) {
        let (mut below, above) = self.enabled_split();
        if !below.is_empty() {
            below.extend(self.builtin.as_ref());
        }
        below.push(&self.content);
        (below, above)
    }
    fn drop_skipped_recipes(&self, files: &mut BTreeMap<String, Vec<Vec<u8>>>) {
        if let Some(skipped) = self.skipped_recipes.get().filter(|s| !s.is_empty()) {
            files.retain(|key, versions| skipped.retain(key, versions));
        }
    }

    fn drop_skipped_files(&self, files: &mut BTreeMap<String, Vec<Vec<u8>>>) {
        self.drop_skipped_recipes(files);
        if let Some(skipped) = self.skipped_files.get() {
            skipped.take_out(files, &mut BTreeMap::new());
        }
    }

    /// Takes the mods' invalid files out of the content tables' layers, `upper` lying over
    /// `lower`: a skipped file goes from the layer that supplies it, so a good one under a mod's
    /// own pack stays. Vanilla's own is read from the resource root, below them all.
    fn drop_skipped_layers(
        &self,
        lower: &mut BTreeMap<String, Vec<Vec<u8>>>,
        upper: &mut BTreeMap<String, Vec<Vec<u8>>>,
    ) {
        if let Some(skipped) = self.skipped_recipes.get().filter(|s| !s.is_empty()) {
            lower.retain(|key, versions| {
                let count = skipped
                    .count(key)
                    .saturating_sub(upper.get(key).map_or(0, Vec::len));
                versions.truncate(versions.len().saturating_sub(count));
                !versions.is_empty()
            });
        }
        self.drop_skipped_recipes(upper);
        if let Some(skipped) = self.skipped_files.get() {
            skipped.take_out(lower, upper);
        }
    }
}
pub(super) fn pack_stack(
    world_root: &std::path::Path,
    resources: &std::path::Path,
    builtin_source: &horizon_assets::resource_source::ResourceSource,
    content_source: &horizon_assets::resource_source::ResourceSource,
    vanilla_disabled: bool,
    enabled_features: &[String],
    additional: &[Arc<DataPack>],
) -> PackStack {
    let saved = horizon_client::save::data_pack_selection(world_root);
    pack_stack_with(
        world_root,
        resources,
        builtin_source,
        content_source,
        saved.as_ref(),
        Some(vanilla_disabled),
        enabled_features,
        additional,
    )
}
/// [`pack_stack`] for the `saved` selection (`WorldDataConfiguration.dataPacks`). Without
/// `vanilla_disabled` the built-in pack is on as `configurePackRepository` decides for `saved`
/// ([`datapack::vanilla_selected`]).
pub(super) fn pack_stack_with(
    world_root: &std::path::Path,
    resources: &std::path::Path,
    builtin_source: &horizon_assets::resource_source::ResourceSource,
    content_source: &horizon_assets::resource_source::ResourceSource,
    saved: Option<&datapack::Selection>,
    vanilla_disabled: Option<bool>,
    enabled_features: &[String],
    additional: &[Arc<DataPack>],
) -> PackStack {
    let packs = super::pack_finders::data_repository(world_root, resources, additional);
    let (enabled, below_vanilla) =
        datapack::enabled_ids_with_below(saved, &packs, enabled_features);
    let vanilla_disabled =
        vanilla_disabled.unwrap_or_else(|| !datapack::vanilla_selected(saved, &enabled, &packs));
    let builtin = (!vanilla_disabled)
        .then(|| DataPack::from_source("vanilla".into(), builtin_source.clone()));
    PackStack {
        content: DataPack::from_source("horizon-content".into(), content_source.clone()),
        builtin,
        packs: packs.into_iter().map(Arc::new).collect(),
        enabled,
        below_vanilla,
        feature_flags: enabled_features.into(),
        tags: Default::default(),
        skipped_recipes: Default::default(),
        skipped_files: Default::default(),
        prepared: Default::default(),
    }
}

/// The world's enabled packs' content files (`recipe/`, `loot_table/`,
/// `advancement/`, `tags/…`) for the tables to merge over the resource
/// root's own. Empty when the world has no packs.
pub(super) fn content_overlay(stack: &PackStack) -> Vec<(String, Vec<Vec<u8>>)> {
    let (mut packs, above) = stack.overlay_layers();
    packs.extend(above);
    let mut files = DataStore::load(&packs).files;
    stack.drop_skipped_files(&mut files);
    files.into_iter().collect()
}

/// The files the content tables load from: the world's enabled packs'
/// (`content_overlay`) with what native mods contribute for this load
/// (`native_data_pack_files`) below them. `PackOverlay::top` is a path's last
/// file, so a pack's file still overrides a mod's for the same path, and a
/// later contribution overrides an earlier one, as packs do. `Game` builds
/// its tables through here on a world's first open and on `/reload`, so the
/// mods are asked once per load.
pub(super) fn overlay_files(
    stack: &PackStack,
    contributed: Vec<(String, Vec<u8>)>,
) -> Vec<(String, Vec<Vec<u8>>)> {
    if contributed.is_empty() {
        return content_overlay(stack);
    }
    // The base layers (the packs below the built-in pack, the built-in pack
    // on their shared paths, the passive content) load lowest first, native
    // contributions sit over them, and the packs above the built-in pack
    // retain the highest priority.
    let (base, above) = stack.overlay_layers();
    let mut files = DataStore::load(&base).files;
    let mut store = DataStore::load(&above);
    // Before the mods' files come between the two: `above` may supply the file to take out.
    stack.drop_skipped_layers(&mut files, &mut store.files);
    for (path, bytes) in contributed {
        if let Err(e) = serde_json::from_slice::<Box<serde_json::value::RawValue>>(&bytes) {
            log::warn!("Horizon: a native mod's data pack file {path} is not JSON, skipped: {e}");
            continue;
        }
        files.entry(path).or_default().push(bytes);
    }
    // The packs above the built-in pack hide what their filters match of
    // everything below them (the base layers and the mods' files), as of
    // each other's (`DataStore::load`). A pack below the built-in one hides
    // only what is below it, which the base load already applied, so its
    // filter never reaches the built-in pack's own files here.
    files.retain(|key, _| {
        !store
            .filters
            .iter()
            .any(|filter| datapack::hides_content(filter, key))
    });
    for (path, versions) in store.files {
        files.entry(path).or_default().extend(versions);
    }
    files.into_iter().collect()
}

/// The `pack.mcmeta` filters of the world's enabled packs above the built-in
/// pack, lowest first: only they sit above the resource root, so only they
/// hide what they match of the root's own data (`PackOverlay::hidden`). A
/// pack below the built-in one hides only the packs below it, never the
/// root's data above it.
pub(super) fn pack_filters(stack: &PackStack) -> Vec<horizon_world::pack_filter::PackFilter> {
    stack
        .enabled_split()
        .1
        .into_iter()
        .filter_map(DataPack::filter)
        .collect()
}

impl FnState {
    /// The enabled world packs in resource priority order, highest first: a
    /// later selected pack overrides an earlier one (`PackRepository` order).
    pub(in crate::game) fn pack_sources(
        &self,
    ) -> impl DoubleEndedIterator<Item = &horizon_assets::resource_source::ResourceSource> {
        self.enabled
            .iter()
            .rev()
            .filter_map(|id| self.packs.iter().find(|pack| &pack.id == id))
            .map(|pack| pack.source())
    }

    /// The selected data sources, lowest priority first: the enabled world
    /// packs with `base` (the built-in pack's layers) at the built-in pack's
    /// place among them (`PackRepository` order).
    pub(in crate::game) fn selected_sources<'a>(
        &'a self,
        base: impl IntoIterator<Item = &'a horizon_assets::resource_source::ResourceSource>,
    ) -> Vec<&'a horizon_assets::resource_source::ResourceSource> {
        let mut sources: Vec<_> = self.pack_sources().rev().collect();
        // A pack the repository lost keeps its place in `enabled` but has no
        // source: count only the found ones below the built-in pack.
        let at = self.enabled[..self.below_vanilla.min(self.enabled.len())]
            .iter()
            .filter(|id| self.packs.iter().any(|pack| &pack.id == *id))
            .count();
        sources.splice(at..at, base);
        sources
    }

    /// `FallbackResourceManager.getResource`: stop at the first provider or
    /// blocking filter. A broken winning file is not a request for a lower one.
    pub(super) fn data_resource(&self, name: &str) -> Option<Resource> {
        for (source, filter) in self.resources.iter().rev() {
            if source.contains(name) {
                return Some(Resource::file(source.clone(), name.to_owned()));
            }
            if filter.as_ref().is_some_and(|f| f.hides_file(name)) {
                break;
            }
        }
        None
    }

    /// Enabled pack ids, in load order (later overrides earlier).
    pub(super) fn enabled(&self) -> &[String] {
        &self.enabled
    }
    /// The level function files compile at (`ServerFunctionLibrary`'s
    /// `functionCompilationPermissions`): `function-permission-level` on a
    /// dedicated server, game master (2) otherwise. Whoever runs a function,
    /// its commands need no more than this.
    fn command_level(&self) -> u8 {
        self.permission.unwrap_or(2)
    }
}

/// The selection a refused `/datapack` change goes back to.
struct PackSelection {
    enabled: Vec<String>,
    below_vanilla: usize,
    vanilla_disabled: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PackLoad {
    OpenWorld,
    LibraryOnly,
    Reload,
}

pub(super) fn sorted_tag_ids(
    ids: &std::collections::HashMap<String, std::collections::HashSet<String>>,
) -> Vec<String> {
    let mut out: Vec<String> = ids
        .keys()
        .map(|k| horizon_client::command::args::normalize(k))
        .collect();
    out.sort();
    out
}

include!("functions/pack_load.rs");

impl TimerQueue {
    fn save(&self, path: &std::path::Path) -> horizon_client::Result<()> {
        if self.is_empty() && !path.try_exists()? {
            return Ok(());
        }
        let list = self
            .iter()
            .map(|(id, time, _)| {
                let (kind, name) = match id.strip_prefix('#') {
                    Some(tag) => ("minecraft:function_tag", tag),
                    None => ("minecraft:function", id),
                };
                Tag::compound([
                    ("trigger_time", Tag::Long(time)),
                    ("id", Tag::String(id.into())),
                    (
                        "callback",
                        Tag::compound([
                            ("type", Tag::String(kind.into())),
                            ("id", Tag::String(name.into())),
                        ]),
                    ),
                ])
            })
            .collect();
        save::write_dat(
            path,
            Tag::compound([
                ("data", Tag::compound([("events", Tag::List(list))])),
                ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
            ]),
        )
    }
}

include!("functions/execution.rs");
include!("functions/datapack_cmds.rs");

#[cfg(test)]
#[path = "functions/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "functions/entity_score_tests.rs"]
mod entity_score_tests;

#[cfg(test)]
#[path = "functions/required_tag_tests.rs"]
mod required_tag_tests;

#[cfg(test)]
include!("functions/typed_state_range_tests.rs");

#[cfg(test)]
#[path = "functions/pack_tag_tests.rs"]
mod pack_tag_tests;

#[cfg(test)]
#[path = "functions/schedule_reload_tests.rs"]
mod schedule_reload_tests;

#[cfg(test)]
#[path = "functions/loading_tests.rs"]
mod loading_tests;

#[cfg(test)]
#[path = "functions/recursion_tests.rs"]
mod recursion_tests;

#[cfg(test)]
#[path = "functions/share_tests.rs"]
mod share_tests;
