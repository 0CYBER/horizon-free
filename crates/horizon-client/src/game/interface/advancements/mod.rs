//! The player's advancements in the game: criteria triggered from game
//! events (`CriteriaTriggers`), awarding with rewards, the toast and the
//! chat announcement, and `players/advancements/<uuid>.json`.
use super::{Dim, Game};
mod effects;
#[cfg(test)]
mod effects_tests;
mod icons;

#[cfg(test)]
#[path = "inventory_changed_tests.rs"]
mod inventory_changed_tests;
#[cfg(test)]
#[path = "local_player_triggers_tests.rs"]
mod local_player_triggers_tests;
use horizon_client::actions::Action;
use horizon_client::{
    advancements::{self as adv, EntityView, Frame, ItemView, Progress, Tree},
    hud::{HudBatch, rgba},
    items::ItemStack,
    mobs::Who,
    text::{self, Style, Text},
    toasts::Slide,
};
use horizon_core::geometry::Vec3;
use horizon_core::random::RandomSource;
use horizon_protocol::packets::play::Clientbound as C;
use mod_api::ProgressType;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    sync::Arc,
    time::Instant,
};

#[cfg(test)]
mod criterion_view_tests;
mod location_memo;
#[cfg(test)]
mod object_view_tests;
mod object_views;
#[cfg(test)]
mod progress_tests;

/// Capture the owning progress without changing its dates or requirement semantics.
pub(super) fn progress_snapshot(
    a: &adv::Advancement,
    progress: &Progress,
) -> mod_api::AdvancementProgress {
    let obtained = progress.criteria.get(&a.id);
    mod_api::AdvancementProgress::new(
        a.criteria
            .iter()
            .map(|criterion| {
                mod_api::CriterionProgress::new(
                    criterion.name.clone(),
                    obtained
                        .and_then(|criteria| criteria.get(&criterion.name))
                        .cloned(),
                )
            })
            .collect(),
        a.requirements.clone(),
        progress.counts(a).0 as u32,
        progress.done(a),
    )
}

