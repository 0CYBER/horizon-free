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
    functions: Vec<Function>,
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

impl Game<'_> {
    // ---- loading -----------------------------------------------------------

    /// The selection a pack load starts from: `/reload`'s is the one the server runs with
    /// (`ReloadCommand.discoverNewPacks` reads `worldData.getDataConfiguration()`), a world
    /// open's is the world's saved one (level.dat's `DataPacks`). An older Horizon's
    /// `datapacks.json` stands for either while it is there.
    fn saved_pack_selection(&self, mode: PackLoad) -> Option<datapack::Selection> {
        if mode == PackLoad::Reload && self.fns.loaded {
            datapack::legacy_selection(&self.world_root).or_else(|| self.level.data_packs.clone())
        } else {
            horizon_client::save::data_pack_selection(&self.world_root)
        }
    }
    /// Discover and load the data packs of the world (once, or on `/reload`).
    pub(super) fn ensure_datapacks(&mut self) {
        if self.fns.loaded || self.world_root.as_os_str().is_empty() {
            return;
        }
        let _ = self.reload_datapacks(false, &self.level.enabled_features.clone());
    }
    /// Loads the opened world's data packs, reading all of their files now.
    pub(super) fn open_world_datapacks(
        &mut self,
        enabled_features: &[String],
    ) -> Result<PackStack, ReloadStageError> {
        self.open_world_datapacks_with(enabled_features, None)
    }
    /// Loads the opened world's data packs. `prepared`: the built-in pack's registry files, when
    /// they were read ahead.
    pub(super) fn open_world_datapacks_with(
        &mut self,
        enabled_features: &[String],
        prepared: Option<PreparedFiles>,
    ) -> Result<PackStack, ReloadStageError> {
        // Function admission parses commands immediately, including block arguments.
        // Populate static registries on first open; admission synchronizes pack IDs.
        horizon_client::spans::startup::time("dp.registries", || self.build_registries());
        self.load_datapacks(enabled_features, PackLoad::OpenWorld, prepared)
            .inspect_err(|error| {
                if let ReloadStageError::DataSource(reason) = error {
                    log::error!("{reason}");
                    log::warn!(
                        "Failed to load datapacks, can't proceed with server load. You can either fix your datapacks or reset to vanilla with --safeMode"
                    );
                }
            })
    }

    pub(super) fn reload_datapacks(
        &mut self,
        run_load: bool,
        enabled_features: &[String],
    ) -> Result<PackStack, ReloadStageError> {
        let mode = if run_load {
            PackLoad::Reload
        } else {
            PackLoad::LibraryOnly
        };
        self.load_datapacks(enabled_features, mode, None)
    }

    /// `ServerFunctionLibrary.reload`: the world's registry and tags must be
    /// available to the command compilation context before functions load.
    fn load_datapacks(
        &mut self,
        enabled_features: &[String],
        mode: PackLoad,
        prepared: Option<PreparedFiles>,
    ) -> Result<PackStack, ReloadStageError> {
        let jars_step = horizon_client::spans::startup::step("dp.check_jars");
        horizon_client::mod_content::check_jars(
            &self.options.resources,
            &horizon_client::logging::game_home().join("jars"),
            self.options.mods.jar_side,
        )
        .map_err(|error| {
            ReloadStageError::OriginalJars(
                crate::game::api_values::TryIntoApi::try_into_api(&error).unwrap(),
            )
        })?;
        drop(jars_step);
        let inventory_step = horizon_client::spans::startup::step("dp.inventory");
        let next_root = self
            .stage_condition_inventory(enabled_features)
            .map_err(|error| ReloadStageError::DataSource(error.to_string()))?;
        let resources = next_root
            .as_ref()
            .map_or(self.options.resources.as_path(), |root| root.prepared())
            .to_path_buf();
        let data = next_root
            .as_ref()
            .map_or(&self.pack.data_source, |root| root.data());
        let changes = next_root
            .as_ref()
            .map_or(&self.pack.data_changes, |root| root.data_changes());
        let additional = super::pack_finders::data_packs(&self.mods);
        let saved = self.saved_pack_selection(mode);
        // A `/reload` keeps the built-in pack as the server has it; a world open takes it
        // from the world's selection.
        let reload = mode == PackLoad::Reload && self.fns.loaded;
        drop(inventory_step);
        let stack_step = horizon_client::spans::startup::step("dp.pack_stack");
        let mut stack = pack_stack_with(
            &self.world_root,
            &resources,
            data,
            changes,
            saved.as_ref(),
            reload.then_some(self.cmds.vanilla_disabled),
            enabled_features,
            &additional,
        );
        stack.prepared = std::sync::Mutex::new(prepared);
        if mode == PackLoad::Reload && self.cmds.vanilla_disabled {
            // The saved selection has no `vanilla` to take the place from, so
            // it would read as 0 and flip the packs below it (and the passive
            // content above them) over the built-in pack's old place. A reload
            // keeps the place the live selection has, restored by pack identity
            // (as in `set_selected_packs`): a pack below the place that vanished
            // from disk must not move the place onto the pack above it.
            let at = self.fns.below_vanilla.min(self.fns.enabled.len());
            stack.below_vanilla = self.fns.enabled[..at]
                .iter()
                .filter(|id| stack.enabled.contains(id))
                .count();
        }
        // `ReloadableServerRegistries.reload`: the candidate's registry references bind and
        // validate before anything is published, so a refusal keeps the live library, tables
        // and timer queue.
        drop(stack_step);
        let prepared = horizon_client::spans::startup::time("dp.conditions", || {
            self.begin_condition_reload(&stack, &resources)
        })?;
        let context_step = horizon_client::spans::startup::step("dp.loop_context");
        let context = self
            .prepare_loop_context(&resources)
            .map_err(|error| ReloadStageError::DataSource(error.to_string()))?;
        drop(context_step);
        let prepared = self.apply_server_reload_callbacks(prepared);
        let world = if mode == PackLoad::Reload && self.remote.is_none() {
            Some(
                self.prepare_world_reload(&stack, &resources)
                    .map_err(|error| ReloadStageError::DataSource(error.to_string()))?,
            )
        } else {
            None
        };
        if let Some(root) = next_root {
            if self.is_logical_server() {
                let catalog = Creative::load(&resources).unwrap_or_else(|error| {
                    log::warn!("Horizon: creative catalog unavailable: {error}");
                    Creative::unavailable()
                });
                self.creative_screen
                    .replace_catalog(catalog, &self.pack.names);
            }
            self.options.resources = root.prepared().to_owned();
            self.pack.data_source = root.data().clone();
            self.pack.data_changes = root.data_changes().clone();
            self.mods.root_feature_flags = self.mods.candidate_feature_flags();
            self.mods.data_switched = true;
        }
        self.install_loop_context(context);
        if mode != PackLoad::Reload {
            self.fns = Default::default();
        }
        self.fns.packs = stack.packs.clone();
        self.fns.enabled = stack.enabled.clone();
        self.fns.below_vanilla = stack.below_vanilla;
        self.cmds.vanilla_disabled = stack.builtin.is_none();
        self.pack.additional_data = additional.into();
        // `WorldDataConfiguration(getSelectedPacks(...))` goes into the world data. A world
        // open's level is not in place yet: `finish_open_world` records it there.
        if mode != PackLoad::OpenWorld {
            self.record_pack_selection();
        }
        // Explicit reloads and fresh world opens both bind the content tables
        // before admission. A library-only load keeps the caller's world tables.
        if mode == PackLoad::OpenWorld {
            horizon_client::spans::startup::time("dp.world_tables", || {
                self.open_world_tables(&stack, &resources)
            })
            .map_err(|error| ReloadStageError::DataSource(error.to_string()))?;
        }
        self.fns.loaded = true;
        self.fns.load_pending = true;
        if let Some(world) = world {
            self.install_world_tables(world);
            if self.is_logical_server() {
                self.creative_screen.invalidate_catalog();
                self.refresh_creative_catalog();
            }
        }
        horizon_client::spans::startup::time("dp.native_commands", || {
            self.build_native_commands(enabled_features)
        });
        horizon_client::spans::startup::time("dp.apply_reload", || {
            self.apply_server_reload(prepared, &stack)
        });
        horizon_client::spans::startup::time("dp.advancement_grants", || {
            self.run_native_advancement_grants()
        });
        // The schedule is the world's live `TimerQueue` `SavedData`, not pack
        // content: firing an event (`TimerQueue.tick`) and `/schedule clear`
        // (`TimerQueue.remove`) drop it from the queue, and a reload only
        // replaces the function library. Read the saved file when the world's
        // data loads, then keep the queue as it is.
        if !self.fns.schedule_loaded {
            self.fns.schedule_loaded = true;
            horizon_client::spans::startup::time("dp.schedule", || self.load_schedule());
        }
        Ok(stack)
    }
    /// `CommandFunction.parseCommand`: compile ordinary lines without running them.
    /// Macro lines are parsed
    /// only after substitution, but ordinary lines in a macro file still
    /// have to compile (`CommandFunction.fromLines`).
    pub(super) fn admit_store(&mut self, mut store: DataStore, stack: &PackStack) {
        // The predicate evaluator reads a `#tag` holder list as the bound tag's entries.
        if let Some(tags) = stack.tags.get() {
            tags.expand_predicates(&mut store.predicates);
        }
        // The candidate's named predicates/modifiers must also be available to
        // argument codecs before any of its functions can be exposed.
        self.sync_enchantment_registries();
        // `ReloadableServerRegistries.reload` binds the packs' tags before
        // `ServerFunctionLibrary` compiles its functions: an item or block
        // argument's `#tag` resolves against them.
        self.sync_pack_tag_ids();
        // `RegistryDataLoader` loaded the world's damage types before the
        // functions compile; on a world's first open they joined the catalog
        // only after the commands' registries were built.
        self.sync_damage_type_registry();
        // The same for the packs' worldgen ids and tags (`execute if biome ... #tag`).
        self.sync_worldgen_registries(stack);
        // /compute and /data resolve named providers at parse time, including
        // when compiling functions. Use the world's accepted definitions.
        for registry in [
            "minecraft:context_int_provider",
            "minecraft:context_float_provider",
        ] {
            if let Some(providers) = self.context_registry(registry) {
                let mut ids: Vec<_> = providers.keys().cloned().collect();
                ids.sort_unstable();
                self.ui
                    .registries
                    .by_registry
                    .entry(registry.into())
                    .or_default()
                    .ids = ids;
            }
        }
        // The same candidate the prepare step checked: on a world's first open its item tags
        // are not in the live tables yet.
        let (mut registries, errors) = self.check_slot_sources(&store);
        if !errors.is_empty() {
            log::error!("Horizon: slot sources changed after their check: {errors:?}");
            return;
        }
        registries.permission = self.fns.command_level();
        registries.functions = store.functions.keys().cloned().collect();
        registries.function_tags = store.function_tags.keys().cloned().collect();
        registries.predicates = store.predicates.keys().cloned().collect();
        registries.item_modifiers = store.item_modifiers.keys().cloned().collect();
        // A library-only load also needs the candidate's loot-table names.
        let pack_tables = store
            .files
            .keys()
            .filter_map(|id| id.strip_prefix("loot_table/"));
        registries
            .loot_tables
            .extend(pack_tables.map(str::to_owned));
        registries.loot_tables.sort();
        registries.loot_tables.dedup();
        // The candidate's recipes and advancements (`/recipe`, `/advancement`
        // parse against them while their functions compile, as `ResourceArgument`
        // resolves at parse in 26.4). `files` leaves out what only the built-in pack has,
        // the mods' own ones among it.
        let hidden = pack_filters(stack);
        for (field, kind) in [
            (&mut registries.recipes, "recipe/"),
            (&mut registries.advancements, "advancement/"),
        ] {
            field.extend(
                store
                    .files
                    .keys()
                    .filter_map(|id| id.strip_prefix(kind).map(str::to_owned)),
            );
            let selected = |id: &String| {
                let key = format!("{kind}{id}");
                let skipped = stack.skipped_recipes.get();
                let files = stack.skipped_files.get();
                !skipped.is_some_and(|skipped| skipped.contains(&key))
                    && !files.is_some_and(|files| files.contains(&key))
                    && !hidden
                        .iter()
                        .any(|filter| datapack::hides_content(filter, &key))
            };
            let content = stack.content.ids(kind.trim_end_matches('/'));
            field.extend(content.into_iter().filter(selected));
            field.sort();
            field.dedup();
        }
        for (id, ids) in [
            ("minecraft:predicate", &registries.predicates),
            ("minecraft:item_modifier", &registries.item_modifiers),
            ("minecraft:loot_table", &registries.loot_tables),
        ] {
            if let Some(entry) = registries.by_registry.get_mut(id) {
                entry.ids.clone_from(ids);
            }
        }
        let dispatcher = self.function_dispatcher();
        store.functions.retain(|id, function| {
            for line in &function.lines {
                if let datapack::FunctionLine::Command(line) = line
                    && let Err(error) = dispatcher.parse(line, &registries).executable()
                {
                    store.errors.push((
                        id.clone(),
                        format!(
                            "Invalid command {line:?}: {} at position {}",
                            error.message.plain(),
                            error.java_cursor()
                        ),
                    ));
                    return false;
                }
            }
            true
        });
        for (id, e) in &store.errors {
            log::warn!("Horizon: failed to load function {id}: {e}");
        }
        // The built-in source already includes passive content. Without
        // vanilla, only those content changes remain at vanilla's position
        // among the world packs (`PackRepository.openAllSelected`).
        let (below, above) = stack.enabled_split();
        let builtin = stack.builtin.as_ref().unwrap_or(&stack.content);
        let resources = below
            .into_iter()
            .chain(std::iter::once(builtin))
            .chain(above)
            .map(|pack| (pack.source().clone(), pack.filter()))
            .collect();
        if !self.regions.worker {
            let mut published = self
                .regions
                .global
                .template_sources
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *published = Arc::clone(&resources);
        }
        self.fns.resources = resources;
        self.fns.replace_store(store);
        self.sync_function_registries();
    }
    /// The item and block tags the world's packs define, as `TagLoader` binds
    /// them into the registries before the functions compile: the item and
    /// block arguments' `#tag` and the completions read them. Recomputed from
    /// the content tables, so a tag a pack no longer defines leaves again.
    pub(in crate::game) fn sync_pack_tag_ids(&mut self) {
        let item_tags = sorted_tag_ids(&self.items().item_tags);
        let block_tags = sorted_tag_ids(&self.items().block_tags);
        // Mob effect tags join the export's vanilla ones: 26.4's
        // `/effect give|clear` take a `ResourceOrTagArgument`, whose parse
        // checks the tag against this registry.
        let mut effect_tags = self.ui.registries.tags("minecraft:mob_effect").to_vec();
        for id in self.fns.data_files().keys() {
            if let Some(rest) = id.strip_prefix("tags/")
                && let Some((ns, path)) = rest.split_once(':')
                && let Some(path) = path.strip_prefix("mob_effect/")
            {
                effect_tags.push(format!("{ns}:{path}"));
            }
        }
        effect_tags.sort();
        effect_tags.dedup();
        if self.world_adopted
            && self.remote.is_none()
            && let Some(tables) = self.save.tables.get()
        {
            tables.install_component_item_tags(&item_tags);
            tables.install_saved_item_registry(self.items().component_registry.clone());
        }
        let reg = &mut self.ui.registries;
        reg.item_tags.clone_from(&item_tags);
        reg.block_tags.clone_from(&block_tags);
        // `Registries::tags` reads an exported registry's entry first. Only
        // update one the export made: a new empty entry would also take over
        // `Registries::ids` and hide every item id.
        for (registry, tags) in [
            ("minecraft:item", item_tags),
            ("minecraft:block", block_tags),
            ("minecraft:mob_effect", effect_tags),
        ] {
            if let Some(entry) = reg.by_registry.get_mut(registry) {
                entry.tags = tags;
            }
        }
    }
    /// `MinecraftServer.getSelectedPacks(packRepository, true)`: the selected ids, lowest
    /// priority first, and every other available one, in id order.
    fn selected_pack_config(&self) -> datapack::Selection {
        let enabled = self.selected_packs();
        let mut disabled: Vec<String> = std::iter::once("vanilla".to_owned())
            .chain(self.fns.packs.iter().map(|p| p.id.clone()))
            .filter(|id| !enabled.contains(id))
            .collect();
        disabled.sort();
        disabled.dedup();
        (enabled, disabled)
    }
    /// `MinecraftServer.reloadResources` (and `WorldLoader` on a world open):
    /// `worldData.setDataConfiguration(new WorldDataConfiguration(getSelectedPacks(...)))`, so
    /// the next save writes the selection to level.dat's `DataPacks`. An older Horizon's
    /// `datapacks.json` follows it until that save removes the file.
    pub(super) fn record_pack_selection(&mut self) {
        if self.remote.is_some() || self.world_root.as_os_str().is_empty() {
            return;
        }
        let selection = self.selected_pack_config();
        let legacy = self.world_root.join(datapack::LEGACY_SELECTION_FILE);
        if legacy.is_file() {
            let json = serde_json::json!({"enabled": selection.0, "disabled": selection.1});
            let _ = std::fs::write(legacy, json.to_string());
        }
        self.level.data_packs = Some(selection);
    }
    /// A safe-mode load's saved selection: what loaded, with nothing disabled
    /// (`getSelectedPacks(repo, false)`; the legacy `datapacks.json` beside it
    /// holds the same until the next save writes level.dat and drops the file),
    /// so the next normal start finds the world's packs as new ones again.
    pub(super) fn record_safe_mode_selection(&mut self) {
        if self.remote.is_some() || self.world_root.as_os_str().is_empty() {
            return;
        }
        self.level.data_packs = Some((self.selected_packs(), Vec::new()));
    }
    /// Path of an older Horizon's `datapacks.json` when `level.dat` now carries the active pack
    /// selection and the legacy file should be dropped once that write succeeds.
    pub(super) fn legacy_pack_selection_to_drop(&self) -> Option<std::path::PathBuf> {
        (self.fns.loaded && self.remote.is_none() && self.level.data_packs.is_some())
            .then(|| self.world_root.join(datapack::LEGACY_SELECTION_FILE))
    }
    /// Once level.dat holds the selection the server runs with, an older Horizon's
    /// `datapacks.json` goes: it would stand for level.dat's `DataPacks` on the next open, and
    /// vanilla, which never reads it, could change the selection under it.
    pub(super) fn drop_legacy_pack_selection(&self) {
        if let Some(path) = self.legacy_pack_selection_to_drop() {
            let _ = std::fs::remove_file(path);
        }
    }
    /// `/recipe`'s ids: the built-in recipes under the resources root, the
    /// packs' (`recipe/<ns>:<path>` in the store, the built-in pack aside),
    /// and the loaded tables' (a native mod's, with no file). Recomputed
    /// from those sources, so a pack a reload drops leaves again.
    pub(in crate::game) fn sync_recipe_registries(&mut self) {
        let mut ids = crate::game::chat::resource_recipe_ids(&self.options.resources);
        ids.extend(
            self.fns
                .data_files()
                .keys()
                .filter_map(|id| id.strip_prefix("recipe/").map(str::to_owned)),
        );
        // The loaded tables' recipes, when they are loaded: a rebuild before
        // the world resources join has none, and `recipes()` would refuse.
        if self.world_tables.is_some() || self.res.rest.get().is_some() {
            ids.extend(
                self.recipes()
                    .by_type
                    .values()
                    .flat_map(|recipes| recipes.iter().map(|r| r.id.clone())),
            );
        }
        ids.sort();
        ids.dedup();
        self.ui.registries.recipes = ids;
    }
    pub(super) fn sync_function_registries(&mut self) {
        self.sync_schedule_registry();
        self.sync_enchantment_registries();
        self.sync_recipe_registries();
        // `/advancement` parses against the tree's ids, and parsing comes
        // before execution could load it: take the tree now, while the
        // packs it reads are the ones this load staged. A library-only
        // load stages no pack tables, so it must not freeze a pack-less
        // tree in place of the prefetched one.
        if self.world_tables.is_some() && self.remote.is_none() {
            self.advancement_tree();
        }
        self.sync_advancement_registries();
        let selected = self.selected_packs();
        let reg = &mut self.ui.registries;
        reg.functions = self.fns.store.functions.keys().cloned().collect();
        reg.function_tags = self.fns.store.function_tags.keys().cloned().collect();
        reg.predicates = self.fns.store.predicates.keys().cloned().collect();
        reg.item_modifiers = self.fns.store.item_modifiers.keys().cloned().collect();
        let sources = reg
            .by_registry
            .entry("minecraft:slot_source".into())
            .or_default();
        sources.ids = self.fns.store.slot_sources.keys().cloned().collect();
        sources.tags = self
            .fns
            .store
            .slot_source_tags
            .keys()
            .filter(|id| self.fns.store.slot_source_tag(id).is_ok())
            .cloned()
            .collect();

        reg.datapacks_enabled = selected;
        reg.datapacks_disabled = self
            .fns
            .packs
            .iter()
            .filter(|p| !self.fns.enabled.contains(&p.id))
            .map(|p| p.id.clone())
            .collect();
        if self.cmds.vanilla_disabled {
            reg.datapacks_disabled.insert(0, "vanilla".into());
        }
    }

    /// The worldgen ids and tags the world's packs add. `RegistryDataLoader` loads
    /// them before `ServerFunctionLibrary` compiles, so a function that names a
    /// pack's own `#tag` parses on the world's first open.
    fn sync_worldgen_registries(&mut self, stack: &PackStack) {
        let reg = &mut self.ui.registries;
        // A pack's worldgen ids join the completion registries
        // (`command-registries.json` lists only the game's own), and so do
        // its worldgen tag ids for the `#tag` completions. The packs are the
        // ones the world's worldgen is built from.
        let enabled: Vec<_> = stack.enabled_packs().collect();
        let (overrides, _) = horizon_client::datapack::worldgen_overrides(&enabled, |_| true);
        for (bundle, registry) in [
            ("biomes", "minecraft:worldgen/biome"),
            ("structures", "minecraft:worldgen/structure"),
            ("structure_sets", "minecraft:worldgen/structure_set"),
            ("template_pools", "minecraft:worldgen/template_pool"),
            ("processor_lists", "minecraft:worldgen/processor_list"),
        ] {
            let entry = reg.by_registry.entry(registry.to_owned()).or_default();
            for (id, _) in overrides.entries(bundle) {
                if !entry.ids.contains(&id.to_owned()) {
                    entry.ids.push(id.to_owned());
                }
            }
            entry.ids.sort();
        }
        let entry = reg
            .by_registry
            .entry("minecraft:worldgen/biome".to_owned())
            .or_default();
        for (id, _, _) in overrides.tags("biome_tags") {
            if !entry.tags.contains(&id.to_owned()) {
                entry.tags.push(id.to_owned());
            }
        }
        entry.tags.sort();
        let entry = reg
            .by_registry
            .entry("minecraft:worldgen/structure".to_owned())
            .or_default();
        for (id, _, _) in overrides.tags("structure_tags") {
            if !entry.tags.contains(&id.to_owned()) {
                entry.tags.push(id.to_owned());
            }
        }
        entry.tags.sort();
    }

    fn sync_schedule_registry(&mut self) {
        self.ui.registries.schedules = self.fns.schedule.event_ids().map(str::to_owned).collect();
    }

    // ---- scheduled events ------------------------------------------------------

    fn schedule_path(&self) -> std::path::PathBuf {
        self.world_root.join("data/minecraft/scheduled_events.dat")
    }
    fn load_schedule(&mut self) {
        let Some(root) = save::read_saved_dat(&self.schedule_path()) else {
            return;
        };
        let Some(Tag::List(events)) = root.get("data").and_then(|d| d.get("events")) else {
            return;
        };
        for e in events {
            let (Some(Tag::Long(time)), Some(Tag::String(id)), Some(_)) =
                (e.get("trigger_time"), e.get("id"), e.get("callback"))
            else {
                continue;
            };
            self.fns.schedule.schedule(&id.to_string_lossy(), *time);
        }
    }
    pub(super) fn save_schedule(&self) {
        if !self.fns.loaded || self.remote.is_some() {
            return;
        }
        let path = self.schedule_path();
        if let Err(error) = self.fns.schedule.save(&path) {
            log::warn!("{}: cannot save scheduled events: {error}", path.display());
        }
    }
}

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