/// Where the player's fall, lava ride and Nether trip began, the blast that
/// last hit the player, and the effects the last tick saw (`ServerPlayer`'s
/// fields of the same names). A guest keeps their own, as `levitation` does.
#[derive(Clone, Debug, Default)]
pub(super) struct TravelMarks {
    /// `startingToFallPosition`.
    pub(super) fall: Option<[f64; 3]>,
    /// `currentExplosionImpactPos` and `currentExplosionCause` (the entity
    /// that made the blast, if any).
    pub(super) blast: Option<([f64; 3], Option<EntityView>)>,
    /// `enteredLavaOnVehiclePosition`.
    pub(super) lava_ride: Option<[f64; 3]>,
    /// `enteredNetherPosition`.
    pub(super) nether: Option<[f64; 3]>,
    /// The (effect, amplifier) pairs `EffectsChangedTrigger` last saw.
    pub(super) effects: Vec<(&'static str, i32)>,
    /// `PlayerEffects::changes` as the last tick saw it.
    pub(super) effect_changes: u32,
    /// `nether` and `blast` were read from the player's saved compound
    /// ([`TravelMarks::restore`]).
    restored: bool,
}
/// The keys `ServerPlayer.addAdditionalSaveData` stores `enteredNetherPosition`
/// and `currentExplosionImpactPos` under.
const ENTERED_NETHER_KEY: &str = "entered_nether_pos";
const EXPLOSION_IMPACT_KEY: &str = "last_explosion_impact_pos";
impl TravelMarks {
    /// `ServerPlayer.readAdditionalSaveData`: `entered_nether_pos` and
    /// `last_explosion_impact_pos` (`Vec3.CODEC`, read `orElse(null)`) from the
    /// player's saved compound, once per player. The blast's cause is not
    /// saved, so a restored one has none.
    pub(super) fn restore(&mut self, saved: Option<&horizon_core::nbt::Tag>) {
        if std::mem::replace(&mut self.restored, true) {
            return;
        }
        let read = |key: &str| saved.and_then(|p| p.get(key)).and_then(read_vec3);
        self.nether = read(ENTERED_NETHER_KEY);
        self.blast = read(EXPLOSION_IMPACT_KEY).map(|at| (at, None));
    }
    /// `ServerPlayer.addAdditionalSaveData`: `storeNullable` of both positions
    /// into the compound the player's file is written from; a position that is
    /// gone drops its key. Marks never restored leave the compound as it is.
    pub(super) fn store(&self, saved: &mut Option<horizon_core::nbt::Tag>) {
        if !self.restored {
            return;
        }
        store_vec3(saved, ENTERED_NETHER_KEY, self.nether);
        store_vec3(
            saved,
            EXPLOSION_IMPACT_KEY,
            self.blast.as_ref().map(|b| b.0),
        );
    }
}
/// `Vec3.CODEC`: a list of exactly three numbers.
fn read_vec3(tag: &horizon_core::nbt::Tag) -> Option<[f64; 3]> {
    use horizon_core::nbt::Tag;
    let Tag::List(list) = tag else {
        return None;
    };
    let [x, y, z] = list.as_slice() else {
        return None;
    };
    let number = |t: &Tag| match *t {
        Tag::Byte(v) => Some(f64::from(v)),
        Tag::Short(v) => Some(f64::from(v)),
        Tag::Int(v) => Some(f64::from(v)),
        Tag::Long(v) => Some(v as f64),
        Tag::Float(bits) => Some(f64::from(f32::from_bits(bits))),
        Tag::Double(bits) => Some(f64::from_bits(bits)),
        _ => None,
    };
    Some([number(x)?, number(y)?, number(z)?])
}
/// `storeNullable(key, Vec3.CODEC, at)`: three doubles (`DoubleTag.valueOf`
/// saves -0.0 as 0.0), or no key. An unchanged position is not rewritten.
fn store_vec3(saved: &mut Option<horizon_core::nbt::Tag>, key: &str, at: Option<[f64; 3]>) {
    use horizon_core::nbt::Tag;
    let Some(at) = at else {
        if let Some(Tag::Compound(map)) = saved {
            map.remove(&key.into());
        }
        return;
    };
    let bits = at.map(|v| if v == 0.0 { 0 } else { v.to_bits() });
    let current = saved.as_ref().and_then(|p| p.get(key));
    if let Some(Tag::List(list)) = current
        && list.len() == 3
        && list.iter().zip(bits).all(|(t, b)| *t == Tag::Double(b))
    {
        return;
    }
    let extra = saved.get_or_insert_with(|| Tag::Compound(Default::default()));
    if let Tag::Compound(map) = extra {
        map.insert(key.into(), Tag::List(bits.map(Tag::Double).to_vec()));
    }
}
struct PendingCompletion {
    player: u128,
    advancement: String,
    superseded: bool,
}

/// The advancement tree another thread reads while the world opens
/// (`prefetch_advancement_tree`), or the one its first reader read without that thread.
#[derive(Default)]
pub(super) struct TreeLoad {
    thread: std::sync::Mutex<Option<std::thread::JoinHandle<Arc<Tree>>>>,
    tree: std::sync::OnceLock<Arc<Tree>>,
}
impl TreeLoad {
    fn thread(&self) -> std::sync::MutexGuard<'_, Option<std::thread::JoinHandle<Arc<Tree>>>> {
        self.thread.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn started(&self) -> bool {
        self.tree.get().is_some() || self.thread().is_some()
    }
    /// The tree, once the thread has read it; `read` here when there is none or it failed.
    fn wait(&self, read: impl FnOnce() -> Arc<Tree>) -> Arc<Tree> {
        self.tree
            .get_or_init(|| {
                let thread = self.thread().take();
                thread
                    .and_then(|thread| thread.join().ok())
                    .unwrap_or_else(read)
            })
            .clone()
    }
}

#[derive(Debug, PartialEq)]
enum InventoryMenu {
    Guest(i32),
    Host((i32, i32, i32)),
}

/// What `inventory_changed` last saw of a player's inventory.
#[derive(Debug, Default, PartialEq)]
pub(super) struct SeenInventory {
    /// Last inventory seen by native hooks, including equipment even in a chest.
    slots: Vec<u64>,
    /// The player menu's last four armor slots and offhand. `transferState`
    /// copies only shared slots back from a container, leaving these untouched.
    equipment: [u64; 5],
    /// The window of the open container menu, `None` for the player's own.
    menu: Option<InventoryMenu>,
}
#[derive(Default)]
pub(super) struct AdvState {
    pub(super) tree: Arc<Tree>,
    /// `ClientAdvancements`: a server's tree carries each advancement's
    /// place on its tab (`DisplayInfo` x, y), in tree order.
    pub(super) positions: Option<Vec<(f32, f32)>>,
    pub(super) progress: Progress,
    saved: horizon_client::save::AdvancementSave,
    /// How many times a mod replaced a player's whole progress (`player.set_advancements`), by player
    /// (the game's own player under 0): a grant that ran a hook which replaced that player's progress
    /// completed nothing itself.
    pub(super) replaced: std::collections::HashMap<u128, u32>,
    /// Completion transitions still inside their progress listeners. A nested completion supersedes
    /// an earlier one for the same player and advancement, not any other pending reward.
    pending_completions: Vec<PendingCompletion>,
    pub(super) loaded: bool,
    read_failed: bool,
    pub(super) toasts: VecDeque<Toast>,
    /// Awards skip the toast (`/advancement grant ... everything`).
    pub(super) quiet: bool,
    /// The inventory last seen by `inventory_changed`; `None` before the first look.
    pub(super) last_inventory: Option<SeenInventory>,
    /// Components hashed for `last_inventory`, with their hash: a few per slot, most recent first, so the
    /// stacks of the players a LAN host acts for in turn each keep theirs. The `Weak` keeps the allocation
    /// alive, so a matching address names those exact components: while a `Weak` is held, `Arc::make_mut`
    /// moves written components to a new allocation, and only components at a new address are hashed.
    component_hashes: Vec<(std::sync::Weak<horizon_items::item_data::StackData>, u64)>,
    /// `ServerPlayer.levitationStartPos` and `levitationStartTime`.
    pub(super) levitation: Option<([f64; 3], u64)>,
    /// The fall, lava ride, Nether trip, blast and effects `tick_marks` follows.
    pub(super) marks: TravelMarks,
    /// While the game acts for a network player (`as_guest`): the
    /// advancements whose progress changed (`progressChanged`), the recipes
    /// unlocked and the announcements, for their client and everyone's.
    pub(super) changed: BTreeSet<usize>,
    pub(super) unlocked: Vec<String>,
    pub(super) announced: Vec<(Option<u128>, Text)>,
    /// The tree being read since the world opened, until the first `advancement_tree`
    /// puts it in `tree`.
    pub(super) pending_tree: TreeLoad,
    /// `inventory_changed`'s criteria by item, built for `tree`.
    inventory_index: Option<(Arc<Tree>, Arc<adv::InventoryIndex>)>,
    /// Reusable candidate list for `tick_advancements` so matching ticks avoid allocating.
    tick_candidates: Vec<(usize, usize)>,
    /// How many `/reload`s the game has applied: the tree stays the same one when the packs add
    /// no advancements, though the tags the criteria read changed.
    reloads: u32,
}
impl AdvState {
    /// Drop the prefetched tree and the index built for the old one (a
    /// `/reload` rebuilt the tree).
    pub(super) fn reset_tree(&mut self) {
        self.pending_tree = TreeLoad::default();
        self.inventory_index = None;
        self.reloads = self.reloads.wrapping_add(1);
    }
}

impl Game<'_> {
    fn adv_path(&self) -> Option<std::path::PathBuf> {
        Some(super::stats::player_json(
            &self.world_root,
            "advancements",
            self.level.player_uuid?,
        ))
    }
    /// A server with no player of its own and nobody it acts for: there is
    /// no player for advancements and statistics.
    pub(super) fn no_player_here(&self) -> bool {
        self.options.dedicated.is_some() && self.lan_acting.is_none()
    }
    /// The ids `/advancement` arguments parse against are the tree's:
    /// 26.4's `ResourceArgument` resolves while parsing, before
    /// `cmd_advancement` could load the tree for execution.
    pub(in crate::game) fn sync_advancement_registries(&mut self) {
        // An empty tree is one not loaded yet (prefetching, or reset at world
        // open before the prefetch lands): the previous sync's ids stand,
        // rather than a rebuild leaving `/advancement` with none.
        if self.adv.tree.list.is_empty() {
            return;
        }
        self.ui.registries.advancements = self.adv.tree.list.iter().map(|a| a.id.clone()).collect();
    }
    /// The advancement tree for a reader that only borrows the game: waits for the prefetch as
    /// `advancement_tree` does, and leaves putting the tree in place to it.
    pub(super) fn loaded_advancement_tree(&self) -> Arc<Tree> {
        if !self.adv.tree.list.is_empty() {
            return self.adv.tree.clone();
        }
        self.adv
            .pending_tree
            .wait(|| Tree::shared(&self.options.resources.join("data"), &self.pack_files()))
    }
    /// The advancement tree, loaded once.
    pub(super) fn advancement_tree(&mut self) -> Arc<Tree> {
        if self.adv.tree.list.is_empty() {
            self.adv.tree = self.loaded_advancement_tree();
            self.adv.pending_tree = TreeLoad::default();
            self.sync_advancement_registries();
            // With the tree, while the world loads: built on the first
            // inventory change it cost that tick ~10 ms.
            self.inventory_index();
        }
        self.adv.tree.clone()
    }
    /// `inventory_changed`'s criteria by item, for the tree in place.
    fn inventory_index(&mut self) -> Arc<adv::InventoryIndex> {
        let tree = self.adv.tree.clone();
        if let Some((built, index)) = &self.adv.inventory_index
            && Arc::ptr_eq(built, &tree)
        {
            return index.clone();
        }
        let items = self.items();
        let index = Arc::new(adv::InventoryIndex::build(&tree, |tag| {
            items
                .item_tags
                .get(tag)
                .map(|t| t.iter().map(String::as_str).collect())
                .unwrap_or_default()
        }));
        self.adv.inventory_index = Some((tree, index.clone()));
        index
    }
    /// Start reading the advancement files on another thread while the world
    /// loads. The first tick's first criterion trigger used to read and parse
    /// all of them on the game thread (about 60 ms).
    pub(super) fn prefetch_advancement_tree(&mut self, stack: &super::functions::PackStack) {
        if !self.adv.tree.list.is_empty() || self.adv.pending_tree.started() {
            return;
        }
        let data = self.options.resources.join("data");
        // The world's packs' advancements go over the game's own, and a
        // native mod's contributed files are already among them: the tables
        // were built for this open (`stage_world_tables`), so the hook is
        // asked once, not again here.
        let files = match &self.world_tables {
            Some(tables) => tables.files.clone(),
            None => super::functions::content_overlay(stack),
        };
        let conditions = match &self.world_tables {
            Some(tables) => tables.conditions.clone(),
            None => horizon_world::conditions::LoadConditions::vanilla(),
        };
        let filters = match &self.world_tables {
            Some(tables) => tables.filters.clone(),
            None => super::functions::pack_filters(stack),
        };
        *self.adv.pending_tree.thread() = std::thread::Builder::new()
            .name("horizon-advancements".into())
            .spawn(move || {
                Tree::shared(
                    &data,
                    &horizon_world::loot::PackOverlay {
                        conditions: &conditions,
                        files: &files,
                        hidden: &filters,
                    },
                )
            })
            .ok();
    }
    /// `PlayerAdvancements.applyFrom`'s warnings, as the progress loads and at each reload.
    pub(super) fn warn_unknown_advancements(&self, tree: &Tree) {
        if let Some(path) = self.adv_path() {
            self.adv.progress.warn_unknown(tree, &path);
        }
    }
    pub(super) fn load_advancements(&mut self) {
        if self.adv.loaded || self.remote.is_some() || self.no_player_here() {
            return;
        }
        self.adv.loaded = true;
        self.adv.saved = Default::default();
        self.advancement_tree();
        let saved = self
            .adv_path()
            .map_or(Ok(None), |p| super::stats::load_advancements_json(&p));
        self.adv.read_failed = saved.is_err();
        let progress = saved
            .ok()
            .flatten()
            .map(|v| Progress::from_json(&v))
            .unwrap_or_default();
        // The known recipes are the player's own (`recipeBook`), not the
        // rewards of done advancements: /recipe take sticks.
        self.adv.progress = progress;
        self.warn_unknown_advancements(&self.adv.tree);
        self.sync_advancement_registries();
        // `PlayerAdvancements.checkForAutomaticTriggers` grants the rewards of advancements with
        // no criteria, but `Advancement.CRITERIA_CODEC` refuses such a file, so no loaded tree
        // has one (`advancements::parse`).
    }
    pub(super) fn save_advancements(&self, full: bool) {
        if self.adv.read_failed
            || !self.adv.loaded
            || self.remote.is_some()
            || self.no_player_here()
        {
            return;
        }
        let Some(path) = self.adv_path() else {
            return;
        };
        let json = self
            .adv
            .progress
            .to_json(&self.adv.tree, horizon_world::WORLD_DATA_VERSION);
        if let Err(e) = self.adv.saved.write(&path, &json, None, full) {
            log::warn!("{} is not saved: {e}", path.display());
        }
    }
}

impl Game<'_> {
    /// `AdvancementCommands.Action.GRANT` on one advancement (or one of
    /// its criteria): false when nothing changed.
    pub(super) fn grant_advancement(&mut self, index: usize, criterion: Option<&str>) -> bool {
        if self.lan_acting_fake {
            return false;
        }
        let tree = self.adv.tree.clone();
        let a = &tree.list[index];
        if criterion.is_none() && self.adv.progress.done(a) {
            return false;
        }
        let names: Vec<&str> = match criterion {
            Some(c) => vec![c],
            None => a.criteria.iter().map(|c| c.name.as_str()).collect(),
        };
        let date = now_text();
        let mut changed = false;
        for c in names {
            if self.grant_criterion(a, c, &date) {
                changed = true;
            }
        }
        changed || criterion.is_none()
    }
    /// `AdvancementCommands.Action.REVOKE`.
    pub(super) fn revoke_advancement(&mut self, index: usize, criterion: Option<&str>) -> bool {
        if self.lan_acting_fake {
            return false;
        }
        let tree = self.adv.tree.clone();
        let a = &tree.list[index];
        self.progress_changed(index);
        match criterion {
            Some(c) => self.revoke_criterion(a, c),
            None => {
                let mut any = false;
                for c in &a.criteria {
                    any |= self.revoke_criterion(a, &c.name);
                }
                any
            }
        }
    }
    /// `PlayerAdvancements.revoke(holder, criterion)`: the progress change and
    /// the hook for it.
    fn revoke_criterion(&mut self, advancement: &adv::Advancement, criterion: &str) -> bool {
        let revoked = self.adv.progress.revoke(&advancement.id, criterion);
        if revoked {
            self.advancement_progress(advancement, criterion, ProgressType::Revoke);
        }
        revoked
    }
}
/// The advancements a server can make the client keep; vanilla has about 1,600.
pub(in crate::game) const MOST_REMOTE_ADVANCEMENTS: usize = 16_384;