impl Game<'_> {
    // ---- ticking -----------------------------------------------------------------

    /// `ServerFunctionManager.tick`: the `#minecraft:load` functions after a
    /// reload, then the `#minecraft:tick` ones, before the levels tick (and
    /// before the game time moves on).
    pub(super) fn tick_functions(&mut self) {
        if self.remote.is_some() {
            return;
        }
        self.exec = ExecState::default();
        let source = self.server_source();
        if self.fns.load_pending {
            self.fns.load_pending = false;
            for f in self.fns.store.tag_functions("minecraft:load") {
                self.run_function_by_id(&f, None, source);
            }
        }
        for f in self.fns.ticking().iter() {
            self.run_function_by_id(f, None, source);
        }
    }
    /// `ServerLevel.tickTime`'s `getScheduledEvents().tick`: the scheduled
    /// functions due at the game time this tick has just reached.
    pub(super) fn run_scheduled_functions(&mut self) {
        self.ensure_datapacks();
        if self.remote.is_some() {
            return;
        }
        self.exec = ExecState::default();
        let now = self.world.game_time;
        if !self.fns.schedule.has_due(now) {
            return;
        }
        let source = self.server_source();
        while let Some(id) = self.fns.schedule.pop_due(now) {
            match id.strip_prefix('#') {
                Some(tag) => {
                    for f in self.fns.store.tag_functions(tag) {
                        self.run_function_by_id(&f, None, source);
                    }
                }
                None => self.run_function_by_id(&id, None, source),
            }
        }
    }
    fn run_function_by_id(&mut self, id: &str, args: Option<&Tag>, source: Source) {
        self.exec.commands = 0;
        if let Some(f) = self.fns.store.functions.get(id).cloned() {
            // `ServerFunctionManager.execute` logs a function that failed to
            // instantiate or run; its lines' own failures stay silent.
            if let Err(e) = self.run_function(&f, args, source) {
                log::warn!(
                    "Horizon: failed to run function {id}: {}",
                    e.message.plain()
                );
            }
        }
    }

    /// The function branch of advancement rewards: resolve the optional function
    /// and execute it as the rewarded player, with suppressed output and GAMEMASTER permission.
    pub(super) fn run_advancement_reward_function(&mut self, id: &str) {
        self.ensure_datapacks();
        let Some(function) = self.fns.store.functions.get(id).cloned() else {
            return;
        };
        let Some(pos) = self.target_position(Target::Player) else {
            return;
        };
        // createCommandSourceStack belongs to the player, not an enclosing
        // execute's position, rotation, output sink or store callback.
        let source = Source {
            pos,
            rot: self.target_rotation(Target::Player),
            silent: true,
            ..self.player_source()
        };
        // The existing runner applies this level to nested function calls too.
        let permission = self
            .fns
            .permission
            .replace(horizon_client::command::vanilla::GAMEMASTERS);
        let callback = self.exec.callback.take();
        let result = self.run_function(&function, None, source);
        self.exec.callback = callback;
        self.fns.permission = permission;
        if let Err(error) = result {
            log::warn!(
                "Horizon: failed to run advancement reward function {id}: {}",
                error.message.plain()
            );
        }
    }

    // ---- running -----------------------------------------------------------------

    /// Run one function with `source`: its commands in order, until a `return`.
    pub(in crate::game) fn run_function(
        &mut self,
        f: &Function,
        args: Option<&Tag>,
        source: Source,
    ) -> R<Outcome> {
        let failure = |key: &str, a: &[String]| {
            let args: Vec<&dyn std::fmt::Display> =
                a.iter().map(|s| s as &dyn std::fmt::Display).collect();
            err(
                "commands.function.instantiationFailure",
                &[&f.id, &horizon_client::text::Text::tr(key, &args).plain()],
            )
        };
        let lines = f.instantiate(args).map_err(|(key, a)| failure(&key, &a))?;
        if let Err((key, a)) = self.parse_macro_lines(f, &lines) {
            return Err(failure(&key, &a));
        }
        // `CallFunction.execute` queues the body one frame deeper with no depth
        // limit; vanilla only stops it at the command quota
        // (`ExecutionContext.runCommandQueue`). Here each call is a native
        // frame, so `max_command_sequence_length` (up to `i32::MAX`) alone
        // could overflow the guest stack. One level (`run_function`,
        // `execute_line`, `run_chain`, the `function` command and what calls
        // it) measured at most 13.7 KiB in a release build, over a direct call,
        // `execute ... run`, `execute if function`, `execute store`, `return
        // run`, a macro and a tag; at a 16 KiB budget the guest stack holds
        // 8192 levels. A deeper call returns `NoReturn` and its body does not
        // run. A big function inlined into the cycle breaks the budget (hence
        // the `inline(never)`s in `commands`), and only a release build shows it.
        const FUNCTION_CALL_STACK_BYTES: usize = 16 * 1024;
        const MAX_FUNCTION_DEPTH: usize =
            horizon_guest_stack::GUEST_STACK_BYTES / FUNCTION_CALL_STACK_BYTES;
        if self.exec.functions.len() >= MAX_FUNCTION_DEPTH {
            return Ok(Outcome::NoReturn);
        }
        self.exec.functions.push(f.id.clone());
        let outer = self.exec.returned.take();
        // A pick made for the command that called the function is not the pick of its lines' selectors.
        let pins = std::mem::take(&mut self.exec.pins);
        // Its lines' own `store`s are called as they run, wherever its caller's results go.
        let held = self.exec.held_stores.take();
        let elsewhere = std::mem::take(&mut self.exec.stores_elsewhere);
        let level = std::mem::replace(&mut self.ui.registries.permission, self.fns.command_level());
        let inner = Source {
            silent: true,
            store: None,
            ..source
        };
        for line in lines {
            let _ = self.execute_line(&line, inner);
            if self.exec.returned.is_some() {
                break;
            }
            if self.exec.commands
                > self
                    .ui
                    .rules
                    .int_at(horizon_client::gamerules::vanilla::MAX_COMMAND_SEQUENCE_LENGTH)
                    .max(1) as u32
            {
                break;
            }
        }
        self.ui.registries.permission = level;
        let returned = std::mem::replace(&mut self.exec.returned, outer);
        self.exec.pins = pins;
        self.exec.held_stores = held;
        self.exec.stores_elsewhere = elsewhere;
        self.exec.functions.pop();
        Ok(match returned {
            None => Outcome::NoReturn,
            Some(Some(v)) => Outcome::Value(v),
            Some(None) => Outcome::Fail,
        })
    }
    /// `MacroFunction.MacroEntry.instantiate`: a `$` line is parsed only after
    /// substitution, at the function compilation permission
    /// (`CommandFunction.fromLines`' `compilationContext`), and a line that
    /// does not parse fails the whole call before any of its lines run.
    fn parse_macro_lines(
        &mut self,
        f: &Function,
        lines: &[String],
    ) -> Result<(), (String, Vec<String>)> {
        if !f.is_macro() {
            return Ok(());
        }
        let level = std::mem::replace(&mut self.ui.registries.permission, self.fns.command_level());
        let d = self.function_dispatcher();
        let mut out = Ok(());
        for (line, entry) in lines.iter().zip(&f.lines) {
            if matches!(entry, datapack::FunctionLine::Macro(_))
                && let Err(error) = d.parse(line, &self.ui.registries).executable()
            {
                out = Err((
                    "commands.function.error.parse".into(),
                    vec![f.id.clone(), line.clone(), error.message.plain()],
                ));
                break;
            }
        }
        self.ui.registries.permission = level;
        out
    }
    /// The tree every function line is checked against, a plain line at load and a macro line
    /// after substitution: the session's (live rules, enabled features and the mods' commands,
    /// registered before functions load), as the server's own dispatcher compiles functions.
    fn function_dispatcher(&self) -> Arc<horizon_client::command::Dispatcher> {
        self.ui.dispatcher.0.clone()
    }
    /// The functions a `FunctionArgument` names: a function or a tag.
    pub(in crate::game) fn functions_named(&mut self, name: &str) -> R<Vec<Function>> {
        match name.strip_prefix('#') {
            // `FunctionArgument`'s lookup: an unknown tag, or one
            // `TagLoader.tryBuildTag` refused (a missing required member),
            // is `arguments.function.tag.unknown`; a valid tag may still
            // expand to no functions.
            Some(tag) => {
                if !self.fns.store.function_tags.contains_key(tag)
                    || self.fns.store.function_tag_invalid(tag)
                {
                    return Err(err("arguments.function.tag.unknown", &[&tag]));
                }
                Ok(self
                    .fns
                    .store
                    .tag_functions(tag)
                    .iter()
                    .filter_map(|id| self.fns.store.functions.get(id).cloned())
                    .collect())
            }
            None => self
                .fns
                .store
                .functions
                .get(name)
                .cloned()
                .map(|f| vec![f])
                .ok_or_else(|| err("arguments.function.unknown", &[&name])),
        }
    }
    /// `if function`: what each function returns (None if it did not).
    pub(in crate::game) fn call_function_ref(
        &mut self,
        name: &str,
        args: Option<&Tag>,
    ) -> R<Vec<Option<i32>>> {
        let functions = self.functions_named(name)?;
        let source = self.command_source.unwrap_or_else(|| self.player_source());
        let mut out = Vec::new();
        for f in functions {
            let result = match self.run_function(&f, args, source)? {
                Outcome::NoReturn => None,
                Outcome::Value(v) => Some(v),
                Outcome::Fail => Some(0),
            };
            out.push(result);
            // `ExecuteCommand.addIsolatedCall` queues the tag's functions with
            // `returnParentFrame`: a `return` (value or fail) runs
            // `Frame.discard` on the isolated frame, so the tag's remaining
            // functions never start.
            if result.is_some() {
                break;
            }
        }
        Ok(out)
    }

    // ---- commands ------------------------------------------------------------------

    /// `FunctionCommand.decorateOutputIfNeeded`: consume only this invocation's
    /// prepared call before its body can invoke another function.
    pub(super) fn cmd_function(&mut self, ctx: &Context) -> R<i32> {
        let source = self.command_source.unwrap_or_else(|| self.player_source());
        let call = if self
            .exec
            .prepared_function
            .as_ref()
            .is_some_and(|p| p.matches(ctx, source))
        {
            std::sync::Arc::unwrap_or_clone(self.exec.prepared_function.take().unwrap().call)
        } else {
            let Some(call) = self.prepare_function_call(ctx)? else {
                return Ok(0);
            };
            self.start_function_call(&call.functions);
            call
        };
        self.execute_function_call(call)
    }
    /// `FunctionCommand.getArgumentTag`: retain the existing resolution and argument validation.
    fn prepare_function_call(&mut self, ctx: &Context) -> R<Option<FunctionCall>> {
        let Some(Arg::Resource(name)) = ctx.get("name").cloned() else {
            return Ok(None);
        };
        let functions = self.functions_named(&name)?;
        if functions.is_empty() {
            let id = name.trim_start_matches('#');
            return Err(err("commands.function.scheduled.no_functions", &[&id]));
        }
        let args = if ctx.has("with") {
            let r = self.data_ref_named(ctx, 0, "source", false)?;
            let data = self.data_of(&r)?;
            let tag = match ctx.get("path") {
                Some(Arg::Str(p)) => {
                    let path = horizon_client::nbt_path::NbtPath::parse(p)
                        .map_err(horizon_client::data_cmd::path_error)?;
                    horizon_client::data_cmd::single_tag(&path, &data)?
                }
                _ => data,
            };
            if !matches!(tag, Tag::Compound(_)) {
                // FunctionCommand.getArgumentTag uses TagType.getName, not the tag's value.
                let names = [
                    "END", "BYTE", "SHORT", "INT", "LONG", "FLOAT", "DOUBLE", "BYTE[]", "STRING",
                    "LIST", "COMPOUND", "INT[]", "LONG[]",
                ];
                return Err(err(
                    "commands.function.error.argument_not_compound",
                    &[&names[usize::from(tag.id())]],
                ));
            }
            Some(tag)
        } else if let Some(Arg::Str(text)) = ctx.get("arguments") {
            Some(
                horizon_core::nbt::parse_snbt(text)
                    .map_err(|e| err("argument.nbt.invalid", &[&e]))?
                    .0,
            )
        } else {
            None
        };
        Ok(Some(FunctionCall { functions, args }))
    }
    /// `FunctionCommand.FunctionCustomExecutor.runGuarded`: send the existing start reply.
    fn start_function_call(&mut self, functions: &[Function]) {
        let message = if functions.len() == 1 {
            Text::translate(
                "commands.function.scheduled.single",
                &[Text::literal(functions[0].id.clone())],
            )
        } else {
            Text::translate(
                "commands.function.scheduled.multiple",
                &[horizon_client::scoreboard_cmd::format_list(
                    functions
                        .iter()
                        .map(|f| Text::literal(f.id.clone()))
                        .collect(),
                )],
            )
        };
        self.feedback(message);
    }
    /// `FunctionCommand.decorateOutputIfNeeded`: retain body, result and callback delivery.
    fn execute_function_call(&mut self, call: FunctionCall) -> R<i32> {
        let FunctionCall { functions, args } = call;
        let source = self.command_source.unwrap_or_else(|| self.player_source());
        let mut sum: i32 = 0;
        let mut any = false;
        let mut failed = false;
        for f in functions {
            match self.run_function(&f, args.as_ref(), source)? {
                Outcome::NoReturn => {}
                Outcome::Value(v) => {
                    any = true;
                    sum = sum.wrapping_add(v);
                    let message = Text::translate(
                        "commands.function.result",
                        &[Text::literal(f.id.clone()), Text::literal(v.to_string())],
                    );
                    self.feedback(message);
                }
                Outcome::Fail => {
                    any = true;
                    failed = true;
                    self.feedback(Text::translate(
                        "commands.function.result",
                        &[Text::literal(f.id.clone()), Text::literal("0")],
                    ));
                }
            }
        }
        self.exec.callback = Some(if failed && sum == 0 {
            Some((false, 0))
        } else {
            any.then_some((true, sum))
        });
        Ok(sum)
    }
    /// `FunctionCommand.queueFunctionsNoReturn`: starts are emitted while the
    /// eligible direct plain-function calls are prepared, before their bodies.
    #[inline(never)]
    pub(in crate::game) fn prepare_function_batch(
        &mut self,
        ctx: &Context,
        sources: &[Source],
    ) -> Option<Vec<PreparedFunctionCall>> {
        if !self.fns.loaded
            || sources.len() < 2
            || !self.exec.functions.is_empty()
            || self.exec.prepared_function.is_some()
            || sources.iter().any(|s| s.silent)
            || ctx.has("with")
            || ctx.get("arguments").is_some()
        {
            return None;
        }
        let Some(Arg::Resource(name)) = ctx.get("name") else {
            return None;
        };
        if name.starts_with('#') || self.fns.store.functions.get(name)?.is_macro() {
            return None;
        }
        let limit = self
            .ui
            .rules
            .int_at(horizon_client::gamerules::vanilla::MAX_COMMAND_SEQUENCE_LENGTH)
            .max(1) as u32;
        if sources.len() > limit.saturating_sub(self.exec.commands) as usize {
            return None;
        }
        // No start or slot is published until the existing validation succeeds.
        let call = self
            .with_source(sources[0], |g| g.prepare_function_call(ctx))
            .ok()??;
        let call = std::sync::Arc::new(call);
        let tasks: Vec<_> = sources
            .iter()
            .map(|&source| PreparedFunctionCall {
                invocation: ctx as *const Context as usize,
                source,
                call: call.clone(),
            })
            .collect();
        for task in &tasks {
            self.with_source(task.source, |g| g.start_function_call(&task.call.functions));
        }
        Some(tasks)
    }
    /// `return <value>` and `return fail` (`return run` is a chain).
    pub(super) fn cmd_return(&mut self, id: &str, ctx: &Context) -> R<i32> {
        if id == "return.fail" {
            self.finish_return(None);
            self.exec.callback = Some(Some((false, 0)));
            return Ok(0);
        }
        let value = match ctx.get("value") {
            Some(Arg::Int(v)) => *v,
            _ => 0,
        };
        self.finish_return(Some(value));
        Ok(value)
    }
    pub(super) fn cmd_schedule(&mut self, id: &str, ctx: &Context) -> R<i32> {
        if id == "schedule.clear" {
            let Some(Arg::Resource(name)) = ctx.get("function").cloned() else {
                return Ok(0);
            };
            let count = self.fns.schedule.remove(&name);
            if count == 0 {
                return Err(err("commands.schedule.cleared.failure", &[&name]));
            }
            self.feedback(Text::translate(
                "commands.schedule.cleared.success",
                &[Text::literal(count.to_string()), Text::literal(name)],
            ));
            self.sync_schedule_registry();
            return Ok(count as i32);
        }
        let Some(Arg::Resource(name)) = ctx.get("function").cloned() else {
            return Ok(0);
        };
        let time = match ctx.get("time") {
            Some(Arg::Int(t)) => *t,
            _ => 0,
        };
        if time == 0 {
            return Err(err("commands.schedule.same_tick", &[]));
        }
        let replace = !ctx.has("append");
        let tick_time = self.world.game_time + i64::from(time);
        let schedule_id = match name.strip_prefix('#') {
            // An unknown tag is empty, and scheduling it is allowed.
            Some(_) => name.clone(),
            None => {
                let Some(f) = self.fns.store.functions.get(&name) else {
                    return Err(err("arguments.function.unknown", &[&name]));
                };
                if f.is_macro() {
                    return Err(err("commands.schedule.macro", &[]));
                }
                name.clone()
            }
        };
        if replace {
            self.fns.schedule.remove(&schedule_id);
        }
        self.fns.schedule.schedule(&schedule_id, tick_time);
        let key = if name.starts_with('#') {
            "commands.schedule.created.tag"
        } else {
            "commands.schedule.created.function"
        };
        self.feedback(Text::translate(
            key,
            &[
                Text::literal(name.trim_start_matches('#').to_owned()),
                Text::literal(time.to_string()),
                Text::literal(tick_time.to_string()),
            ],
        ));
        self.sync_schedule_registry();
        Ok((tick_time.rem_euclid(i64::from(i32::MAX))) as i32)
    }
    /// ReloadCommand: the message, then the (asynchronous) reload; returns 0. Asked inside a
    /// permission answer (a handler that reloads), the handler's service is out of the game: the
    /// mods' commands could not be rebuilt, and the functions would be admitted against the old
    /// ones. The whole reload waits for the next tick then (`run_deferred_reload`).
    pub(super) fn cmd_reload(&mut self) -> R<i32> {
        self.feedback(Text::translate("commands.reload.success", &[]));
        if self.permission_query_state.is_active() {
            log::warn!(
                "Horizon: a reload asked inside a permission answer is done at the next tick"
            );
            self.fns.reload_deferred = true;
            return Ok(0);
        }
        self.reload_datapacks(true, &self.level.enabled_features.clone())
            .map_err(Self::reload_failure)?;
        Ok(0)
    }

    /// The reload `cmd_reload` and the pack change `finish_pack_change` left for the next tick,
    /// once no permission answer runs. A failure is logged: the command that asked for it has
    /// already answered. Only the changes waiting when the drain starts are done, each taken off
    /// the front as it is done, so a change asked while one is applied is checked with the ones
    /// not done yet (`cmd_datapack`) and waits for the next drain.
    pub(in crate::game) fn run_deferred_reload(&mut self) {
        if self.permission_query_state.is_active() {
            return;
        }
        let quiet = Source {
            silent: true,
            ..self.server_source()
        };
        let waiting = self.fns.pack_changes_waiting.len();
        for _ in 0..waiting {
            if self.fns.pack_changes_waiting.is_empty() {
                break;
            }
            let (id, ctx) = self.fns.pack_changes_waiting.remove(0);
            if let Err(error) = self.with_source(quiet, |game| game.datapack_command(&id, &ctx)) {
                log::warn!(
                    "Horizon: the datapack change asked inside a permission answer failed: {}",
                    error.message.plain()
                );
            }
        }
        if !self.fns.reload_deferred {
            return;
        }
        self.fns.reload_deferred = false;
        if let Err(error) = self.reload_datapacks(true, &self.level.enabled_features.clone()) {
            log::warn!(
                "Horizon: the reload asked inside a permission answer failed: {}",
                Self::reload_failure(error).message.plain()
            );
        }
    }
    /// `PackLocationInfo.createChatLink`: the id decorated with its source
    /// (`pack.nameAndSource`, grey) in brackets, green when enabled.
    fn pack_link(&self, id: &str, enabled: bool) -> Text {
        let hint = if enabled { "disable" } else { "enable" };
        let style = text::Style {
            color: Some(if enabled { text::GREEN } else { text::RED }),
            click: Some(text::ClickEvent::SuggestCommand(format!(
                "/datapack {hint} \"{id}\""
            ))),
            ..text::Style::default()
        };
        let description = self
            .fns
            .packs
            .iter()
            .find(|p| p.id == id)
            .map_or_else(|| "Default data pack".to_owned(), |p| p.description());
        let style = text::Style {
            hover: Some(std::sync::Arc::new(Text::literal(format!(
                "{id}\n{description}"
            )))),
            ..style
        };
        let source = if id == "vanilla" {
            "pack.source.builtin"
        } else if self
            .fns
            .packs
            .iter()
            .any(|pack| pack.id == id && pack.is_feature())
        {
            "pack.source.feature"
        } else if self
            .fns
            .packs
            .iter()
            .find(|pack| pack.id == id)
            .and_then(|pack| pack.selection.as_ref())
            .is_some_and(|info| info.source == horizon_client::pack_screen::Source::BuiltIn)
        {
            "pack.source.builtin"
        } else {
            "pack.source.world"
        };
        let name = Text::translate(
            "pack.nameAndSource",
            &[Text::literal(id), Text::translate(source, &[])],
        )
        .with_color(text::GRAY);
        bracketed(name).with_style(&style)
    }
    /// The selected packs, lowest priority first, the built-in `vanilla`
    /// pack at its place among the world's (`PackRepository.getSelectedIds`).
    fn selected_packs(&self) -> Vec<String> {
        if self.cmds.vanilla_disabled {
            return self.fns.enabled.clone();
        }
        self.with_vanilla()
    }
    /// The world's packs with `vanilla` at its place among them, selected or
    /// not: a disabled built-in pack keeps the place it had.
    fn with_vanilla(&self) -> Vec<String> {
        let mut selected = self.fns.enabled.clone();
        let at = self.fns.below_vanilla.min(selected.len());
        selected.insert(at, "vanilla".to_owned());
        selected
    }
    fn pack_selection(&self) -> PackSelection {
        PackSelection {
            enabled: self.fns.enabled.clone(),
            below_vanilla: self.fns.below_vanilla,
            vanilla_disabled: self.cmds.vanilla_disabled,
        }
    }
    fn restore_pack_selection(&mut self, previous: PackSelection) {
        self.fns.enabled = previous.enabled;
        self.fns.below_vanilla = previous.below_vanilla;
        self.cmds.vanilla_disabled = previous.vanilla_disabled;
    }
    /// Take a whole selection (`vanilla` among it or not) as the world's.
    fn set_selected_packs(&mut self, selected: Vec<String>) {
        let before = self.with_vanilla();
        let at = selected.iter().position(|id| id == "vanilla");
        self.cmds.vanilla_disabled = at.is_none();
        self.fns.enabled = selected.into_iter().filter(|id| id != "vanilla").collect();
        // Without `vanilla` in the new selection it keeps the place it had
        // among the packs still enabled.
        self.fns.below_vanilla = at.unwrap_or_else(|| {
            let before_at = before.iter().position(|id| id == "vanilla").unwrap_or(0);
            before[..before_at]
                .iter()
                .filter(|id| self.fns.enabled.contains(id))
                .count()
        });
    }
    /// `PackSelectionConfig` of a pack, for `Pack.Position.insert`: its
    /// default place and whether it is pinned there. The built-in pack's is
    /// `ServerPacksSource.VANILLA_SELECTION_CONFIG` (bottom, free to move).
    fn pack_selection_config(&self, id: &str) -> (horizon_client::packs::Position, bool) {
        use horizon_client::packs::Position;
        if id == "vanilla" {
            return (Position::Bottom, false);
        }
        self.fns
            .packs
            .iter()
            .find(|pack| pack.id == id)
            .and_then(|pack| pack.selection.as_ref())
            .map_or((Position::Top, false), |info| (info.position, info.fixed))
    }
    /// `Pack.Position.insert` (not reversed): `id` goes at its default end of
    /// `list`, past the packs pinned at that end.
    fn default_pack_index(&self, list: &[String], id: &str) -> usize {
        use horizon_client::packs::Position;
        let (own, _) = self.pack_selection_config(id);
        let pinned = |p: &String| {
            let (position, fixed) = self.pack_selection_config(p);
            fixed && position == own
        };
        match own {
            Position::Bottom => list.iter().take_while(|p| pinned(p)).count(),
            Position::Top => list.len() - list.iter().rev().take_while(|p| pinned(p)).count(),
        }
    }
    /// `FileUtil.isPathPartPortable`: no trailing dot and no Windows device
    /// name (CON, PRN, AUX, NUL, COM and LPT with a digit from 1 to 9).
    fn is_portable_name(name: &str) -> bool {
        let stem = name.split('.').next().unwrap_or_default();
        let device = match stem.len() {
            3 => matches!(stem, "com" | "con" | "prn" | "aux" | "nul"),
            4 => matches!(&stem[..3], "com" | "lpt") && matches!(stem.as_bytes()[3], b'1'..=b'9'),
            _ => false,
        };
        !device && !name.ends_with('.')
    }
    /// `DataPackCommand.createPack`: a pack folder with its `data` folder and a
    /// `pack.mcmeta` in the world's datapacks folder.
    fn create_pack(&mut self, ctx: &Context) -> R<i32> {
        let id = match ctx.get("id") {
            Some(Arg::Str(s)) => s.clone(),
            _ => String::new(),
        };
        let description = self.component_arg(ctx, "description")?;
        // FileUtil.isValidPathSegment: lowercase letters, digits, '-', '.' and '_'.
        let valid = !id.is_empty()
            && id != "."
            && id != ".."
            && id
                .chars()
                .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '-' | '.' | '_'));
        if !valid {
            return Err(err("commands.datapack.create.invalid_name", &[&id]));
        }
        if !Self::is_portable_name(&id) {
            return Err(err("commands.datapack.create.invalid_full_name", &[&id]));
        }
        // Without a world there is no datapacks folder to write to.
        if self.world_root.as_os_str().is_empty() {
            return Err(err("commands.datapack.create.io_failure", &[&id]));
        }
        let datapacks = self.world_root.join("datapacks");
        let pack = datapacks.join(&id);
        if pack.exists() {
            return Err(err("commands.datapack.create.already_exists", &[&id]));
        }
        // The data pack version (SharedConstants), written as a bare major
        // number for both bounds, as vanilla does.
        let pack_format = horizon_core::version::DATA_PACK_FORMAT.0;
        let mcmeta = serde_json::json!({
            "pack": {
                "description": description.component(),
                "min_format": pack_format,
                "max_format": pack_format,
            }
        });
        let written = std::fs::create_dir_all(&datapacks)
            .and_then(|()| std::fs::create_dir(&pack))
            .and_then(|()| std::fs::create_dir(pack.join("data")))
            .and_then(|()| {
                std::fs::write(
                    pack.join("pack.mcmeta"),
                    serde_json::to_string_pretty(&mcmeta).unwrap_or_default(),
                )
            });
        if written.is_err() {
            return Err(err("commands.datapack.create.io_failure", &[&id]));
        }
        self.feedback(Text::translate(
            "commands.datapack.create.success",
            &[Text::literal(id)],
        ));
        Ok(1)
    }
    fn missing_pack_features(&self, id: &str) -> Vec<String> {
        self.fns
            .packs
            .iter()
            .find(|pack| pack.id == id)
            .map(|pack| {
                pack.features()
                    .into_iter()
                    .filter(|flag| !self.level.enabled_features.contains(flag))
                    .collect()
            })
            .unwrap_or_default()
    }
    /// `/datapack`. An `enable` or `disable` asked inside a permission answer waits for the next
    /// tick, as `cmd_reload` does: its functions would be admitted against the old commands now.
    /// It is checked and answered now against the selection the changes already waiting make,
    /// while the live selection, which `list` shows, stays as it is.
    pub(super) fn cmd_datapack(&mut self, id: &str, ctx: &Context) -> R<i32> {
        if !matches!(id, "datapack.enable" | "datapack.disable")
            || !self.permission_query_state.is_active()
        {
            return self.datapack_command(id, ctx);
        }
        let live = self.pack_selection();
        let waiting = std::mem::take(&mut self.fns.pack_changes_waiting);
        let quiet = Source {
            silent: true,
            ..self.command_source.unwrap_or_else(|| self.server_source())
        };
        for (id, ctx) in &waiting {
            let _ = self.with_source(quiet, |game| game.datapack_command(id, ctx));
        }
        let answer = self.datapack_command(id, ctx);
        self.fns.pack_changes_waiting = waiting;
        if answer.is_ok() {
            log::warn!(
                "Horizon: a datapack change asked inside a permission answer is done at the next tick"
            );
            self.fns
                .pack_changes_waiting
                .push((id.to_owned(), ctx.clone()));
        }
        self.restore_pack_selection(live);
        answer
    }
    fn datapack_command(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let name = match ctx.get("name") {
            Some(Arg::Str(n)) => Some(n.clone()),
            _ => None,
        };
        if id == "datapack.list" {
            // `DataPackCommand.listEnabledPacks`/`listAvailablePacks` start
            // with `repository.reload()`; enable and disable do not.
            self.rescan_pack_repository();
        }
        let selected = self.selected_packs();
        let previous = self.pack_selection();
        // `DataPackCommand.listAvailablePacks`: a feature pack the world's
        // features do not cover is not available.
        let available: Vec<String> = std::iter::once("vanilla".to_owned())
            .chain(self.fns.packs.iter().map(|p| p.id.clone()))
            .filter(|p| !selected.contains(p))
            .filter(|p| self.missing_pack_features(p).is_empty())
            .collect();
        match id {
            "datapack.create" => self.create_pack(ctx),
            "datapack.list" => {
                let want_enabled = ctx.has("enabled") || (!ctx.has("available"));
                let want_available = ctx.has("available") || (!ctx.has("enabled"));
                let mut total = 0;
                if want_enabled {
                    if selected.is_empty() {
                        self.feedback(Text::translate("commands.datapack.list.enabled.none", &[]));
                    } else {
                        let links: Vec<Text> =
                            selected.iter().map(|p| self.pack_link(p, true)).collect();
                        total += links.len();
                        self.feedback(Text::translate(
                            "commands.datapack.list.enabled.success",
                            &[
                                Text::literal(links.len().to_string()),
                                horizon_client::scoreboard_cmd::format_list(links),
                            ],
                        ));
                    }
                }
                if want_available {
                    if available.is_empty() {
                        self.feedback(Text::translate(
                            "commands.datapack.list.available.none",
                            &[],
                        ));
                    } else {
                        let links: Vec<Text> =
                            available.iter().map(|p| self.pack_link(p, false)).collect();
                        total += links.len();
                        self.feedback(Text::translate(
                            "commands.datapack.list.available.success",
                            &[
                                Text::literal(links.len().to_string()),
                                horizon_client::scoreboard_cmd::format_list(links),
                            ],
                        ));
                    }
                }
                Ok(total as i32)
            }
            "datapack.enable" => {
                let name = name.unwrap_or_default();
                self.datapack_arg(&name, true, &selected)?;
                // `DataPackCommand`'s inserters edit the whole selected list,
                // the built-in pack included.
                let mut list = selected.clone();
                let index = if ctx.has("first") {
                    0
                } else if let Some(Arg::Str(existing)) = ctx.get("existing") {
                    self.datapack_arg(existing, false, &selected)?;
                    let at = list.iter().position(|p| p == existing).unwrap_or(0);
                    if ctx.has("before") { at } else { at + 1 }
                } else if ctx.has("last") {
                    list.len()
                } else {
                    self.default_pack_index(&list, &name)
                };
                list.insert(index, name.clone());
                self.feedback(Text::translate(
                    "commands.datapack.modify.enable",
                    &[self.pack_link(&name, true)],
                ));
                self.set_selected_packs(list);
                self.finish_pack_change(previous)
            }
            _ => {
                let name = name.unwrap_or_default();
                self.datapack_arg(&name, false, &selected)?;
                if self
                    .fns
                    .packs
                    .iter()
                    .find(|pack| pack.id == name)
                    .and_then(|pack| pack.selection.as_ref())
                    .is_some_and(|info| info.required)
                {
                    return Err(err("horizon.datapack.required", &[&name]));
                }
                let mut list = selected.clone();
                list.retain(|p| p != &name);
                self.feedback(Text::translate(
                    "commands.datapack.modify.disable",
                    &[self.pack_link(&name, true)],
                ));
                self.set_selected_packs(list);
                self.finish_pack_change(previous)
            }
        }
    }
    /// `DataPackCommand.getPack`: the pack an argument names, refused when
    /// unknown, already in (`enabling`) or out of the selection, a feature
    /// pack whose flag stays on (`ERROR_CANNOT_DISABLE_FEATURE`, also for the
    /// `existing` pack of `before`/`after`), or asking for features the world
    /// lacks.
    fn datapack_arg(&self, id: &str, enabling: bool, selected: &[String]) -> R<()> {
        if id != "vanilla" && !self.fns.packs.iter().any(|p| p.id == id) {
            return Err(err("commands.datapack.unknown", &[&id]));
        }
        let enabled = selected.iter().any(|p| p == id);
        if enabling && enabled {
            return Err(err("commands.datapack.enable.failed", &[&id]));
        }
        if !enabling && !enabled {
            return Err(err("commands.datapack.disable.failed", &[&id]));
        }
        if !enabling
            && self
                .fns
                .packs
                .iter()
                .any(|pack| pack.id == id && pack.is_feature() && !pack.features().is_empty())
        {
            return Err(err("commands.datapack.disable.failed.feature", &[&id]));
        }
        let missing = self.missing_pack_features(id);
        if !missing.is_empty() {
            return Err(err(
                "commands.datapack.enable.failed.no_flags",
                &[&id, &missing.join(", ")],
            ));
        }
        Ok(())
    }
    /// `PackRepository.reload`: find the world's packs again
    /// (`discoverAvailable`, every pack finder) and keep the selected ones
    /// that are still there, with any required pack added
    /// (`rebuildSelected`). The loaded data stays until the next reload, so
    /// a selected pack keeps the copy it was loaded from.
    fn rescan_pack_repository(&mut self) {
        let additional = super::pack_finders::data_packs(&self.mods);
        let packs: Vec<Arc<DataPack>> = super::pack_finders::data_repository(
            &self.world_root,
            &self.options.resources,
            &additional,
        )
        .into_iter()
        .map(|pack| {
            self.fns
                .packs
                .iter()
                .find(|loaded| loaded.id == pack.id && self.fns.enabled.contains(&loaded.id))
                .cloned()
                .unwrap_or_else(|| Arc::new(pack))
        })
        .collect();
        // Rebuild with the built-in pack in the selection, so a required pack
        // added at the bottom lands under it and the packs below it stay
        // there (`PackRepository.rebuildSelected`).
        let (enabled, below_vanilla) =
            datapack::selected_split(packs.iter().map(Arc::as_ref), &self.with_vanilla());
        self.fns.enabled = enabled;
        self.fns.below_vanilla = below_vanilla;
        self.fns.packs = packs;
        // `/datapack enable` and `disable` suggest from the repository the
        // reload left (`getAvailablePacks`, `getSelectedPacks`).
        let selected = self.selected_packs();
        let vanilla_disabled = self.cmds.vanilla_disabled;
        let reg = &mut self.ui.registries;
        reg.datapacks_enabled = selected;
        reg.datapacks_disabled = self
            .fns
            .packs
            .iter()
            .filter(|p| !self.fns.enabled.contains(&p.id))
            .map(|p| p.id.clone())
            .collect();
        if vanilla_disabled {
            reg.datapacks_disabled.insert(0, "vanilla".into());
        }
    }
    /// `ReloadCommand.reloadPacks`: no message of its own. It reloads the
    /// server's data as `/reload` does (`reload_datapacks`), the content
    /// tables with the functions.
    /// Applies the selection a `/datapack enable` or `disable` just made and answers the selected
    /// packs' count. Inside a permission answer the change is only checked (`cmd_datapack`).
    fn finish_pack_change(&mut self, previous: PackSelection) -> R<i32> {
        if !self.permission_query_state.is_active() {
            self.apply_pack_change(previous)?;
        }
        Ok(self.selected_packs().len() as i32)
    }
    fn apply_pack_change(&mut self, previous: PackSelection) -> R<()> {
        // One resolve for the store and the tables, as `/reload`'s is: the
        // timers already in memory stay, and none come back from disk
        // (`ServerFunctionManager` keeps its queue over a pack change).
        let additional = super::pack_finders::data_packs(&self.mods);
        let mut stack = pack_stack(
            &self.world_root,
            &self.options.resources,
            &self.pack.data_source,
            &self.pack.data_changes,
            self.cmds.vanilla_disabled,
            &self.level.enabled_features,
            &additional,
        );
        // Required packs may join the world's; rebuilding with the built-in
        // pack in the selection keeps it above the same ones it was, and a
        // required pack at the bottom lands under it.
        let (enabled, below_vanilla) =
            datapack::selected_split(stack.packs.iter().map(Arc::as_ref), &self.with_vanilla());
        stack.enabled = enabled;
        stack.below_vanilla = below_vanilla;
        let prepared = match self.prepare_pack_condition_reload(&stack) {
            Ok(prepared) => prepared,
            Err(error) => {
                log::error!("Failed to execute reload");
                self.restore_pack_selection(previous);
                return Err(Self::reload_failure(error));
            }
        };
        let root = self.options.resources.clone();
        let context = match self.prepare_loop_context(&root) {
            Ok(context) => context,
            Err(error) => {
                self.restore_pack_selection(previous);
                return Err(Self::reload_failure(ReloadStageError::DataSource(
                    error.to_string(),
                )));
            }
        };
        let prepared = self.apply_server_reload_callbacks(prepared);
        let world = match self.prepare_world_reload(&stack, &root) {
            Ok(world) => world,
            Err(error) => {
                self.restore_pack_selection(previous);
                return Err(Self::reload_failure(ReloadStageError::DataSource(
                    error.to_string(),
                )));
            }
        };
        self.install_loop_context(context);
        self.fns.packs = stack.packs.clone();
        self.fns.enabled = stack.enabled.clone();
        self.fns.below_vanilla = stack.below_vanilla;
        self.pack.additional_data = additional.into();
        self.record_pack_selection();
        self.fns.load_pending = true;
        self.install_world_tables(world);
        self.build_native_commands(&self.level.enabled_features.clone());
        self.apply_server_reload(prepared, &stack);
        self.run_native_advancement_grants();
        Ok(())
    }

    fn reload_failure(error: ReloadStageError) -> horizon_client::command::CommandError {
        log::warn!("Failed to execute reload: {error}");
        horizon_client::command::CommandError::new(
            Text::translate("commands.reload.failure", &[])
                .append(Text::literal(format!("\n{error}"))),
        )
    }

    // ---- predicates -------------------------------------------------------------------

    /// `ResourceOrIdArgument.getLootPredicate`: accept the inline or named
    /// predicate, then test it with the existing source entity and origin.
    pub(in crate::game) fn check_predicate(&mut self, id: &str) -> R<bool> {
        self.ensure_datapacks();
        // ResourceOrIdArgument retains either an inline value or a named id.
        // Both use the same evaluator and command-source context below.
        let json = if id.starts_with('{') {
            let (tag, _) = horizon_core::nbt::parse_snbt(id)
                .map_err(|e| err("argument.nbt.invalid", &[&e]))?;
            horizon_client::scoreboard::tag_to_json(&tag)
        } else {
            self.fns.store.predicates.get(id).cloned().ok_or_else(|| {
                let id = if id.contains(':') {
                    id.to_string()
                } else {
                    format!("minecraft:{id}")
                };
                err(
                    "argument.resource_or_id.no_such_element",
                    &[&id, &"minecraft:predicate"],
                )
            })?
        };
        let source = self.command_source.unwrap_or_else(|| self.player_source());
        let view = source.entity.map(|t| {
            let scores = self.holder_name(t).map(|holder| {
                self.score
                    .board
                    .holder_scores(&holder)
                    .into_iter()
                    .map(|(objective, value)| (objective.name.clone(), value))
                    .collect()
            });
            let mut view = self.command_entity_view(t, &json);
            view.scores = scores;
            view
        });
        Ok(self.command_conditions_hold(&json, view.as_ref(), source.pos))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_game;

    /// `DataPackCommand`'s inserters edit the whole selected list, the
    /// built-in pack included: `first` and `before vanilla` put a pack under
    /// it, where vanilla's own tag still adds its members over the pack's
    /// `replace`, and the place survives a reload from the saved selection.
    #[test]
    #[ignore = "daily"]
    fn datapack_enable_places_packs_around_the_vanilla_pack() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let scratch = tempfile::tempdir().unwrap();
            let pack = scratch.path().join("datapacks/x");
            std::fs::create_dir_all(pack.join("data/minecraft/tags/block")).unwrap();
            std::fs::write(
                pack.join("pack.mcmeta"),
                r#"{"pack":{"description":"Order fixture"}}"#,
            )
            .unwrap();
            std::fs::write(
                pack.join("data/minecraft/tags/block/wool.json"),
                r#"{"replace":true,"values":["minecraft:stone"]}"#,
            )
            .unwrap();
            game.world_root = scratch.path().to_owned();
            game.set_allow_commands(true);
            game.reload_datapacks(false, &[]).unwrap();
            let wool = |game: &Game<'_>| {
                let tag = &game.items().block_tags["minecraft:wool"];
                (
                    tag.contains("minecraft:stone"),
                    tag.contains("minecraft:white_wool"),
                )
            };
            assert!(game.run_command("datapack disable \"file/x\""));
            assert!(game.run_command("datapack enable \"file/x\" first"));
            assert_eq!(game.selected_packs(), ["file/x", "vanilla"]);
            assert_eq!(wool(game), (true, true));
            assert_eq!(
                game.level.data_packs.as_ref().map(|s| s.0.clone()),
                Some(vec!["file/x".to_owned(), "vanilla".to_owned()])
            );
            game.level.write(scratch.path()).unwrap();
            game.reload_datapacks(false, &[]).unwrap();
            assert_eq!(game.selected_packs(), ["file/x", "vanilla"]);

            assert!(game.run_command("datapack disable \"file/x\""));
            assert!(game.run_command("datapack enable \"file/x\" after vanilla"));
            assert_eq!(game.selected_packs(), ["vanilla", "file/x"]);
            assert_eq!(wool(game), (true, false));

            assert!(game.run_command("datapack disable \"file/x\""));
            assert!(game.run_command("datapack enable \"file/x\" before vanilla"));
            assert_eq!(game.selected_packs(), ["file/x", "vanilla"]);
            assert_eq!(wool(game), (true, true));
        });
    }

    /// `ServerPacksSource.FEATURE_SELECTION_CONFIG`: a feature pack enabled
    /// with no place given goes on top of the world's packs.
    #[test]
    #[ignore = "daily"]
    fn datapack_enable_puts_a_feature_pack_on_top() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let scratch = tempfile::tempdir().unwrap();
            let pack = scratch.path().join("datapacks/x");
            std::fs::create_dir_all(pack.join("data")).unwrap();
            std::fs::write(
                pack.join("pack.mcmeta"),
                r#"{"pack":{"description":"Order fixture"}}"#,
            )
            .unwrap();
            game.world_root = scratch.path().to_owned();
            game.set_allow_commands(true);
            game.reload_datapacks(false, &[]).unwrap();
            game.level.enabled_features = vec![
                "minecraft:vanilla".to_owned(),
                "minecraft:trade_rebalance".to_owned(),
            ]
            .into();
            assert!(game.run_command("datapack enable trade_rebalance"));
            assert_eq!(
                game.selected_packs(),
                ["vanilla", "file/x", "trade_rebalance"]
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn first_world_open_admits_block_function() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let folder = "first-open-block-function";
            let world = std::env::current_dir().unwrap().join("saves").join(folder);
            let pack = world.join("datapacks/first_open");
            let functions = pack.join("data/first_open/function");
            std::fs::create_dir_all(&functions).unwrap();
            let f = horizon_core::version::DATA_PACK_FORMAT;
            std::fs::write(
                pack.join("pack.mcmeta"),
                serde_json::json!({"pack":{
                    "description":"First open regression", "pack_format":f.0,
                    "min_format":[f.0,f.1], "max_format":[f.0,f.1]
                }})
                .to_string(),
            )
            .unwrap();
            std::fs::write(
                functions.join("block.mcfunction"),
                "execute if block 0 64 0 minecraft:repeater[delay=2] run return 1\n",
            )
            .unwrap();
            std::fs::write(
                functions.join("invalid.mcfunction"),
                "setblock 0 64 0 first_open:missing_block\n",
            )
            .unwrap();
            let request = crate::game::world_loading::WorldRequest::new(
                folder,
                None,
                Some(3042),
                true,
                None,
                game.level.rule_registry.clone(),
            )
            .unwrap();
            game.load_world(request).unwrap();
            assert!(
                game.fns.store.functions.contains_key("first_open:block"),
                "first-open admission errors: {:?}",
                game.fns.store.errors
            );
            assert!(!game.fns.store.functions.contains_key("first_open:invalid"));
            assert!(
                game.fns
                    .store
                    .errors
                    .iter()
                    .any(|(id, _)| id == "first_open:invalid")
            );
        });
    }

    /// A world's commands and functions name its data packs' features from its first open, except
    /// those that do not decode, and the next world's do not.
    #[test]
    #[ignore = "daily"]
    fn commands_name_only_the_open_worlds_pack_features() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            for (folder, packed) in [("pack-feature", true), ("no-pack-feature", false)] {
                let world = std::env::current_dir().unwrap().join("saves").join(folder);
                if packed {
                    let pack = world.join("datapacks/x");
                    let features = pack.join("data/x/worldgen/feature");
                    let functions = pack.join("data/x/function");
                    std::fs::create_dir_all(&features).unwrap();
                    std::fs::create_dir_all(&functions).unwrap();
                    let f = horizon_core::version::DATA_PACK_FORMAT;
                    std::fs::write(
                        pack.join("pack.mcmeta"),
                        serde_json::json!({"pack":{
                            "description":"Pack feature", "pack_format":f.0,
                            "min_format":[f.0,f.1], "max_format":[f.0,f.1]
                        }})
                        .to_string(),
                    )
                    .unwrap();
                    std::fs::write(
                        features.join("layer.json"),
                        r#"{"type":"minecraft:fill_layer","height":0,"state":"minecraft:stone"}"#,
                    )
                    .unwrap();
                    std::fs::write(features.join("bad.json"), "{}").unwrap();
                    let placed = pack.join("data/x/worldgen/placed_feature");
                    std::fs::create_dir_all(&placed).unwrap();
                    std::fs::write(
                        placed.join("layer.json"),
                        r#"{"feature":"x:layer","placement":[]}"#,
                    )
                    .unwrap();
                    std::fs::write(placed.join("bad.json"), "{}").unwrap();
                    for (function, feature) in [("place", "x:layer"), ("place_bad", "x:bad")] {
                        std::fs::write(
                            functions.join(format!("{function}.mcfunction")),
                            format!("place feature {feature} 0 64 0\n"),
                        )
                        .unwrap();
                    }
                }
                let request = crate::game::world_loading::WorldRequest::new(
                    folder,
                    None,
                    Some(1),
                    true,
                    None,
                    game.level.rule_registry.clone(),
                )
                .unwrap();
                game.load_world(request).unwrap();
                let ids = game.ui.registries.ids("minecraft:worldgen/feature");
                assert!(ids.iter().any(|id| id == "minecraft:oak"), "{ids:?}");
                for registry in [
                    "minecraft:worldgen/feature",
                    "minecraft:worldgen/placed_feature",
                ] {
                    let ids = game.ui.registries.ids(registry);
                    assert_eq!(ids.iter().any(|id| id == "x:layer"), packed, "{registry}");
                    assert!(!ids.iter().any(|id| id == "x:bad"), "{registry}");
                }
                assert!(!game.fns.store.functions.contains_key("x:place_bad"));
                assert_eq!(
                    game.fns.store.functions.contains_key("x:place"),
                    packed,
                    "{:?}",
                    game.fns.store.errors
                );
            }
        });
    }

    /// arismoko/horizon#4449: the mods' commands are in the tree before functions load, from the first world open
    /// on, so a plain line and a macro line naming one both load and run; an unknown command is
    /// refused as before, and a command the mods stop registering is refused after a reload.
    #[test]
    #[ignore = "daily"]
    fn functions_name_mod_commands_from_the_first_world_open() {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        struct Commands {
            offered: Arc<AtomicBool>,
            ran: Arc<AtomicU32>,
        }
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Commands {
            fn register_commands(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RegisterCommandsEvent<'_>,
            ) {
                if self.offered.load(Ordering::Relaxed) {
                    event
                        .commands
                        .push(mod_api::Command::new("fnmod [n:integer]"));
                }
            }
            fn run_mod_command(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: &mut mod_api::RunModCommandEvent<'_>,
            ) -> mod_api::Flow {
                self.ran.fetch_add(1, Ordering::Relaxed);
                mod_api::Flow::Cancel
            }
        }
        let offered = Arc::new(AtomicBool::new(true));
        let ran = Arc::new(AtomicU32::new(0));
        let mods = vec![mod_api::ModEntry::new(
            "fnmod",
            Box::new(Commands {
                offered: offered.clone(),
                ran: ran.clone(),
            }),
        )];
        mod_platform::testing::with_mods(mods.into(), || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                let scratch = tempfile::tempdir().unwrap();
                let folder = "functions-name-mod-commands";
                let world = scratch.path().join(folder);
                let pack = world.join("datapacks/fnmod");
                let functions = pack.join("data/fnmod/function");
                std::fs::create_dir_all(&functions).unwrap();
                let f = horizon_core::version::DATA_PACK_FORMAT;
                std::fs::write(
                    pack.join("pack.mcmeta"),
                    serde_json::json!({"pack":{
                        "description":"Mod commands in functions", "pack_format":f.0,
                        "min_format":[f.0,f.1], "max_format":[f.0,f.1]
                    }})
                    .to_string(),
                )
                .unwrap();
                for (name, line) in [
                    ("plain", "fnmod 1"),
                    ("macro", "$fnmod $(n)"),
                    ("unknown", "nosuchmodcommand"),
                ] {
                    std::fs::write(functions.join(format!("{name}.mcfunction")), line).unwrap();
                }
                let mut request = crate::game::world_loading::WorldRequest::new(
                    folder,
                    None,
                    Some(3042),
                    true,
                    None,
                    game.level.rule_registry.clone(),
                )
                .unwrap();
                request.save_root = world;
                game.load_world(request).unwrap();
                let store = &game.fns.store;
                assert!(
                    store.functions.contains_key("fnmod:plain"),
                    "{:?}",
                    store.errors
                );
                assert!(
                    store.functions.contains_key("fnmod:macro"),
                    "{:?}",
                    store.errors
                );
                assert!(!store.functions.contains_key("fnmod:unknown"));
                let refusal = |game: &Game<'_>, id: &str| {
                    game.fns
                        .store
                        .errors
                        .iter()
                        .find(|(f, _)| f == id)
                        .map(|(_, e)| e.clone())
                };
                assert!(
                    refusal(game, "fnmod:unknown")
                        .unwrap()
                        .starts_with("Invalid command \"nosuchmodcommand\": ")
                );
                game.ui.registries.permission = 4;
                assert!(game.run_command("function fnmod:plain"));
                assert!(game.run_command("function fnmod:macro {n:3}"));
                assert_eq!(ran.load(Ordering::Relaxed), 2);
                offered.store(false, Ordering::Relaxed);
                let features = game.level.enabled_features.clone();
                game.reload_datapacks(false, &features).unwrap();
                assert!(!game.fns.store.functions.contains_key("fnmod:plain"));
                assert!(
                    refusal(game, "fnmod:plain")
                        .unwrap()
                        .starts_with("Invalid command \"fnmod 1\": ")
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn prepared_function_calls_keep_causality_and_fallback_boundaries() {
        use horizon_client::motion::PlayerMotion;
        use horizon_core::geometry::Vec3;
        with_game(|game| {
            game.options.dedicated = None;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(4.5, 202.0, 4.5)).unwrap());
            game.creative = true;
            // Supply the synthetic chunk before forceload's synchronous load barrier.
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.world_root = std::env::current_dir().unwrap().join("h155-causal-world");
            let pack = game.world_root.join("datapacks/h155_causal");
            let dir = pack.join("data/h155c/function");
            std::fs::create_dir_all(&dir).unwrap();
            let f = horizon_core::version::DATA_PACK_FORMAT;
            std::fs::write(pack.join("pack.mcmeta"), serde_json::json!({"pack":{"description":"H155 causal controls","pack_format":f.0,"min_format":[f.0,f.1],"max_format":[f.0,f.1]}}).to_string()).unwrap();
            let body = "execute if score @s h155c_id matches 1 run scoreboard players operation #seen_a h155c = #r h155c\nexecute if score @s h155c_id matches 2 run scoreboard players operation #seen_b h155c = #r h155c\nscoreboard players add #calls h155c 1\nscoreboard players operation #trace h155c *= #ten h155c\nscoreboard players operation #trace h155c += @s h155c_id\n";
            for (name, tail) in [
                ("zero", "return 0\n"),
                ("five", "return 5\n"),
                ("fail", "return fail\n"),
                ("none", ""),
            ] {
                std::fs::write(
                    dir.join(format!("{name}.mcfunction")),
                    format!("{body}{tail}"),
                )
                .unwrap();
            }
            for (name, text) in [
                (
                    "early",
                    "scoreboard players add #early h155c 1\nreturn 0\nscoreboard players add #late h155c 1\n",
                ),
                ("inner", "scoreboard players add #inner h155c 1\nreturn 0\n"),
                (
                    "outer",
                    "function h155c:inner\nscoreboard players add #outer h155c 1\nreturn 5\n",
                ),
                (
                    "nested",
                    "execute as @e[type=pig,tag=h155c,sort=nearest,limit=2] run function h155c:inner\nreturn 0\n",
                ),
                (
                    "macro",
                    "$scoreboard players add #macro h155c $(amount)\nreturn 0\n",
                ),
            ] {
                std::fs::write(dir.join(format!("{name}.mcfunction")), text).unwrap();
            }
            std::fs::create_dir_all(pack.join("data/h155c/tags/function")).unwrap();
            std::fs::write(
                pack.join("data/h155c/tags/function/pair.json"),
                r#"{"values":["h155c:zero","h155c:five"]}"#,
            )
            .unwrap();
            game.reload_datapacks(false, &game.level.enabled_features.clone())
                .unwrap();
            game.build_registries();
            game.set_allow_commands(true);
            assert_eq!(game.fns.store.tag_functions("h155c:pair").len(), 2);
            assert!(
                game.fns
                    .store
                    .functions
                    .get("h155c:macro")
                    .unwrap()
                    .is_macro()
            );
            assert!(game.run_command("forceload add 0 0 15 15"));
            assert!(game.world.loaded(4, 4));
            assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
            for (n, x) in [(1, 4.5), (2, 8.5)] {
                assert!(game.run_command(&format!("summon pig {x} 200 4.5 {{UUID:[I;155,2,0,{n}],Tags:[\"h155c\"],NoAI:1b,NoGravity:1b,Health:10f}}")));
                assert!(game.run_command(&format!("execute if entity @e[type=pig,nbt={{UUID:[I;155,2,0,{n}],Health:10f,NoAI:1b,NoGravity:1b,Pos:[{x}d,200d,4.5d]}}]")));
            }
            assert!(game.run_command("scoreboard objectives add h155c dummy"));
            assert!(game.run_command("scoreboard objectives add h155c_id dummy"));
            for (holder, id) in [
                ("@s".to_owned(), 3),
                ("@e[nbt={UUID:[I;155,2,0,1]},limit=1]".to_owned(), 1),
                ("@e[nbt={UUID:[I;155,2,0,2]},limit=1]".to_owned(), 2),
            ] {
                assert!(
                    game.run_command(&format!("scoreboard players set {holder} h155c_id {id}"))
                );
            }
            assert!(game.run_command("scoreboard players set #ten h155c 10"));
            fn score(g: &Game<'_>, h: &str) -> i32 {
                g.score.board.score(h, "h155c").unwrap().value
            }
            fn reset(g: &mut Game<'_>) {
                for h in [
                    "#calls", "#trace", "#seen_a", "#seen_b", "#early", "#late", "#inner",
                    "#outer", "#macro",
                ] {
                    assert!(g.run_command(&format!("scoreboard players set {h} h155c 0")));
                }
                assert!(g.run_command("scoreboard players set #r h155c 91"));
                assert!(g.run_command("scoreboard players set #s h155c 17"));
            }
            fn capture(g: &mut Game<'_>, line: &str) -> (Vec<String>, Vec<(bool, i32)>) {
                g.chat_capture = Some(Vec::new());
                g.cmds.results = Some(Vec::new());
                assert!(g.run_command(line));
                let texts = g.chat_capture.take().unwrap();
                let callbacks = g.cmds.results.take().unwrap();
                println!("causal raw {line}: {texts:?} callbacks={callbacks:?}");
                assert!(
                    g.exec.prepared_function.is_none(),
                    "no prepared call after command/error/return"
                );
                (
                    texts
                        .iter()
                        .map(|m| m.translation_key().unwrap_or("literal").to_owned())
                        .collect(),
                    callbacks,
                )
            }
            let start = "commands.function.scheduled.single".to_owned();
            let result = "commands.function.result".to_owned();
            let prefix = "execute store result score #r h155c store success score #s h155c as @e[type=pig,tag=h155c,sort=nearest,limit=2] run ";
            let clock = game.world.game_time;
            let chunks = game.world.chunks.len();
            for (name, value, success) in [
                ("zero", Some(0), true),
                ("five", Some(5), true),
                ("fail", Some(0), false),
                ("none", None, false),
            ] {
                reset(game);
                let (keys, callbacks) = capture(game, &format!("{prefix}function h155c:{name}"));
                let mut expected = vec![start.clone(); 2];
                if value.is_some() {
                    expected.extend(vec![result.clone(); 2]);
                }
                assert_eq!(keys, expected);
                assert_eq!(
                    callbacks,
                    value.map_or_else(Vec::new, |v| vec![(success, v); 2])
                );
                assert_eq!((score(game, "#calls"), score(game, "#trace")), (2, 12));
                assert_eq!(score(game, "#seen_a"), 91);
                assert_eq!(
                    score(game, "#seen_b"),
                    value.unwrap_or(91),
                    "first source callback/store precedes second body"
                );
                assert_eq!(score(game, "#r"), value.unwrap_or(91));
                assert_eq!(
                    score(game, "#s"),
                    if value.is_some() {
                        i32::from(success)
                    } else {
                        17
                    }
                );
            }
            // Each actual actor owns its leaf store; shared ancestors still deliver oldest first.
            reset(game);
            for n in [1, 2] {
                assert!(game.run_command(&format!(
                    "scoreboard players set @e[nbt={{UUID:[I;155,2,0,{n}]}},limit=1] h155c 91"
                )));
            }
            let (keys, callbacks) = capture(
                game,
                "execute store result score #chain h155c as @e[type=pig,tag=h155c,sort=nearest,limit=2] store success score #chain h155c store result score @s h155c run function h155c:five",
            );
            assert_eq!(
                keys,
                vec![start.clone(), start.clone(), result.clone(), result.clone()]
            );
            assert_eq!(callbacks, vec![(true, 5); 2]);
            assert_eq!(
                score(game, "#chain"),
                1,
                "ancestor result then child success"
            );
            assert_eq!((score(game, "#calls"), score(game, "#trace")), (2, 12));
            for n in [1, 2] {
                let (_, callbacks) = capture(
                    game,
                    &format!(
                        "scoreboard players get @e[nbt={{UUID:[I;155,2,0,{n}]}},limit=1] h155c"
                    ),
                );
                assert_eq!(
                    callbacks,
                    vec![(true, 5)],
                    "actual actor's own result store"
                );
            }
            // These ineligible variants preserve the legacy path, not a Java-order parity claim.
            for line in [
                "execute as @e[type=pig,tag=h155c,sort=nearest,limit=2] if entity @s run function h155c:zero",
                "execute run execute as @e[type=pig,tag=h155c,sort=nearest,limit=2] run function h155c:zero",
                "execute as @e[type=pig,tag=h155c,sort=nearest,limit=2] run function h155c:macro {amount:1}",
            ] {
                reset(game);
                let (keys, callbacks) = capture(game, line);
                assert_eq!(
                    keys,
                    vec![start.clone(), result.clone(), start.clone(), result.clone()],
                    "unchanged ineligible path"
                );
                assert_eq!(callbacks, vec![(true, 0); 2]);
            }
            reset(game);
            let (keys, callbacks) = capture(
                game,
                "execute as @e[type=pig,tag=h155c,sort=nearest,limit=2] run function #h155c:pair",
            );
            assert_eq!(
                keys,
                vec![
                    "commands.function.scheduled.multiple".to_owned(),
                    result.clone(),
                    result.clone(),
                    "commands.function.scheduled.multiple".to_owned(),
                    result.clone(),
                    result.clone()
                ]
            );
            assert_eq!(callbacks, vec![(true, 5); 2]);
            assert_eq!(score(game, "#calls"), 4);
            reset(game);
            let source = Source {
                silent: true,
                ..game.player_source()
            };
            let (keys, callbacks) = game.with_source(source, |g| {
                capture(g, &format!("{prefix}function h155c:zero"))
            });
            assert!(keys.is_empty());
            assert_eq!(callbacks, vec![(true, 0); 2]);
            assert_eq!(score(game, "#trace"), 12);
            reset(game);
            let (keys, callbacks) = capture(game, &format!("{prefix}function h155c:missing"));
            assert!(keys.is_empty());
            assert_eq!(callbacks, vec![(false, 0); 2]);
            assert_eq!(score(game, "#calls"), 0);
            for line in [
                "function h155c:five",
                "execute as @e[type=pig,tag=h155c,sort=nearest,limit=1] run function h155c:five",
            ] {
                reset(game);
                let (keys, callbacks) = capture(game, line);
                assert_eq!(keys, vec![start.clone(), result.clone()]);
                assert_eq!(callbacks, vec![(true, 5)]);
            }
            reset(game);
            let (keys, callbacks) = capture(game, &format!("{prefix}function h155c:outer"));
            assert_eq!(
                keys,
                vec![start.clone(), start.clone(), result.clone(), result.clone()]
            );
            assert_eq!(callbacks, vec![(true, 5); 2]);
            assert_eq!((score(game, "#inner"), score(game, "#outer")), (2, 2));
            reset(game);
            let (keys, callbacks) = capture(game, "function h155c:nested");
            assert_eq!(keys, vec![start.clone(), result.clone()]);
            assert_eq!(callbacks, vec![(true, 0)]);
            assert_eq!(score(game, "#inner"), 2);
            reset(game);
            let (_, callbacks) = capture(game, &format!("{prefix}function h155c:early"));
            assert_eq!(callbacks, vec![(true, 0); 2]);
            assert_eq!((score(game, "#early"), score(game, "#late")), (2, 0));
            // These are preservation/cleanup controls, not a Java limit-parity claim.
            for budget in [1, 4] {
                reset(game);
                assert!(
                    game.run_command(&format!("gamerule max_command_sequence_length {budget}"))
                );
                let (keys, callbacks) = capture(game, &format!("{prefix}function h155c:early"));
                if budget == 1 {
                    assert!(keys.is_empty() && callbacks.is_empty());
                    assert_eq!(score(game, "#early"), 0);
                } else {
                    assert_eq!(callbacks, vec![(true, 0)]);
                    assert_eq!((score(game, "#early"), score(game, "#late")), (1, 0));
                    assert_eq!(keys.iter().filter(|k| **k == start).count(), 2);
                }
                assert!(game.run_command("gamerule max_command_sequence_length 65536"));
                reset(game);
                let (keys, callbacks) = capture(game, &format!("{prefix}function h155c:five"));
                assert_eq!(
                    keys,
                    vec![start.clone(), start.clone(), result.clone(), result.clone()]
                );
                assert_eq!(callbacks, vec![(true, 5); 2]);
                assert_eq!(score(game, "#seen_b"), 5);
            }
            assert_eq!(game.world.game_time, clock);
            assert_eq!(game.world.chunks.len(), chunks);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn forked_function_replies_keep_task_order_and_actual_callbacks() {
        use horizon_client::motion::PlayerMotion;
        use horizon_core::geometry::Vec3;
        with_game(|game| {
            game.options.dedicated = None;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(4.5, 202.0, 4.5)).unwrap());
            game.creative = true;
            // Supply the synthetic chunk before forceload's synchronous load barrier.
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.world_root = std::env::current_dir().unwrap().join("h155-world");
            let pack = game.world_root.join("datapacks/h155_unit");
            let dir = pack.join("data/h155/function");
            std::fs::create_dir_all(&dir).unwrap();
            let format = horizon_core::version::DATA_PACK_FORMAT;
            std::fs::write(
                pack.join("pack.mcmeta"),
                serde_json::json!({"pack": {
                    "description":"H155 actual Game regression", "pack_format":format.0,
                    "min_format":[format.0,format.1], "max_format":[format.0,format.1]
                }})
                .to_string(),
            )
            .unwrap();
            let body = "scoreboard players add #calls h155 1\nscoreboard players add @s h155 1\nscoreboard players operation #trace h155 *= #ten h155\nscoreboard players operation #trace h155 += @s h155_id\n";
            for (name, tail) in [
                ("zero", "return 0\n"),
                ("five", "return 5\n"),
                ("fail", "return fail\n"),
                ("fallthrough", ""),
            ] {
                std::fs::write(
                    dir.join(format!("{name}.mcfunction")),
                    format!("{body}{tail}"),
                )
                .unwrap();
            }
            std::fs::write(
                dir.join("admit.mcfunction"),
                "scoreboard players add #pack h155 1\nreturn 1\n",
            )
            .unwrap();
            game.reload_datapacks(false, &game.level.enabled_features.clone())
                .unwrap();
            game.build_registries();
            game.set_allow_commands(true);
            for name in ["zero", "five", "fail", "fallthrough", "admit"] {
                assert!(
                    game.fns
                        .store
                        .functions
                        .contains_key(&format!("h155:{name}"))
                );
                assert!(
                    game.ui
                        .registries
                        .functions
                        .contains(&format!("h155:{name}"))
                );
            }
            assert!(game.run_command("forceload add 0 0 15 15"));
            assert!(game.world.loaded(4, 4));
            assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
            for (n, x) in [(1, 4.5), (2, 8.5)] {
                assert!(game.run_command(&format!("summon pig {x} 200 4.5 {{UUID:[I;155,1,0,{n}],Tags:[\"h155u\"],NoAI:1b,NoGravity:1b,Silent:1b,PersistenceRequired:1b,Health:10f}}")));
                assert!(game.run_command(&format!("execute if entity @e[type=pig,nbt={{UUID:[I;155,1,0,{n}],Health:10f,NoAI:1b,NoGravity:1b,Pos:[{x}d,200d,4.5d]}}]")));
            }
            assert!(game.run_command("scoreboard objectives add h155 dummy"));
            assert!(game.run_command("scoreboard objectives add h155_id dummy"));
            assert!(game.run_command("scoreboard players set #ten h155 10"));
            assert!(game.run_command("scoreboard players set @s h155_id 3"));
            let actor = |n| format!("@e[nbt={{UUID:[I;155,1,0,{n}]}},limit=1]");
            for n in [1, 2] {
                assert!(
                    game.run_command(&format!("scoreboard players set {} h155_id {n}", actor(n)))
                );
            }
            assert!(game.run_command("scoreboard players set #pack h155 0"));
            assert!(game.run_command("function h155:admit"));
            assert_eq!(game.score.board.score("#pack", "h155").unwrap().value, 1);
            let clock = game.world.game_time;
            let chunks = game.world.chunks.len();
            let mut mismatches = Vec::new();
            for (name, value, success) in [
                ("zero", Some(0), true),
                ("five", Some(5), true),
                ("fail", Some(0), false),
                ("fallthrough", None, false),
            ] {
                for route in ["direct", "one", "two", "nonfork"] {
                    for holder in [
                        "#calls".to_owned(),
                        "#trace".to_owned(),
                        "@s".to_owned(),
                        actor(1),
                        actor(2),
                    ] {
                        assert!(
                            game.run_command(&format!("scoreboard players set {holder} h155 0"))
                        );
                    }
                    assert!(game.run_command("scoreboard players set #r h155 91"));
                    assert!(game.run_command("scoreboard players set #s h155 17"));
                    let middle = match route {
                        "one" => "as @e[type=pig,tag=h155u,sort=nearest,limit=1] ",
                        "two" => "as @e[type=pig,tag=h155u,sort=nearest,limit=2] ",
                        "nonfork" => "positioned 4.5 202 4.5 ",
                        _ => "",
                    };
                    game.chat_capture = Some(Vec::new());
                    game.cmds.results = Some(Vec::new());
                    let accepted = game.run_command(&format!("execute store result score #r h155 store success score #s h155 {middle}run function h155:{name}"));
                    let messages = game.chat_capture.take().unwrap();
                    let callbacks = game.cmds.results.take().unwrap();
                    assert!(accepted, "actual registered function command");
                    let count = if route == "two" { 2 } else { 1 };
                    assert_eq!(
                        game.score.board.score("#calls", "h155").unwrap().value,
                        count
                    );
                    assert_eq!(
                        game.score.board.score("#trace", "h155").unwrap().value,
                        match route {
                            "two" => 12,
                            "one" => 1,
                            _ => 3,
                        }
                    );
                    assert_eq!(
                        callbacks,
                        value.map_or_else(Vec::new, |v| vec![(success, v); count as usize])
                    );
                    assert_eq!(
                        game.score.board.score("#r", "h155").unwrap().value,
                        value.unwrap_or(91)
                    );
                    assert_eq!(
                        game.score.board.score("#s", "h155").unwrap().value,
                        if value.is_some() {
                            i32::from(success)
                        } else {
                            17
                        }
                    );
                    let keys: Vec<_> = messages
                        .iter()
                        .map(|m| m.translation_key().unwrap_or("literal").to_owned())
                        .collect();
                    let mut expected =
                        vec!["commands.function.scheduled.single".to_owned(); count as usize];
                    if value.is_some() {
                        expected
                            .extend(vec!["commands.function.result".to_owned(); count as usize]);
                    }
                    if keys != expected {
                        mismatches.push((name, route, keys, expected));
                    }
                }
            }
            assert!(game.run_command("scoreboard players set #plain h155 0"));
            game.cmds.results = Some(Vec::new());
            assert!(game.run_command("execute as @e[type=pig,tag=h155u,sort=nearest,limit=2] run scoreboard players add #plain h155 1"));
            assert_eq!(
                game.cmds.results.take().unwrap(),
                vec![(true, 1), (true, 2)]
            );
            assert_eq!(game.score.board.score("#plain", "h155").unwrap().value, 2);
            assert_eq!(game.world.game_time, clock);
            assert_eq!(game.world.chunks.len(), chunks);
            assert!(
                mismatches.is_empty(),
                "actual fork function feedback order mismatches: {mismatches:?}"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn function_frames_restore_outer_frame() {
        use horizon_client::datapack::FunctionLine;

        let mut ran = false;
        with_game(|game| {
            ran = true;
            let inner = Function {
                id: "test:inner".into(),
                lines: vec![FunctionLine::Command("return 1".into())],
                parameters: vec![],
            };
            game.exec.functions.push("test:outer".into());
            let source = game.server_source();
            game.run_function(&inner, None, source).unwrap();
            assert_eq!(game.exec.functions, ["test:outer"]);
            game.exec.functions.clear();
            game.run_function(&inner, None, source).unwrap();
            assert!(game.exec.functions.is_empty());
        });
        assert!(ran, "the prepared-resource fixture must run this case");
    }

    #[test]
    #[ignore = "daily"]
    fn refused_item_key_reload_keeps_previous_world_generation() {
        use mod_api::{Hooks, ModEntry, Registrar, RegistrationContext};

        struct MissingItem;
        #[mod_api::__subscriptions]
        impl Hooks for MissingItem {
            fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
                registrar.block_key("minecraft:stone");
                registrar.item_key("reload_test:missing");
            }
        }

        crate::game::native_entity_refs::tests::with_game(|game| {
            let root =
                std::env::temp_dir().join(format!("reload-atomicity-{}", std::process::id()));
            let pack = root.join("datapacks/candidate");
            let tags = pack.join("data/reload_test/tags/block");
            std::fs::create_dir_all(&tags).unwrap();
            std::fs::write(pack.join("pack.mcmeta"), serde_json::to_vec(&serde_json::json!({
                "pack": {"description": "atomic reload", "min_format": horizon_core::version::DATA_PACK_FORMAT, "max_format": horizon_core::version::DATA_PACK_FORMAT}
            })).unwrap()).unwrap();
            std::fs::write(
                tags.join("candidate.json"),
                br#"{"values":["minecraft:stone"]}"#,
            )
            .unwrap();
            game.world_root = root.clone();
            game.set_allow_commands(true);
            // Establish the live pack generation before injecting a refused candidate.
            // Mod declarations are load-bound; replacing them cannot be used to test
            // a subsequent successful reload of the same live worker registry.
            game.reload_datapacks(true, &[]).unwrap();
            assert!(game.items().block_tags["reload_test:candidate"].contains("minecraft:stone"));
            assert!(game.run_command("datapack disable \"file/candidate\""));
            assert!(game.run_command("datapack enable \"file/candidate\""));
            let live_stone = mod_platform::__private::part_tests::block_key("minecraft:stone");
            assert_eq!(
                super::super::native_world_read::block_in_tag(live_stone, "reload_test:candidate"),
                Some(true)
            );
            crate::game::api_values::install_parts(&[ModEntry::new(
                "reload_test",
                Box::new(MissingItem),
            )])
            .unwrap();
            // Resolve candidate metadata without rebinding the live worker registry.
            let (registry, _) =
                horizon_world::level::data::load_registry_with_flags(&game.options.resources)
                    .unwrap();
            crate::game::api_values::resolve_block_definitions(&registry).unwrap();
            let stone = mod_platform::__private::part_tests::block_key("minecraft:stone");
            let old_tag =
                super::super::native_world_read::block_in_tag(stone, "reload_test:candidate");
            let old_context = game.loop_context.clone();
            let old_root = game.options.resources.clone();
            let old_data = game.pack.data_source.clone();
            let old_tables = game.world_tables.as_ref().map(|tables| tables as *const _);
            let old_generation = game.damage_tag_generation;
            let old_enabled = game.fns.enabled.clone();
            let error = game.reload_datapacks(true, &[]).err().unwrap();
            assert!(error.to_string().contains("reload_test:missing"));
            assert_eq!(game.options.resources, old_root);
            assert!(game.pack.data_source.same_generation(&old_data));
            assert!(Arc::ptr_eq(&game.loop_context, &old_context));
            assert_eq!(
                old_tables,
                game.world_tables.as_ref().map(|tables| tables as *const _)
            );
            assert_eq!(game.damage_tag_generation, old_generation);
            assert_eq!(game.fns.enabled, old_enabled);
            assert_eq!(
                super::super::native_world_read::block_in_tag(stone, "reload_test:candidate"),
                old_tag
            );
            let settings = game.level.data_packs.clone();
            let enabled = game.fns.enabled.clone();
            let context = game.loop_context.clone();
            let generation = game.damage_tag_generation;
            assert!(!game.run_command("datapack disable \"file/candidate\""));
            assert_eq!(game.fns.enabled, enabled);
            assert_eq!(game.level.data_packs, settings);
            assert!(Arc::ptr_eq(&game.loop_context, &context));
            assert_eq!(game.damage_tag_generation, generation);
            assert!(game.items().block_tags["reload_test:candidate"].contains("minecraft:stone"));
            let _ = std::fs::remove_dir_all(root);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn pack_changes_publish_the_new_zip_generation_for_template_reads() {
        use std::{io::Write, path::PathBuf};
        use {
            horizon_core::{nbt, nbt::Limits},
            horizon_world::compression::Compression,
        };
        let root = std::env::temp_dir().join(format!(
            "template-pack-change-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("datapacks")).unwrap();
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let scratch = Scratch(root);
        let archive = scratch.0.join("datapacks/templates.zip");
        let template = |marker: &str| {
            let named = nbt::NamedTag {
                name: "".into(),
                tag: Tag::compound([("marker", Tag::String(marker.into()))]),
            };
            Compression::Gzip
                .encode(&nbt::write_named(&named, Limits::templates()).unwrap())
                .unwrap()
        };
        let publish = |marker: &str| {
            let bytes = template(marker);
            let next = archive.with_extension("next");
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&next).unwrap());
            zip.start_file("pack.mcmeta", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(br#"{"pack":{"description":"Template test"}}"#)
                .unwrap();
            zip.start_file(
                "data/generation_test/structure/probe.nbt",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(&bytes).unwrap();
            zip.finish().unwrap();
            std::fs::rename(next, &archive).unwrap();
        };
        publish("old");
        let mut ran = false;
        crate::game::native_entity_refs::tests::with_game(|game| {
            ran = true;
            game.world_root = scratch.0.clone();
            game.set_allow_commands(true);
            game.reload_datapacks(false, &[]).unwrap();
            let marker = |game: &mut Game<'_>| {
                game.template_entry("generation_test:probe")
                    .and_then(|entry| entry.tag.get("marker").cloned())
            };
            assert_eq!(marker(game), Some(Tag::String("old".into())));
            publish("new");
            assert!(game.run_command("datapack disable \"file/templates.zip\""));
            assert_eq!(marker(game), None);
            assert!(game.run_command("datapack enable \"file/templates.zip\""));
            assert_eq!(marker(game), Some(Tag::String("new".into())));

            let builtin = "minecraft:village/plains/houses/plains_small_house_7";
            assert!(game.template_entry(builtin).is_some());
            let upper = scratch.0.join("datapacks/upper");
            std::fs::create_dir_all(&upper).unwrap();
            std::fs::write(
                upper.join("pack.mcmeta"),
                r#"{"pack":{"description":"Hide lower templates"},
                    "filter":{"block":[{"path":"^structure/.*[.]nbt$"}]}}"#,
            )
            .unwrap();
            assert!(game.run_command("reload"));
            assert_eq!(marker(game), None);
            assert!(game.template_entry(builtin).is_none());
            let own = upper.join("data/generation_test/structure");
            std::fs::create_dir_all(&own).unwrap();
            std::fs::write(own.join("probe.nbt"), template("own")).unwrap();
            assert!(game.run_command("reload"));
            assert_eq!(marker(game), Some(Tag::String("own".into())));
            assert!(game.run_command("datapack disable \"file/upper\""));
            assert_eq!(marker(game), Some(Tag::String("new".into())));
            assert!(game.template_entry(builtin).is_some());
            assert!(game.run_command("datapack enable \"file/upper\" before vanilla"));
            assert_eq!(marker(game), Some(Tag::String("new".into())));
            assert!(game.template_entry(builtin).is_some());
            assert!(
                !scratch
                    .0
                    .join("data/generation_test/structure/probe.nbt")
                    .exists()
            );
        });
        assert!(ran, "the prepared-resource fixture must run this case");
    }

    #[test]
    #[ignore = "daily"]
    fn world_open_loads_functions_before_first_tick() {
        use crate::game::world_loading::WorldRequest;

        let root = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!("world-open-datapacks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let pack = root.join("datapacks/test");
        for path in [
            "data/test/function",
            "data/minecraft/tags/function",
            "data/test/tags/item",
            "data/test/tags/worldgen/biome",
            "data/test/recipe",
        ] {
            std::fs::create_dir_all(pack.join(path)).unwrap();
        }
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"Function fixture"}}"#,
        )
        .unwrap();
        let function = pack.join("data/test/function/start.mcfunction");
        std::fs::write(
            &function,
            "scoreboard objectives add loaded dummy\nscoreboard players add times loaded 1\n",
        )
        .unwrap();
        std::fs::write(
            pack.join("data/minecraft/tags/function/load.json"),
            r#"{"values":["test:start"]}"#,
        )
        .unwrap();
        std::fs::write(
            pack.join("data/test/tags/item/sample.json"),
            r#"{"values":["minecraft:stone"]}"#,
        )
        .unwrap();
        std::fs::write(pack.join("data/test/recipe/sample.json"), r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:stone"],"result":{"id":"minecraft:diamond","count":1}}"#).unwrap();
        std::fs::write(
            pack.join("data/test/tags/worldgen/biome/feature_marker.json"),
            r#"{"values":[]}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("datapacks.json"),
            r#"{"enabled":["file/test"],"disabled":[]}"#,
        )
        .unwrap();
        with_game(|game| {
            let mut request = WorldRequest::new(
                "test",
                Some("test"),
                Some(1),
                true,
                None,
                std::sync::Arc::new(horizon_client::gamerules::RuleRegistry::vanilla()),
            )
            .unwrap();
            request.save_root = root.clone();
            game.load_world(request).unwrap();
            assert!(game.fns.store.functions.contains_key("test:start"));
            assert_eq!(
                game.fns.store.tag_functions("minecraft:load"),
                ["test:start"]
            );
            assert!(game.items().item_tags["test:sample"].contains("minecraft:stone"));
            assert!(game.stations().recipe_index.contains("test:sample"));
            assert!(
                game.ui
                    .registries
                    .recipes
                    .contains(&"test:sample".to_owned())
            );
            // Changes on disk must not make the first tick reload any table.
            std::fs::write(&function, "scoreboard objectives add changed dummy\n").unwrap();
            std::fs::write(
                pack.join("data/test/tags/item/sample.json"),
                r#"{"values":["minecraft:diamond"]}"#,
            )
            .unwrap();
            std::fs::remove_file(pack.join("data/test/recipe/sample.json")).unwrap();
            game.tick_functions();
            assert!(game.score.board.objective("loaded").is_some());
            assert!(game.score.board.objective("changed").is_none());
            game.tick_functions();
            assert_eq!(game.score.board.score("times", "loaded").unwrap().value, 1);
            assert!(game.items().item_tags["test:sample"].contains("minecraft:stone"));
            assert!(game.stations().recipe_index.contains("test:sample"));

            // Changing packs must not reload an old timer from disk.
            game.fns.schedule.schedule("test:start", 1000);
            game.save_schedule();
            game.fns.schedule.clear();
            assert!(game.run_command("datapack disable \"file/test\""));
            assert!(game.fns.schedule.is_empty());
            assert!(game.run_command("datapack enable \"file/test\""));
            assert!(game.fns.schedule.is_empty());

            // World-open selection and completions must both use the incoming
            // level's flags, even while `self.level` is still the old level.
            game.ui.registries.by_registry.clear();
            game.level.enabled_features = Default::default();
            std::fs::write(
                pack.join("pack.mcmeta"),
                r#"{"pack":{"description":"Feature fixture"},"features":{"enabled":["test:feature"]}}"#,
            )
            .unwrap();
            std::fs::write(
                pack.join("data/test/recipe/reloaded.json"),
                r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:dirt"],"result":{"id":"minecraft:emerald","count":1}}"#,
            )
            .unwrap();
            let stack = game
                .reload_datapacks(false, &["test:feature".into()])
                .unwrap();
            assert!(
                game.ui.registries.by_registry["minecraft:worldgen/biome"]
                    .tags
                    .contains(&"test:feature_marker".to_owned())
            );
            assert!(
                !game
                    .ui
                    .registries
                    .recipes
                    .contains(&"test:sample".to_owned())
            );
            assert!(
                game.ui
                    .registries
                    .recipes
                    .contains(&"test:reloaded".to_owned())
            );
            (game.world_tables, game.health_resources, _) = game
                .stage_world_tables(&stack, false, &game.options.resources.clone())
                .unwrap();
            assert!(game.items().item_tags["test:sample"].contains("minecraft:diamond"));
        });
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn function_pack_rejects_invalid_ordinary_lines_before_execution() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();
        game.set_allow_commands(true);
        let dir =
            std::env::temp_dir().join(format!("horizon-function-admission-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pack = dir.join("datapacks/admission");
        let functions = pack.join("data/h144/function");
        let predicates = pack.join("data/h144/predicate");
        std::fs::create_dir_all(&functions).unwrap();
        std::fs::create_dir_all(&predicates).unwrap();
        std::fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":"Function admission","pack_format":121,"min_format":[121,0],"max_format":[121,0]}}"#).unwrap();
        std::fs::write(
            predicates.join("ready.json"),
            r#"{"type":"minecraft:all_of","terms":[]}"#,
        )
        .unwrap();
        for (name, text) in [
            (
                "good",
                "execute if predicate h144:ready run scoreboard players add good h144 1\n",
            ),
            (
                "bad",
                "scoreboard players set bad h144 1\nh144_unknown_command\nscoreboard players set bad h144 2\n",
            ),
            (
                "forbidden",
                "scoreboard players set forbidden h144 1\ntick freeze\nscoreboard players set forbidden h144 2\n",
            ),
            (
                "macro",
                "$h144_unknown_$(name)\nscoreboard players set macro h144 1\n",
            ),
            ("macro_bad", "$say $(name)\nh144_unknown_command\n"),
            (
                "sequence",
                "scoreboard players \\\nset sequence h144 17\nreturn 5\n",
            ),
            ("slash", "/say invalid\n"),
        ] {
            std::fs::write(functions.join(format!("{name}.mcfunction")), text).unwrap();
        }
        game.world_root = dir.clone();
        let run = |game: &mut Game<'_>, line: &str| {
            game.exec = ExecState::default();
            let source = game.player_source();
            game.execute_line(line, source)
        };
        run(&mut game, "scoreboard objectives add h144 dummy").unwrap();
        for name in ["good", "bad", "forbidden", "macro", "sequence"] {
            run(
                &mut game,
                &format!("scoreboard players set {name} h144 -99"),
            )
            .unwrap();
        }
        let clock = game.world.game_time;
        // This is the actual pack loader. Admission must not run any line.
        game.reload_datapacks(false, &game.level.enabled_features.clone())
            .unwrap();
        for name in ["good", "bad", "forbidden", "macro", "sequence"] {
            assert_eq!(game.score.board.score(name, "h144").unwrap().value, -99);
        }
        // Intended old failure: the invalid file previously ran both valid lines.
        assert!(run(&mut game, "function h144:bad").is_err());
        assert_eq!(game.score.board.score("bad", "h144").unwrap().value, -99);
        for name in ["bad", "forbidden", "macro_bad", "slash"] {
            assert!(
                !game
                    .fns
                    .store
                    .functions
                    .contains_key(&format!("h144:{name}"))
            );
            assert!(
                !game
                    .ui
                    .registries
                    .functions
                    .contains(&format!("h144:{name}"))
            );
            assert!(
                game.fns
                    .store
                    .errors
                    .iter()
                    .any(|(id, _)| id == &format!("h144:{name}"))
            );
        }
        assert!(run(&mut game, "function h144:forbidden").is_err());
        assert!(game.fns.store.functions.contains_key("h144:macro"));
        assert!(game.fns.store.functions["h144:macro"].is_macro());
        run(&mut game, "function h144:good").unwrap();
        assert_eq!(game.score.board.score("good", "h144").unwrap().value, -98);
        run(&mut game, "function h144:sequence").unwrap();
        assert_eq!(
            game.score.board.score("sequence", "h144").unwrap().value,
            17
        );
        assert_eq!(game.ui.registries.permission, 4);
        // A fresh same-pack predicate must be in the compilation snapshot on reload.
        std::fs::write(
            predicates.join("reloaded.json"),
            r#"{"type":"minecraft:all_of","terms":[]}"#,
        )
        .unwrap();
        std::fs::write(
            functions.join("good.mcfunction"),
            "execute if predicate h144:reloaded run scoreboard players add good h144 1\n",
        )
        .unwrap();
        game.reload_datapacks(true, &game.level.enabled_features.clone())
            .unwrap();
        assert!(game.fns.store.functions.contains_key("h144:good"));
        assert!(!game.fns.store.functions.contains_key("h144:forbidden"));
        assert!(
            !game
                .ui
                .registries
                .functions
                .contains(&"h144:forbidden".into())
        );
        assert_eq!(game.score.board.score("good", "h144").unwrap().value, -98);
        run(&mut game, "function h144:good").unwrap();
        assert_eq!(game.score.board.score("good", "h144").unwrap().value, -97);
        assert_eq!(
            game.score.board.score("forbidden", "h144").unwrap().value,
            -99
        );
        assert_eq!(game.world.game_time, clock);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// `StringTemplate.fromString` fails a `$` line with no variable, so the
    /// file is not registered, and `MacroFunction.MacroEntry.instantiate`
    /// parses a substituted line, throwing `commands.function.error.parse`
    /// before any of the call's lines run.
    #[test]
    #[ignore = "daily"]
    fn macro_lines_need_a_variable_and_parse_after_substitution() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();
        game.set_allow_commands(true);
        let dir = std::env::temp_dir().join(format!("horizon-macro-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let functions = dir.join("datapacks/macros/data/h166/function");
        std::fs::create_dir_all(&functions).unwrap();
        let format = horizon_core::version::DATA_PACK_FORMAT;
        std::fs::write(
            dir.join("datapacks/macros/pack.mcmeta"),
            serde_json::json!({"pack":{"description":"Macro lines","pack_format":format.0,"min_format":[format.0,format.1],"max_format":[format.0,format.1]}}).to_string(),
        )
        .unwrap();
        for (name, text) in [
            // No `$(…)`: not a macro at all, so the file does not load.
            ("novar", "$say hello\nscoreboard players add #ran h166 1\n"),
            // Substitutes to a line with a trailing argument; the plain lines
            // around it show that none of the call's lines ran.
            (
                "bad",
                "scoreboard players add #ran h166 1\n$scoreboard players set #seen h166 $(v) bogus\nscoreboard players add #ran h166 1\n",
            ),
            (
                "good",
                "$scoreboard players set #seen h166 $(v)\nscoreboard players add #ran h166 1\n",
            ),
        ] {
            std::fs::write(functions.join(format!("{name}.mcfunction")), text).unwrap();
        }
        game.world_root = dir.clone();
        let run = |game: &mut Game<'_>, line: &str| {
            game.exec = ExecState::default();
            let source = game.player_source();
            game.execute_line(line, source)
        };
        run(&mut game, "scoreboard objectives add h166 dummy").unwrap();
        run(&mut game, "scoreboard players set #ran h166 -99").unwrap();
        game.reload_datapacks(false, &game.level.enabled_features.clone())
            .unwrap();
        assert!(!game.fns.store.functions.contains_key("h166:novar"));
        assert!(
            game.fns
                .store
                .errors
                .iter()
                .any(|(id, e)| id == "h166:novar" && e.contains("No variables in macro"))
        );
        let error = run(&mut game, "function h166:novar").unwrap_err();
        assert_eq!(error.key, "arguments.function.unknown");
        let error = game.check_predicate("h166missing").unwrap_err();
        assert_eq!(error.key, "argument.resource_or_id.no_such_element");
        let text = error.message.plain();
        assert!(text.contains("minecraft:h166missing"), "{text}");
        assert!(text.contains("minecraft:predicate"), "{text}");
        // A substituted line that does not parse fails the call, so no line of
        // it runs, and the reason names the line `MacroEntry.instantiate` got.
        let error = run(&mut game, "function h166:bad {v:1}").unwrap_err();
        assert_eq!(error.key, "commands.function.instantiationFailure");
        let reason = error.message.plain();
        assert!(
            reason.contains("scoreboard players set #seen h166 1 bogus"),
            "{reason}"
        );
        assert_eq!(game.score.board.score("#ran", "h166").unwrap().value, -99);
        assert!(game.score.board.score("#seen", "h166").is_none());
        // A valid substitution still runs every line.
        run(&mut game, "function h166:good {v:7}").unwrap();
        assert_eq!(game.score.board.score("#ran", "h166").unwrap().value, -98);
        assert_eq!(game.score.board.score("#seen", "h166").unwrap().value, 7);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn unless_function_keeps_a_fallthrough_after_running_it_once() {
        use horizon_client::datapack::FunctionLine;
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();
        game.set_allow_commands(true);
        game.fns.loaded = true;
        let run = |game: &mut Game<'_>, line: &str| {
            game.exec = ExecState::default();
            let source = game.player_source();
            game.execute_line(line, source).unwrap();
        };
        run(&mut game, "scoreboard objectives add h154 dummy");
        let clock = game.world.game_time;
        for (name, tail) in [
            ("counter", None),
            ("zero", Some("return 0")),
            ("five", Some("return 5")),
            ("fail", Some("return fail")),
        ] {
            let id = format!("h154:{name}");
            let mut lines = vec![FunctionLine::Command(
                "scoreboard players add #calls h154 1".into(),
            )];
            if let Some(tail) = tail {
                lines.push(FunctionLine::Command(tail.into()));
            }
            game.fns.store.functions.insert(
                id.clone(),
                Function {
                    id,
                    lines,
                    parameters: Vec::new(),
                },
            );
        }
        // Explicit returns establish both signs before the old fallthrough
        // failure. The commands run through the actual function/execute route.
        for name in ["zero", "five", "fail", "counter"] {
            for sign in ["if", "unless"] {
                run(&mut game, "scoreboard players set #calls h154 0");
                run(&mut game, "scoreboard players set #out h154 99");
                run(
                    &mut game,
                    &format!(
                        "execute {sign} function h154:{name} run scoreboard players set #out h154 7"
                    ),
                );
                assert_eq!(game.score.board.score("#calls", "h154").unwrap().value, 1);
                let keep = (name == "five") == (sign == "if");
                assert_eq!(
                    game.score.board.score("#out", "h154").unwrap().value,
                    if keep { 7 } else { 99 },
                    "{sign} {name}"
                );
            }
        }
        assert_eq!(game.world.game_time, clock);
    }

    /// `MinecraftServer.configurePackRepository` starts from the world's level.dat
    /// `DataPacks`, and `/datapack` (`reloadResources`' `setDataConfiguration`) puts its
    /// change, the built-in pack's included, back into the level data the next save writes.
    #[test]
    #[ignore = "daily"]
    fn the_pack_selection_is_level_dats() {
        use horizon_client::save::{Level, data_pack_selection};
        let root_dir = tempfile::tempdir().unwrap();
        let root = root_dir.path().to_owned();
        let format = horizon_core::version::DATA_PACK_FORMAT;
        for name in ["a", "b"] {
            let pack = root.join("datapacks").join(name);
            std::fs::create_dir_all(&pack).unwrap();
            let meta = serde_json::json!({"pack": {
                "description": "fixture",
                "min_format": [format.0, format.1], "max_format": [format.0, format.1]
            }});
            std::fs::write(pack.join("pack.mcmeta"), meta.to_string()).unwrap();
        }
        let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        // As vanilla leaves it after `/datapack disable "file/b"`.
        Level {
            data_packs: Some((ids(&["vanilla", "file/a"]), ids(&["file/b"]))),
            ..Level::default()
        }
        .write(&root)
        .unwrap();
        with_game(|game| {
            game.world_root = root.clone();
            game.level = Level::read(&root).unwrap();
            game.set_allow_commands(true);
            game.reload_datapacks(false, &[]).unwrap();
            assert_eq!(game.fns.enabled, ids(&["file/a"]), "file/b stays off");
            assert!(!game.cmds.vanilla_disabled);
            assert!(game.run_command("datapack disable \"file/a\""));
            assert!(game.run_command("datapack enable \"file/b\""));
            assert!(game.run_command("datapack disable vanilla"));
            // `getSelectedPacks(repo, true)`: every other available pack is disabled, the
            // feature packs the world leaves off among them.
            let selection = (
                ids(&["file/b"]),
                ids(&[
                    "file/a",
                    "minecart_improvements",
                    "redstone_experiments",
                    "trade_rebalance",
                    "vanilla",
                ]),
            );
            assert_eq!(game.level.data_packs, Some(selection.clone()));
            game.level.write(&root).unwrap();
            assert_eq!(data_pack_selection(&root), Some(selection));
            // The next open: the built-in pack stays off.
            game.cmds.vanilla_disabled = false;
            game.level = Level::read(&root).unwrap();
            game.reload_datapacks(false, &[]).unwrap();
            assert!(game.cmds.vanilla_disabled);
            assert_eq!(game.fns.enabled, ids(&["file/b"]));
        });
    }

    /// Two packs override the same recipe: the later one in the selected
    /// order wins, not the later one alphabetically.
    #[test]
    fn content_overlay_follows_enabled_order() {
        for order in [["file/a", "file/b"], ["file/b", "file/a"]] {
            let dir = std::env::temp_dir().join(format!(
                "horizon-overlay-{}-{}",
                std::process::id(),
                order[0].replace('/', "_")
            ));
            let _ = std::fs::remove_dir_all(&dir);
            for name in ["a", "b"] {
                let pack = dir.join("datapacks").join(name);
                std::fs::create_dir_all(pack.join("data/x/recipe")).unwrap();
                std::fs::write(
                    pack.join("pack.mcmeta"),
                    r#"{"pack":{"description":"fixture"}}"#,
                )
                .unwrap();
                std::fs::write(pack.join("data/x/recipe/r.json"), name).unwrap();
            }
            let json = serde_json::json!({"enabled": order, "disabled": []});
            std::fs::write(dir.join("datapacks.json"), json.to_string()).unwrap();
            let stack = pack_stack(
                &dir,
                std::path::Path::new(""),
                &Default::default(),
                &Default::default(),
                true,
                &[],
                &[],
            );
            let files = content_overlay(&stack);
            let (_, versions) = files.iter().find(|(id, _)| id == "recipe/x:r").unwrap();
            let last = versions.last().unwrap();
            assert_eq!(
                last.as_slice(),
                order[1].trim_start_matches("file/").as_bytes()
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// What a native mod contributes (`native_data_pack_files`) joins the load
    /// the tables are built from, a world's first open and `/reload` alike
    /// (`Game::stage_world_tables` is both), and sits below the world's own
    /// packs. Each load asks again, so it is the current contribution that
    /// counts.
    #[test]
    fn contributed_files_join_the_load_below_the_worlds_packs() {
        let dir = std::env::temp_dir().join(format!("horizon-contributed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pack = dir.join("datapacks").join("pack");
        std::fs::create_dir_all(pack.join("data/pkg/tags/item")).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"fixture"}}"#,
        )
        .unwrap();
        std::fs::write(
            pack.join("data/pkg/tags/item/both.json"),
            r#"{"replace": true, "values": ["pkg:from_pack"]}"#,
        )
        .unwrap();
        let settings = serde_json::json!({"enabled": ["file/pack"], "disabled": []});
        std::fs::write(dir.join("datapacks.json"), settings.to_string()).unwrap();
        let tag = |entry: &str| format!(r#"{{"values": ["{entry}"]}}"#).into_bytes();
        std::fs::create_dir_all(pack.join("data/pkg/recipe")).unwrap();
        std::fs::write(
            pack.join("data/pkg/recipe/shared.json"),
            br#"{"result":"world"}"#,
        )
        .unwrap();
        let passive = horizon_assets::resource_source::ResourceSource::indexed(
            ["shared", "native_only"]
                .map(|name| {
                    (
                        format!("data/pkg/recipe/{name}.json"),
                        horizon_assets::resource_source::Resource::bytes(
                            br#"{"result":"passive"}"#.to_vec(),
                        ),
                    )
                })
                .into_iter()
                .collect(),
        );
        let stack = pack_stack(
            &dir,
            std::path::Path::new(""),
            &Default::default(),
            &passive,
            true,
            &[],
            &[],
        );
        let files = overlay_files(
            &stack,
            vec![
                ("tags/pkg:item/both".to_owned(), tag("pkg:from_mod")),
                ("tags/pkg:item/mod_only".to_owned(), tag("pkg:only_mod")),
                (
                    "recipe/pkg:shared".into(),
                    br#"{"result":"native"}"#.to_vec(),
                ),
                (
                    "recipe/pkg:native_only".into(),
                    br#"{"result":"native"}"#.to_vec(),
                ),
            ],
        );
        let recipe_result = |id: &str| {
            let (_, versions) = files.iter().find(|(key, _)| key == id).unwrap();
            serde_json::from_slice::<serde_json::Value>(versions.last().unwrap()).unwrap()["result"]
                .clone()
        };
        assert_eq!(recipe_result("recipe/pkg:shared"), "world");
        assert_eq!(recipe_result("recipe/pkg:native_only"), "native");
        // The pack's file is the path's last (`PackOverlay::top`), and its
        // `replace` drops what the mod put below it.
        let (_, versions) = files
            .iter()
            .find(|(id, _)| id == "tags/pkg:item/both")
            .unwrap();
        assert!(horizon_world::loot::PackOverlay::top(versions).starts_with(b"{\"replace\""));
        let overlay = horizon_world::loot::PackOverlay::new(&files);
        let tags = horizon_items::items::load_tags(&dir, "item", &overlay).unwrap();
        assert!(tags["pkg:both"].contains("pkg:from_pack"));
        assert!(!tags["pkg:both"].contains("pkg:from_mod"));
        // A path only the mod has reaches the tables too.
        assert_eq!(
            tags["pkg:mod_only"].iter().collect::<Vec<_>>(),
            ["pkg:only_mod"]
        );
        // The next load asks again: the new contribution, not the first's.
        let files = overlay_files(
            &stack,
            vec![("tags/pkg:item/mod_only".to_owned(), tag("pkg:second_load"))],
        );
        let overlay = horizon_world::loot::PackOverlay::new(&files);
        let tags = horizon_items::items::load_tags(&dir, "item", &overlay).unwrap();
        assert_eq!(
            tags["pkg:mod_only"].iter().collect::<Vec<_>>(),
            ["pkg:second_load"]
        );
        // A file that isn't JSON is skipped alone, not the whole load.
        let files = overlay_files(
            &stack,
            vec![
                ("tags/pkg:item/mod_only".to_owned(), b"{not json".to_vec()),
                ("tags/pkg:item/good".to_owned(), tag("pkg:good")),
            ],
        );
        let overlay = horizon_world::loot::PackOverlay::new(&files);
        let tags = horizon_items::items::load_tags(&dir, "item", &overlay).unwrap();
        assert!(!tags.contains_key("pkg:mod_only"));
        assert!(tags["pkg:good"].contains("pkg:good"));
        // With nothing contributed the overlay is the packs' own.
        assert_eq!(overlay_files(&stack, Vec::new()), content_overlay(&stack));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod entity_score_tests {
    use super::*;
    use crate::game::commands::Target;

    #[test]
    #[ignore = "daily"]
    fn named_scores_follow_the_registered_target_holder_and_mutations() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();

        game.set_allow_commands(true);
        game.ensure_datapacks();
        game.fns.store.predicates.insert(
            "h270:min2".into(),
            serde_json::json!({
                "type": "minecraft:entity_scores", "entity": "this", "scores": {"pts": {"min": 2}}
            }),
        );
        assert!(game.run_command("scoreboard objectives add pts dummy"));
        let mut actors = Vec::new();
        for (index, score) in [Some(0), Some(2), None].into_iter().enumerate() {
            let uuid = [270, 1, 0, index as i32 + 1];
            let tag = Tag::compound([
                ("id", Tag::String("minecraft:pig".into())),
                ("UUID", Tag::IntArray(uuid.to_vec())),
                (
                    "Pos",
                    Tag::List(vec![
                        Tag::Double((3.5 + index as f64).to_bits()),
                        Tag::Double(200.0_f64.to_bits()),
                        Tag::Double(4.5_f64.to_bits()),
                    ]),
                ),
                ("Health", Tag::Float(10.0_f32.to_bits())),
                ("NoAI", Tag::Byte(1)),
                ("NoGravity", Tag::Byte(1)),
            ]);
            let id = game.load_mob(tag, None).unwrap();
            assert_eq!(game.persist.uuids.get(&id), Some(&uuid));
            let holder = game.holder_name(Target::Mob(id)).unwrap();
            assert_eq!(holder, horizon_client::save::uuid_text(uuid));
            if let Some(score) = score {
                assert!(game.run_command(&format!("scoreboard players set {holder} pts {score}")));
            }
            assert_eq!(
                game.score.board.score(&holder, "pts").map(|s| s.value),
                score
            );
            actors.push((id, holder));
        }
        let time = game.world.game_time;
        let matches = |game: &mut Game<'_>, id| {
            let mut source = game.player_source();
            source.entity = Some(Target::Mob(id));
            source.pos = game.target_position(Target::Mob(id)).unwrap();
            game.command_source = Some(source);
            let result = game.check_predicate("h270:min2").unwrap();
            game.command_source = None;
            result
        };
        assert!(!matches(&mut game, actors[0].0));
        assert!(matches(&mut game, actors[1].0));
        assert!(!matches(&mut game, actors[2].0));
        for (index, score, expected) in [(0, 3, true), (1, 1, false)] {
            let (id, holder) = &actors[index];
            assert!(game.run_command(&format!("scoreboard players set {holder} pts {score}")));
            assert_eq!(
                game.score.board.score(holder, "pts").map(|s| s.value),
                Some(score)
            );
            assert_eq!(matches(&mut game, *id), expected);
        }
        assert!(!matches(&mut game, actors[2].0));
        assert!(game.score.board.score(&actors[2].1, "pts").is_none());
        assert_eq!(game.world.game_time, time);
    }
    #[test]
    #[ignore = "daily"]
    fn folder_metadata_rejection_reaches_actual_function_commands() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();
        game.set_allow_commands(true);
        let dir = std::env::temp_dir().join(format!(
            "horizon-game-folder-metadata-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cases = [
            ("broken", Some("{"), false),
            ("root_empty", Some("{}"), false),
            ("root_array", Some("[]"), false),
            ("pack_empty", Some(r#"{"pack":{}}"#), false),
            ("pack_string", Some(r#"{"pack":"bad"}"#), false),
            ("missing", None, false),
            (
                "full",
                Some(
                    r#"{"pack":{"description":"full","pack_format":121,"min_format":[121,0],"max_format":[121,0]}}"#,
                ),
                true,
            ),
            (
                "description",
                Some(r#"{"pack":{"description":"description only"}}"#),
                true,
            ),
        ];
        for (name, metadata, _) in cases {
            let pack = dir.join("datapacks").join(name);
            std::fs::create_dir_all(pack.join("data/h146/function")).unwrap();
            std::fs::write(
                pack.join(format!("data/h146/function/{name}.mcfunction")),
                format!("scoreboard players set {name} h146 17\n"),
            )
            .unwrap();
            if let Some(metadata) = metadata {
                std::fs::write(pack.join("pack.mcmeta"), metadata).unwrap();
            }
        }
        game.world_root = dir.clone();
        let run = |game: &mut Game<'_>, line: &str| {
            game.exec = ExecState::default();
            let source = game.player_source();
            game.execute_line(line, source)
        };
        run(&mut game, "scoreboard objectives add h146 dummy").unwrap();
        let clock = game.world.game_time;
        for reload in [false, true] {
            for (name, _, _) in cases {
                run(
                    &mut game,
                    &format!("scoreboard players set {name} h146 -99"),
                )
                .unwrap();
            }
            game.reload_datapacks(reload, &game.level.enabled_features.clone())
                .unwrap();
            for (name, _, valid) in cases {
                assert_eq!(game.score.board.score(name, "h146").unwrap().value, -99);
                let result = run(&mut game, &format!("function h146:{name}"));
                // Intended old failure: a malformed pack's valid function executes.
                assert_eq!(result.is_ok(), valid, "{name}, reload={reload}");
                assert_eq!(
                    game.score.board.score(name, "h146").unwrap().value,
                    if valid { 17 } else { -99 }
                );
                assert_eq!(
                    game.fns
                        .store
                        .functions
                        .contains_key(&format!("h146:{name}")),
                    valid
                );
                assert_eq!(
                    game.ui
                        .registries
                        .functions
                        .contains(&format!("h146:{name}")),
                    valid
                );
                assert_eq!(
                    game.fns
                        .packs
                        .iter()
                        .any(|p| p.id == format!("file/{name}")),
                    valid
                );
            }
        }
        assert_eq!(game.world.game_time, clock);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod required_tag_tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn real_pack_required_tag_failures_execute_no_partial_functions() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        let dir = std::env::temp_dir().join(format!(
            "horizon-required-tags-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let pack = dir.join("datapacks/h145");
        let write = |path: &str, body: &str| {
            let path = pack.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };
        let (major, minor) = horizon_core::version::DATA_PACK_FORMAT;
        write(
            "pack.mcmeta",
            &serde_json::json!({"pack": {
                "description": "Required dependency test", "pack_format": major,
                "min_format": [major, minor], "max_format": [major, minor],
            }})
            .to_string(),
        );
        for (i, name) in ["a", "b", "c"].iter().enumerate() {
            write(
                &format!("data/h145/function/{name}.mcfunction"),
                &format!(
                    "scoreboard players add {name} h145 1\nscoreboard players operation order h145 *= ten h145\nscoreboard players add order h145 {}\n",
                    i + 1,
                ),
            );
        }
        let tags = serde_json::json!({
            "empty": [], "ordered": ["h145:a", "h145:b", "h145:a"],
            "nested": ["#h145:empty", "#h145:ordered", "h145:a"],
            "optional_member": ["h145:a", {"id":"h145:missing","required":false}, "h145:b"],
            "optional_child": ["h145:a", {"id":"#h145:missing","required":false}, "h145:b"],
            "missing_first": ["h145:missing", "h145:a"],
            "missing_last": ["h145:a", "h145:missing"],
            "missing_child": ["h145:a", "#h145:missing"],
            "invalid_child": ["h145:c", "h145:missing"],
            "required_invalid_child": ["h145:a", "#h145:invalid_child", "h145:b"],
            "optional_invalid_child": ["h145:a", {"id":"#h145:invalid_child","required":false}, "h145:b"],
        });
        for (name, values) in tags.as_object().unwrap() {
            write(
                &format!("data/h145/tags/function/{name}.json"),
                &serde_json::json!({"values": values}).to_string(),
            );
        }
        game.world_root = dir.clone();
        game.build_registries();
        game.set_allow_commands(true);
        let run = |game: &mut Game<'_>, line: &str| {
            game.exec = ExecState::default();
            let source = game.player_source();
            if let Err(error) = game.execute_line(line, source) {
                assert!(line.contains("function #h145:"), "{line}: {error:?}");
                // `FunctionArgument.getFunctionTag`: a tag that failed to load is unknown.
                let key = if line.contains("#h145:empty") {
                    "commands.function.scheduled.no_functions"
                } else {
                    "arguments.function.tag.unknown"
                };
                assert_eq!(error.key, key, "{line}");
            }
        };
        run(&mut game, "scoreboard objectives add h145 dummy");
        run(&mut game, "scoreboard players set ten h145 10");
        run(&mut game, "scoreboard players set sentinel h145 73");
        let clock = game.world.game_time;
        run(&mut game, "reload");
        assert_eq!(
            game.score.board.score("sentinel", "h145").unwrap().value,
            73
        );
        assert!(game.fns.enabled.contains(&"file/h145".to_owned()));
        assert!(
            game.fns.store.errors.is_empty(),
            "{:?}",
            game.fns.store.errors
        );
        for name in ["a", "b", "c"] {
            assert!(
                game.fns
                    .store
                    .functions
                    .contains_key(&format!("h145:{name}"))
            );
        }
        for name in tags.as_object().unwrap().keys() {
            assert!(
                game.fns
                    .store
                    .function_tags
                    .contains_key(&format!("h145:{name}"))
            );
        }
        let score = |game: &Game<'_>, key: &str| game.score.board.score(key, "h145").unwrap().value;
        let reset = |game: &mut Game<'_>| {
            for key in ["a", "b", "c", "order"] {
                run(game, &format!("scoreboard players set {key} h145 0"));
                assert_eq!(score(game, key), 0);
            }
        };
        // Independent actual functions and valid tag controls run before the defect assertions.
        for (target, expected) in [
            ("h145:a", [1, 0, 0, 1]),
            ("h145:b", [0, 1, 0, 2]),
            ("h145:c", [0, 0, 1, 3]),
            ("#h145:empty", [0, 0, 0, 0]),
            ("#h145:ordered", [1, 1, 0, 12]),
            ("#h145:nested", [1, 1, 0, 12]),
            ("#h145:optional_member", [1, 1, 0, 12]),
            ("#h145:optional_child", [1, 1, 0, 12]),
        ] {
            reset(&mut game);
            run(&mut game, &format!("function {target}"));
            assert_eq!(
                [
                    score(&game, "a"),
                    score(&game, "b"),
                    score(&game, "c"),
                    score(&game, "order")
                ],
                expected,
                "{target}"
            );
        }
        println!(
            "H145 actual pack metadata, functions, empty/nested/dedup, optional-missing and reload controls admitted"
        );
        let mut failures = Vec::new();
        for name in [
            "missing_first",
            "missing_last",
            "missing_child",
            "invalid_child",
            "required_invalid_child",
            "optional_invalid_child",
        ] {
            reset(&mut game);
            run(&mut game, "scoreboard players set result h145 31");
            run(&mut game, "scoreboard players set success h145 17");
            assert_eq!((score(&game, "result"), score(&game, "success")), (31, 17));
            run(
                &mut game,
                &format!(
                    "execute store result score result h145 store success score success h145 run function #h145:{name}"
                ),
            );
            let actual = [
                score(&game, "a"),
                score(&game, "b"),
                score(&game, "c"),
                score(&game, "order"),
            ];
            let expected = if name == "optional_invalid_child" {
                [1, 1, 0, 12]
            } else {
                [0, 0, 0, 0]
            };
            if actual != expected {
                failures.push(format!("{name}: {actual:?} expected {expected:?}"));
            }
            let ids = game.fns.store.tag_functions(&format!("h145:{name}"));
            let expected_ids: Vec<String> = if name == "optional_invalid_child" {
                vec!["h145:a".into(), "h145:b".into()]
            } else {
                Vec::new()
            };
            if ids != expected_ids {
                failures.push(format!(
                    "{name}: DataStore {ids:?} expected {expected_ids:?}"
                ));
            }
        }
        assert_eq!(game.world.game_time, clock);
        drop(game);
        std::fs::remove_dir_all(dir).unwrap();
        assert!(
            failures.is_empty(),
            "required tag partial execution: {failures:#?}"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn named_predicates_resolve_loaded_references_for_actual_sources() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            let dir = std::env::temp_dir().join(format!(
                "horizon-predicate-reference-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            let pack = dir.join("datapacks/references");
            let folder = pack.join("data/h121/predicate");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":"Predicate references","pack_format":121,"min_format":[121,0],"max_format":[121,0]}}"#).unwrap();
            let write = |name: &str, value: serde_json::Value| {
                std::fs::write(folder.join(format!("{name}.json")), value.to_string()).unwrap();
            };
            write(
                "pig",
                serde_json::json!({"type":"minecraft:entity_properties","entity":"this","predicate":{"minecraft:entity_type":"minecraft:pig"}}),
            );
            write(
                "cow",
                serde_json::json!({"type":"minecraft:entity_properties","entity":"this","predicate":{"minecraft:entity_type":"minecraft:cow"}}),
            );
            write(
                "reference",
                serde_json::json!({"type":"minecraft:all_of","terms":["h121:pig"]}),
            );
            write(
                "inverted",
                serde_json::json!({"type":"minecraft:inverted","term":"h121:pig"}),
            );
            write(
                "conjunction",
                serde_json::json!({"type":"minecraft:all_of","terms":["h121:pig",{"type":"minecraft:inverted","term":"h121:cow"}]}),
            );
            write(
                "both",
                serde_json::json!({"type":"minecraft:all_of","terms":["h121:pig","h121:cow"]}),
            );
            write(
                "either",
                serde_json::json!({"type":"minecraft:any_of","terms":["h121:pig","h121:cow"]}),
            );
            write(
                "repeated",
                serde_json::json!({"type":"minecraft:all_of","terms":["h121:pig","h121:pig"]}),
            );
            for index in 0..33 {
                let next = if index == 32 {
                    "h121:pig".to_owned()
                } else {
                    format!("h121:chain_{}", index + 1)
                };
                write(
                    &format!("chain_{index}"),
                    serde_json::json!({"type":"minecraft:all_of","terms":[next]}),
                );
            }
            game.world_root = dir.clone();
            game.reload_datapacks(false, &[]).unwrap();
            assert!(game.fns.store.predicates.contains_key("h121:reference"));
            assert!(
                game.ui
                    .registries
                    .predicates
                    .contains(&"h121:reference".into())
            );
            let run = |game: &mut Game<'_>, line: &str| {
                game.exec = ExecState::default();
                let source = game.player_source();
                game.execute_line(line, source).unwrap();
            };
            run(game, "scoreboard objectives add h121 dummy");
            let mut actors = Vec::new();
            for (index, kind) in ["pig", "cow"].into_iter().enumerate() {
                let uuid = [121, 20, 30, index as i32 + 1];
                let tag = Tag::compound([
                    (
                        "id",
                        Tag::String(format!("minecraft:{kind}").as_str().into()),
                    ),
                    ("UUID", Tag::IntArray(uuid.to_vec())),
                    (
                        "Pos",
                        Tag::List(vec![
                            Tag::Double((4.5 + index as f64 * 4.0).to_bits()),
                            Tag::Double(200.0_f64.to_bits()),
                            Tag::Double(4.5_f64.to_bits()),
                        ]),
                    ),
                    ("Health", Tag::Float(10.0_f32.to_bits())),
                    ("NoAI", Tag::Byte(1)),
                    ("NoGravity", Tag::Byte(1)),
                ]);
                let id = game.load_mob(tag, None).unwrap();
                assert_eq!(game.persist.uuids.get(&id), Some(&uuid));
                assert_eq!(
                    game.entity_view_of(Target::Mob(id)).kind,
                    format!("minecraft:{kind}")
                );
                actors.push((id, save::uuid_text(uuid), kind));
            }
            let clock = game.world.game_time;
            for (_, uuid, kind) in &actors {
                let pig = *kind == "pig";
                for (name, expected) in [
                    ("pig", pig),
                    ("cow", !pig),
                    ("reference", pig),
                    ("inverted", !pig),
                    ("conjunction", pig),
                    ("both", false),
                    ("either", true),
                    ("repeated", pig),
                    ("chain_0", pig),
                ] {
                    for sign in ["if", "unless"] {
                        run(game, "scoreboard players set branch h121 -99");
                        run(
                            game,
                            &format!(
                                "execute as {uuid} {sign} predicate h121:{name} run scoreboard players set branch h121 1"
                            ),
                        );
                        // The intended old failure is the real loaded reference on the pig.
                        assert_eq!(
                            game.score.board.score("branch", "h121").unwrap().value,
                            if expected == (sign == "if") { 1 } else { -99 },
                            "{kind} {sign} {name}"
                        );
                    }
                }
            }
            let previous = game.command_source;
            let server = game.server_source();
            assert!(server.entity.is_none());
            game.command_source = Some(server);
            assert!(!game.check_predicate("h121:pig").unwrap());
            assert!(!game.check_predicate("h121:reference").unwrap());
            assert!(game.check_predicate("h121:inverted").unwrap());
            assert!(game.check_predicate("h121:absent").is_err());
            game.command_source = previous;
            // Defensive evaluator controls only. Java rejects these graphs at
            // world load, so this does not establish startup/availability parity.
            write(
                "missing",
                serde_json::json!({"type":"minecraft:all_of","terms":["h121:absent"]}),
            );
            write(
                "nested_missing",
                serde_json::json!({"type":"minecraft:all_of","terms":["h121:missing"]}),
            );
            write(
                "not_missing",
                serde_json::json!({"type":"minecraft:inverted","term":"h121:absent"}),
            );
            write(
                "cycle_a",
                serde_json::json!({"type":"minecraft:all_of","terms":["h121:cycle_b"]}),
            );
            write(
                "cycle_b",
                serde_json::json!({"type":"minecraft:all_of","terms":["h121:cycle_a"]}),
            );
            write(
                "not_cycle",
                serde_json::json!({"type":"minecraft:inverted","term":"h121:cycle_a"}),
            );
            for invalid in ["h121:absent", "h121:cycle_a"] {
                for (label, kind, first) in [
                    ("any_skip", "minecraft:any_of", "h121:pig"),
                    ("any_reach", "minecraft:any_of", "h121:cow"),
                    ("all_skip", "minecraft:all_of", "h121:cow"),
                    ("all_reach", "minecraft:all_of", "h121:pig"),
                ] {
                    write(
                        &format!("{label}_{}", invalid.split(':').next_back().unwrap()),
                        serde_json::json!({"type":kind,"terms":[first,invalid]}),
                    );
                }
            }
            let canonical = pack.join("data/minecraft/predicate/h121_canonical.json");
            std::fs::create_dir_all(canonical.parent().unwrap()).unwrap();
            std::fs::write(
                canonical,
                r#"{"type":"minecraft:all_of","terms":["h121_canonical"]}"#,
            )
            .unwrap();
            // Invalid holders now refuse the candidate at reload, keeping the working library.
            assert!(game.reload_datapacks(false, &[]).is_err());
            let mut source = game.player_source();
            source.entity = Some(Target::Mob(actors[0].0));
            source.pos = game.target_position(Target::Mob(actors[0].0)).unwrap();
            game.command_source = Some(source);
            for name in [
                "missing",
                "nested_missing",
                "not_missing",
                "cycle_a",
                "not_cycle",
                "any_skip_absent",
                "any_reach_absent",
                "all_skip_absent",
                "all_reach_absent",
                "any_skip_cycle_a",
                "any_reach_cycle_a",
                "all_skip_cycle_a",
                "all_reach_cycle_a",
            ] {
                assert!(
                    !game
                        .fns
                        .store
                        .predicates
                        .contains_key(&format!("h121:{name}"))
                );
                assert!(
                    game.check_predicate(&format!("h121:{name}")).is_err(),
                    "{name}"
                );
            }
            assert!(game.check_predicate("minecraft:h121_canonical").is_err());
            assert!(game.check_predicate("h121:reference").unwrap());
            game.command_source = previous;
            assert_eq!(game.world.game_time, clock);
            std::fs::remove_dir_all(dir).unwrap();
        });
    }

    #[test]
    fn the_tick_tag_is_resolved_once_per_loaded_store() {
        let function = |id: &str| Function {
            id: id.into(),
            lines: Vec::new(),
            parameters: Vec::new(),
        };
        let store_with = |ids: &[&str]| {
            let mut store = DataStore::default();
            for id in ids {
                store.functions.insert((*id).into(), function(id));
            }
            store.function_tags.insert(
                "minecraft:tick".into(),
                ids.iter()
                    .map(|id| ((*id).to_owned(), true, false))
                    .collect(),
            );
            store
        };
        let mut fns = FnState::default();
        fns.replace_store(store_with(&["t:a"]));
        assert_eq!(&*fns.ticking(), ["t:a"]);
        // Later ticks read the list resolved at the load, not the store's tag again...
        fns.store.function_tags.clear();
        for _ in 0..3 {
            assert_eq!(&*fns.ticking(), ["t:a"]);
        }
        // ...until a reload replaces the store.
        fns.replace_store(store_with(&["t:b", "t:c"]));
        assert_eq!(&*fns.ticking(), ["t:b", "t:c"]);
    }

    #[test]
    fn region_store_handoff_uses_revision_and_shares_data_files() {
        let store_with = |command: &str, file: &[u8]| {
            let mut store = DataStore::default();
            store.functions.insert(
                "test:fn".into(),
                Function {
                    id: "test:fn".into(),
                    lines: vec![datapack::FunctionLine::Command(command.into())],
                    parameters: Vec::new(),
                },
            );
            store
                .files
                .insert("tags/test:item/changed".into(), vec![file.to_vec()]);
            store
        };

        let mut server = FnState::default();
        server.replace_store(store_with("say old", b"old"));
        let mut region = FnState::default();
        assert!(region.share_from(&server));
        let files = Arc::clone(&region.files);
        assert!(Arc::ptr_eq(&files, &server.files));
        assert_eq!(
            region.store.functions["test:fn"].lines[0],
            datapack::FunctionLine::Command("say old".into())
        );

        region
            .predicate_tags
            .lock()
            .unwrap()
            .entry("item".into())
            .or_default()
            .insert("changed".into(), ["test:old".into()].into_iter().collect());
        assert!(!region.share_from(&server));
        assert!(Arc::ptr_eq(&files, &region.files));
        assert!(!region.predicate_tags.lock().unwrap().is_empty());

        server.replace_store(store_with("say new", b"new"));
        assert!(region.share_from(&server));
        assert_eq!(
            region.store.functions["test:fn"].lines[0],
            datapack::FunctionLine::Command("say new".into())
        );
        assert!(Arc::ptr_eq(&region.files, &server.files));
        assert_eq!(
            region.files["tags/test:item/changed"],
            vec![b"new".to_vec()]
        );
        assert!(region.predicate_tags.lock().unwrap().is_empty());
    }

    #[test]
    fn timer_queue_orders_dedups_removes_and_handles_reentrant_bursts() {
        let mut q = TimerQueue::default();
        assert!(!q.has_due(0));
        assert_eq!(q.pop_due(0), None);

        // Out-of-order trigger times and same-tick FIFO tie-breaking.
        assert!(q.schedule("ns:later", 20));
        assert!(q.schedule("ns:first", 10));
        assert!(q.schedule("ns:second", 10));
        assert!(q.schedule("ns:overdue", 5));
        // Duplicate (id, time) is ignored without changing its sequence position.
        assert!(!q.schedule("ns:first", 10));
        // Append: same id at a different time is kept alongside the earlier one.
        assert!(q.schedule("ns:first", 15));
        assert_eq!(q.len(), 5);

        // Before the earliest due tick, nothing pops.
        assert!(!q.has_due(4));
        assert_eq!(q.pop_due(4), None);

        // Due burst at tick 10 drains (5, overdue), then (10, first), then (10, second).
        // Simulate re-entrant `/schedule clear` + self-reschedule mid-burst.
        assert!(q.has_due(10));
        assert_eq!(q.pop_due(10).as_deref(), Some("ns:overdue"));
        assert_eq!(q.pop_due(10).as_deref(), Some("ns:first"));
        // Re-entrantly cancel `ns:second` (also due at 10) and reschedule `ns:first` at 10.
        assert_eq!(q.remove("ns:second"), 1);
        assert_eq!(q.remove("ns:missing"), 0);
        // `ns:first` still has its tick-15 entry, and tick-10 was popped so it can be scheduled again.
        assert!(q.schedule("ns:first", 10));
        assert_eq!(q.pop_due(10).as_deref(), Some("ns:first"));
        assert_eq!(q.pop_due(10), None);

        // Remaining entries iterate in `(time, seq)` order and clear by id removes all of them.
        assert!(q.schedule("ns:first", 25));
        let remaining: Vec<_> = q
            .iter()
            .map(|(id, time, _)| (id.to_owned(), time))
            .collect();
        assert_eq!(
            remaining,
            vec![
                ("ns:first".to_owned(), 15),
                ("ns:later".to_owned(), 20),
                ("ns:first".to_owned(), 25),
            ]
        );
        assert_eq!(q.remove("ns:first"), 2);
        assert_eq!(q.len(), 1);
        assert_eq!(q.event_ids().collect::<Vec<_>>(), vec!["ns:later"]);
        assert_eq!(q.pop_due(20).as_deref(), Some("ns:later"));
        assert!(q.is_empty());
        assert!(q.event_ids().next().is_none());
    }
}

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