impl Game<'_> {
    /// `ClientAdvancements.update` (ClientboundUpdateAdvancementsPacket):
    /// the server's advancements replace or join the tree, each changed one
    /// takes the progress sent, and one just done shows its toast.
    pub(super) fn remote_advancements(
        &mut self,
        p: horizon_protocol::packets::play::UpdateAdvancements,
    ) {
        use horizon_client::scoreboard::tag_to_json;
        let mut list: Vec<adv::Advancement> = Vec::new();
        let mut positions: Vec<(f32, f32)> = Vec::new();
        if !p.reset {
            let old = self.adv.positions.take().unwrap_or_default();
            for (i, a) in self.adv.tree.list.iter().enumerate() {
                if !p.removed.contains(&a.id) {
                    list.push(a.clone());
                    positions.push(old.get(i).copied().unwrap_or((0.0, 0.0)));
                }
            }
        } else {
            self.adv.progress = Progress::default();
        }
        for id in &p.removed {
            self.adv.progress.criteria.remove(id);
            self.adv.progress.memo = None;
        }
        // `AdvancementTree.addAll`: repeated `tryInsert` passes over the
        // added advancements. One inserts only once its parent is in the
        // tree -- kept, or inserted earlier in this batch in any packet
        // order -- so an advancement whose parent chain never reaches a
        // root (absent, or below another uninserted advancement) stays
        // out, logged, and its progress is unknown below.
        let mut inserted: BTreeSet<String> = list.iter().map(|a| a.id.clone()).collect();
        let mut accepted = vec![false; p.added.len()];
        let mut pending: Vec<usize> = (0..p.added.len()).collect();
        while !pending.is_empty() {
            let before = pending.len();
            pending.retain(|&i| {
                let ready = p.added[i]
                    .parent
                    .as_ref()
                    .is_none_or(|parent| inserted.contains(parent))
                    // Each packet copies the whole tree, so it has an end.
                    && (inserted.len() < MOST_REMOTE_ADVANCEMENTS
                        || inserted.contains(&p.added[i].id));
                if ready {
                    inserted.insert(p.added[i].id.clone());
                    accepted[i] = true;
                }
                !ready
            });
            if pending.len() == before {
                break;
            }
        }
        for &i in &pending {
            let a = &p.added[i];
            match a.parent.as_deref() {
                Some(parent) if !inserted.contains(parent) => log::warn!(
                    "Couldn't add advancement {} as it's missing parent {parent}",
                    a.id
                ),
                _ => log::warn!(
                    "Couldn't add advancement {}: the server sent more than {MOST_REMOTE_ADVANCEMENTS}",
                    a.id
                ),
            }
        }
        for (a, insert) in p.added.into_iter().zip(accepted) {
            if !insert {
                continue;
            }
            if let Some(old) = list.iter().position(|o| o.id == a.id) {
                list.remove(old);
                positions.remove(old);
            }
            let display = a.display.map(|d| adv::Display {
                icon: self.remote_advancement_icon(d.icon),
                title: tag_to_json(&d.title),
                description: tag_to_json(&d.description),
                frame: match d.frame {
                    1 => Frame::Challenge,
                    2 => Frame::Goal,
                    _ => Frame::Task,
                },
                background: d.background,
                show_toast: d.show_toast,
                announce: false,
                hidden: d.hidden,
            });
            let mut criteria: Vec<adv::Criterion> = Vec::new();
            for name in a.requirements.iter().flatten() {
                if !criteria.iter().any(|c| &c.name == name) {
                    criteria.push(adv::Criterion {
                        name: name.clone(),
                        trigger: String::new(),
                        conditions: Value::Null.into(),
                    });
                }
            }
            list.push(adv::Advancement {
                id: a.id,
                parent: a.parent,
                display,
                criteria,
                requirements: a.requirements,
                rewards: Default::default(),
            });
            positions.push((a.x, a.y));
        }
        let mut tree = Tree::default();
        tree.list = list;
        for (i, a) in tree.list.iter().enumerate() {
            tree.by_id.insert(a.id.clone(), i);
        }
        self.adv.tree = Arc::new(tree);
        self.sync_advancement_registries();
        self.adv.positions = Some(positions);
        let tree = self.adv.tree.clone();
        for (id, criteria) in p.progress {
            let Some(&i) = tree.by_id.get(&id) else {
                log::warn!("Unknown advancement {id}");
                continue;
            };
            // Keep when each criterion was obtained, in the save format, so
            // a progress read can report the real date the server sent.
            let obtained: BTreeMap<String, String> = criteria
                .into_iter()
                .filter_map(|(name, at)| {
                    at.map(|millis| (name, adv::date_text(millis.div_euclid(1000))))
                })
                .collect();
            self.adv.progress.criteria.insert(id, obtained);
            self.adv.progress.memo = None;
            let a = &tree.list[i];
            if !p.reset
                && p.show
                && self.adv.progress.done(a)
                && let Some(d) = a.display.as_ref().filter(|d| d.show_toast)
            {
                self.add_advancement_toast(Toast {
                    icon: d.icon.clone(),
                    frame: d.frame,
                    title: Text::translate(toast_label(d.frame).0, &[]),
                    description: Some(text_of(&d.title)),
                    slide: Slide::default(),
                    slot: None,
                    recipes: Vec::new(),
                    changed: false,
                    last_changed: 0,
                });
            }
        }
    }
}
/// An advancement's title or description: a whole component (ComponentSerialization.CODEC),
/// with its siblings and styles, as a plugin's `{"text":"","extra":[...]}` needs.
pub(super) fn text_of(v: &Value) -> Text {
    horizon_client::scoreboard::comp_text(v)
}

include!("world_view.rs");
include!("entity_views.rs");
include!("awarding.rs");
include!("triggers.rs");
include!("toasts.rs");

#[cfg(test)]
mod structure_tag_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod random_chance_command_tests {
    use super::*;
    use crate::game::commands::Target;
    use horizon_core::nbt::Tag;
    #[test]
    #[ignore = "daily"]
    fn registered_named_random_chance_uses_real_source_and_world_draws() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();
        game.set_allow_commands(true);

        let dir = std::env::temp_dir().join(format!("horizon-h122-unit-{}", std::process::id()));
        assert!(!dir.exists());
        let pack = dir.join("datapacks/chance");
        let folder = pack.join("data/h122/predicate");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(pack.join("pack.mcmeta"),r#"{"pack":{"description":"Chance","pack_format":121,"min_format":[121,0],"max_format":[121,0]}}"#).unwrap();
        let function = pack.join("data/h122/function");
        std::fs::create_dir_all(&function).unwrap();
        std::fs::write(
            function.join("admit.mcfunction"),
            "scoreboard players set pack h122 17\n",
        )
        .unwrap();
        let rows: Vec<Value> =
            include_str!("../../../../../../docs/parity/random-chance-seeded.jsonl")
                .lines()
                .map(|s| serde_json::from_str(s).unwrap())
                .collect();
        for row in &rows {
            std::fs::write(
                folder.join(format!("case_{}.json", row["case"])),
                row["input"].to_string(),
            )
            .unwrap();
        }
        std::fs::write(folder.join("pig.json"),r#"{"type":"minecraft:entity_properties","entity":"this","predicate":{"minecraft:entity_type":"minecraft:pig"}}"#).unwrap();
        game.world_root = dir.clone();
        game.reload_datapacks(false, &[]).unwrap();
        assert!(game.run_command("scoreboard objectives add h122 dummy"));
        assert!(game.run_command("function h122:admit"));
        assert_eq!(game.score.board.score("pack", "h122").unwrap().value, 17);
        let tag = Tag::compound([
            ("id", Tag::String("minecraft:pig".into())),
            ("UUID", Tag::IntArray(vec![122, 0, 0, 1])),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(4.5_f64.to_bits()),
                    Tag::Double(200.0_f64.to_bits()),
                    Tag::Double(4.5_f64.to_bits()),
                ]),
            ),
            ("Health", Tag::Float(10_f32.to_bits())),
            ("NoAI", Tag::Byte(1)),
            ("NoGravity", Tag::Byte(1)),
        ]);
        let id = game.load_mob(tag, None).unwrap();
        assert_eq!(game.persist.uuids.get(&id), Some(&[122, 0, 0, 1]));
        assert_eq!(game.entity_view_of(Target::Mob(id)).kind, "minecraft:pig");
        let clock = game.world.game_time;
        assert!(game.run_command("execute as 0000007a-0000-0000-0000-000000000001 if predicate h122:pig run scoreboard players set identity h122 1"));
        assert_eq!(game.score.board.score("identity", "h122").unwrap().value, 1);
        for row in &rows {
            let seed = row["seed"].as_i64().unwrap();
            let name = format!("h122:case_{}", row["case"]);
            assert!(game.fns.store.predicates.contains_key(&name));
            game.world.random.set_seed(seed);
            game.run_command("scoreboard players set branch h122 -99");
            game.exec = Default::default();
            let source = game.player_source();
            game.execute_line(&format!("execute as 0000007a-0000-0000-0000-000000000001 if predicate {name} run scoreboard players set branch h122 1"),source).unwrap();
            assert_eq!(
                game.score.board.score("branch", "h122").unwrap().value,
                if row["result"].as_bool().unwrap() {
                    1
                } else {
                    -99
                },
                "{row}"
            );
            let continuation: Vec<i64> = (0..4).map(|_| game.world.random.next_long()).collect();
            let expected: Vec<i64> = row["continuation"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_i64().unwrap())
                .collect();
            assert_eq!(continuation, expected, "actual world RNG {row}");
        }
        assert_eq!(game.world.game_time, clock);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod custom_data_equipment_tests;
#[cfg(test)]
mod item_predicate_tests;
#[cfg(test)]
mod movement_predicate_tests;
#[cfg(test)]
mod slots_tests;
