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

pub(super) struct Toast {
    icon: ItemStack,
    frame: Frame,
    title: Text,
    description: Option<Text>,
    slide: Slide,
    /// `ToastInstance.firstSlotIndex`: the 32-pixel slot it stacks in once it
    /// leaves the queue.
    slot: Option<usize>,
    /// A `RecipeToast`: the crafting station and result of each display
    /// unlocked while it lasts (`recipeItems`); empty for an advancement.
    recipes: Vec<(String, ItemStack)>,
    /// `RecipeToast.changed` and `lastChanged`.
    changed: bool,
    last_changed: i64,
}
impl Toast {
    /// `RecipeToast.addOrUpdate` on a new toast.
    pub(super) fn recipe(items: Vec<(String, ItemStack)>) -> Self {
        Self {
            icon: ItemStack::new("minecraft:air", 0),
            frame: Frame::Task,
            title: Text::translate("recipe.toast.title", &[]),
            description: Some(Text::translate("recipe.toast.description", &[])),
            slide: Slide::default(),
            slot: None,
            recipes: items,
            changed: true,
            last_changed: 0,
        }
    }
    pub(super) fn is_recipe(&self) -> bool {
        !self.recipes.is_empty()
    }
    /// `RecipeToast.addItem`: more displays on a toast still queued or shown.
    pub(super) fn add_recipes(&mut self, items: Vec<(String, ItemStack)>) {
        self.recipes.extend(items);
        self.changed = true;
    }
    /// `Toast.update` with `fullyVisibleForMs`: whether it wants to be shown.
    fn wants_show(&mut self, fully_for: i64, multiplier: f64) -> bool {
        let time = 5000.0 * multiplier;
        if self.recipes.is_empty() {
            // AdvancementToast.
            return (fully_for as f64) < time;
        }
        if self.changed {
            self.last_changed = fully_for;
            self.changed = false;
        }
        ((fully_for - self.last_changed) as f64) < time
    }
    /// `RecipeToast.displayedRecipeIndex`: the displays take turns over the
    /// toast's display time.
    fn displayed_recipe(&self, fully_for: i64, multiplier: f64) -> usize {
        let n = self.recipes.len() as f64;
        (fully_for as f64 / (5000.0 * multiplier / n).max(1.0) % n) as usize
    }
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
/// The game's world for predicates.
struct View<'a, 'g>(&'a Game<'g>);
impl adv::World for View<'_, '_> {
    fn predicate(&self, id: &str) -> Option<&Value> {
        self.0.fns.store.predicates.get(id)
    }
    /// The entity a relation names (`TargetedEntityPredicate`): the local
    /// player with every fact a player predicate may read, or a live mob by
    /// id. The view names its own target rather than expanding it, so a
    /// target pair that points at each other cannot recurse.
    fn entity_view(&self, who: Who) -> Option<EntityView> {
        use super::commands::Target;
        match who {
            Who::Player => self.0.player.as_ref().map(|_| {
                self.0
                    .entity_view_asking(Target::Player, adv::FactsAsked::ALL)
            }),
            Who::Mob(id) => self
                .0
                .mobs
                .iter()
                .find(|m| m.id == id)
                .map(|m| self.0.mob_entity(m)),
        }
    }
    fn dimension(&self) -> &str {
        self.0.dim.id()
    }
    /// `WeatherCheck.test`'s level queries, using dimension-aware effective levels.
    fn weather(&self) -> (bool, bool) {
        let (rain, thunder) = self.0.weather_levels(1.0);
        (f64::from(rain) > 0.2, f64::from(thunder) > 0.9)
    }
    fn clock_time(&self, clock: &str) -> Option<i64> {
        Some(self.0.command_clock_time(clock))
    }
    fn int_providers(&self) -> Option<&HashMap<String, Value>> {
        let game = self.0;
        world_providers!(game).registry("minecraft:context_int_provider")
    }
    fn biome(&self, p: [i32; 3]) -> String {
        self.0
            .world
            .chunks
            .get(&(p[0] >> 4, p[2] >> 4))
            .map(|c| {
                self.0
                    .res
                    .biomes()
                    .get(c.biome(p[0], p[1], p[2]))
                    .name
                    .clone()
            })
            .unwrap_or_default()
    }
    fn structures(&self, p: [i32; 3]) -> Vec<String> {
        self.0.structures_at(p)
    }
    fn block(&self, p: [i32; 3]) -> (String, BTreeMap<String, String>) {
        let state = self.0.world.block(p[0], p[1], p[2]);
        let name = self.0.res.facts().get(state).name.to_string();
        let props = self
            .0
            .pack
            .assets
            .registry
            .state(state)
            .map(|s| {
                s.properties
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        (name, props)
    }
    fn block_property_values(&self, block: &str, property: &str) -> Option<Vec<String>> {
        let values = self.0.pack.assets.registry.property_values(block, property);
        (!values.is_empty()).then(|| values.into_iter().map(str::to_owned).collect())
    }
    fn fluid(&self, p: [i32; 3]) -> Option<String> {
        let loaded = self.0.world.is_loaded_at(p[0], p[1], p[2]);
        loaded.then(|| self.0.fluid_state(p).0)
    }
    fn fluid_properties(&self, p: [i32; 3]) -> BTreeMap<String, String> {
        let (_, properties) = self.0.fluid_state(p);
        properties
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect()
    }
    /// `Level.canSeeSky`: sky light 15 at the position, whatever stands
    /// above it, as `MobWorld` reads it for the spawn rules.
    fn can_see_sky(&self, p: [i32; 3]) -> bool {
        self.0.mob_world_base(&[]).can_see_sky(p[0], p[1], p[2])
    }
    fn light(&self, p: [i32; 3]) -> i32 {
        let l = self.0.world.light(p[0], p[1], p[2]);
        i32::from((l >> 4).max(l & 15))
    }
    /// `CampfireBlock.isSmokeyPos`: share the beehive smoke test.
    fn smokey(&self, p: [i32; 3]) -> bool {
        self.0.smokey_at(p)
    }
    fn block_entity_nbt(&self, p: [i32; 3]) -> Option<horizon_core::nbt::Tag> {
        self.0.block_entity_nbt(p)
    }
    fn item_prototype(&self, item: &str) -> Option<horizon_core::nbt::Tag> {
        let prototype = self.0.items().component_defaults.get(item)?;
        Some(horizon_core::nbt::Tag::Compound(prototype.clone()))
    }
    fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool {
        // The world's packs' tags over the game's own, as the server's
        // registries bind them (`TagLoader.loadTagsForExistingRegistries`).
        if let Some(tags) = self
            .0
            .world_tables
            .as_ref()
            .and_then(|t| t.pack_tags.get(registry))
        {
            return tags.get(tag).is_some_and(|t| t.contains(id));
        }
        let items = self.0.items();
        match registry {
            "item" => items.item_in_tag(tag, id),
            "fluid" => items.fluid_in_tag(tag, id),
            "block" => items.block_in_tag(tag, id),
            "entity_type" => self.0.entity_type_is(tag, id),
            "worldgen/biome" => self.0.res.mob_data().biome_has(tag, id),
            "worldgen/structure" => vanilla_structure_tags(&self.0.options.resources)
                .get(tag)
                .is_some_and(|t| t.contains(id)),
            "damage_type" => self
                .0
                .health_resources
                .damage
                .id(id)
                .is_some_and(|source| self.0.health_resources.damage.in_tag(source, tag)),
            // The registries only a predicate names (trims, attributes, enchantments):
            // read from the packs' files, as the commands do.
            _ => {
                let mut tags = self
                    .0
                    .fns
                    .predicate_tags
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(members) = tags.get(registry).and_then(|tags| tags.get(tag)) {
                    return members.contains(id);
                }
                let members: std::collections::HashSet<_> = self
                    .0
                    .tag_entries(registry, tag)
                    .iter()
                    .map(|member| adv::full(member).into_owned())
                    .collect();
                let found = members.contains(id);
                tags.entry(registry.to_owned())
                    .or_default()
                    .insert(tag.to_owned(), members);
                found
            }
        }
    }
}
/// Predicate world view scoped to a single `trigger_criteria` evaluation: caches
/// repeated biome and structure queries at the same block position (e.g. the 50+
/// biome criteria of `minecraft:location` / `adventuring_time`) without allocating.
struct CachedView<'a, 'g> {
    game: &'a Game<'g>,
    biome: std::cell::Cell<Option<([i32; 3], &'a str)>>,
    structures: std::cell::RefCell<Option<([i32; 3], Vec<String>)>>,
}
impl<'a, 'g> CachedView<'a, 'g> {
    fn new(game: &'a Game<'g>) -> Self {
        Self {
            game,
            biome: std::cell::Cell::new(None),
            structures: std::cell::RefCell::new(None),
        }
    }
    fn biome_str(&self, p: [i32; 3]) -> &'a str {
        if let Some((cached_pos, name)) = self.biome.get()
            && cached_pos == p
        {
            return name;
        }
        let name = self
            .game
            .world
            .chunks
            .get(&(p[0] >> 4, p[2] >> 4))
            .map(|c| {
                self.game
                    .res
                    .biomes()
                    .get(c.biome(p[0], p[1], p[2]))
                    .name
                    .as_str()
            })
            .unwrap_or("");
        self.biome.set(Some((p, name)));
        name
    }
}
impl adv::World for CachedView<'_, '_> {
    fn predicate(&self, id: &str) -> Option<&Value> {
        self.game.fns.store.predicates.get(id)
    }
    fn dimension(&self) -> &str {
        self.game.dim.id()
    }
    fn weather(&self) -> (bool, bool) {
        View(self.game).weather()
    }
    fn clock_time(&self, clock: &str) -> Option<i64> {
        View(self.game).clock_time(clock)
    }
    fn int_providers(&self) -> Option<&HashMap<String, Value>> {
        let game = self.game;
        world_providers!(game).registry("minecraft:context_int_provider")
    }
    fn biome(&self, p: [i32; 3]) -> String {
        self.biome_str(p).to_owned()
    }
    fn check_biome(&self, p: [i32; 3], f: &mut dyn FnMut(&str) -> bool) -> bool {
        f(self.biome_str(p))
    }
    fn structures(&self, p: [i32; 3]) -> Vec<String> {
        let mut cache = self.structures.borrow_mut();
        if let Some((cached_pos, list)) = cache.as_ref()
            && *cached_pos == p
        {
            return list.clone();
        }
        let list = self.game.structures_at(p);
        *cache = Some((p, list.clone()));
        list
    }
    fn any_structure(&self, p: [i32; 3], f: &mut dyn FnMut(&str) -> bool) -> bool {
        let hit = self
            .structures
            .borrow()
            .as_ref()
            .is_some_and(|(cached_pos, _)| *cached_pos == p);
        if !hit {
            *self.structures.borrow_mut() = Some((p, self.game.structures_at(p)));
        }
        let cache = self.structures.borrow();
        let Some((_, list)) = cache.as_ref() else {
            return false;
        };
        list.iter().any(|s| f(s))
    }
    fn block(&self, p: [i32; 3]) -> (String, BTreeMap<String, String>) {
        View(self.game).block(p)
    }
    fn block_property_values(&self, block: &str, property: &str) -> Option<Vec<String>> {
        View(self.game).block_property_values(block, property)
    }
    fn fluid(&self, p: [i32; 3]) -> Option<String> {
        View(self.game).fluid(p)
    }
    fn fluid_properties(&self, p: [i32; 3]) -> BTreeMap<String, String> {
        View(self.game).fluid_properties(p)
    }
    fn can_see_sky(&self, p: [i32; 3]) -> bool {
        View(self.game).can_see_sky(p)
    }
    fn light(&self, p: [i32; 3]) -> i32 {
        View(self.game).light(p)
    }
    fn smokey(&self, p: [i32; 3]) -> bool {
        View(self.game).smokey(p)
    }
    fn block_entity_nbt(&self, p: [i32; 3]) -> Option<horizon_core::nbt::Tag> {
        View(self.game).block_entity_nbt(p)
    }
    fn item_prototype(&self, item: &str) -> Option<horizon_core::nbt::Tag> {
        View(self.game).item_prototype(item)
    }
    fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool {
        View(self.game).in_tag(registry, tag, id)
    }
}
type Tags = std::collections::HashMap<String, std::collections::HashSet<String>>;
/// The game's own `worldgen/structure` tags (a world without data packs has
/// no `WorldTables` to hold them), loaded once for the resource root first
/// asked for.
fn vanilla_structure_tags(root: &std::path::Path) -> &'static Tags {
    static TAGS: std::sync::OnceLock<Tags> = std::sync::OnceLock::new();
    TAGS.get_or_init(|| {
        horizon_client::items::load_tags(
            root,
            "worldgen/structure",
            &horizon_world::loot::PackOverlay::NONE,
        )
        .unwrap_or_default()
    })
}
fn now_text() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as i64;
    adv::date_text(secs)
}
impl Game<'_> {
    /// `ItemPredicate.test` (the `item_filter` of a filtered item modifier).
    pub(super) fn loot_item_filter(&self, predicate: &Value, s: &ItemStack) -> bool {
        adv::item(
            predicate,
            &item_view(s, &self.items().component_defaults),
            &View(self),
        )
    }
    /// `BaseContainerBlockEntity.canOpen`: whether the `lock` of the block
    /// entity at `key` keeps a player with this main hand out (`LockCode`).
    pub(super) fn container_locked_for(
        &self,
        key: (i32, i32, i32),
        spectator: bool,
        hand: Option<&ItemStack>,
    ) -> bool {
        let Some(lock) = self.world.block_lock(key) else {
            return false;
        };
        let lock = horizon_client::item_render::tag_json(lock);
        let hand = hand.map(|s| item_view(s, &self.items().component_defaults));
        !adv::can_unlock(&lock, spectator, hand.as_ref(), &View(self))
    }
}
/// `MinMaxBounds.Doubles.matchesSqr`: `sqr` against the bounds squared
/// (a missing one matches anything).
fn matches_sqr(v: &Value, sqr: f64) -> bool {
    let (min, max) = match v {
        Value::Null => (None, None),
        Value::Number(n) => (n.as_f64(), n.as_f64()),
        Value::Object(o) => (
            o.get("min").and_then(Value::as_f64),
            o.get("max").and_then(Value::as_f64),
        ),
        _ => return false,
    };
    !min.is_some_and(|m| m * m > sqr) && !max.is_some_and(|m| m * m < sqr)
}
pub(super) fn item_view(
    s: &ItemStack,
    defaults: &std::collections::HashMap<String, horizon_core::nbt::Compound>,
) -> ItemView {
    let prototype = defaults.get(&*s.item);
    ItemView::of(
        s,
        prototype.map(|c| horizon_core::nbt::Tag::Compound(c.clone())),
    )
}
/// An item in a numbered slot, with the stack's custom data so
/// `ItemPredicate`'s `custom_data` tests as it does on mob equipment.
pub(super) fn slot_item_view(
    s: &ItemStack,
    defaults: &std::collections::HashMap<String, horizon_core::nbt::Compound>,
) -> ItemView {
    let mut view = item_view(s, defaults);
    view.custom_data = Some(horizon_core::nbt::Tag::Compound(
        s.custom_data().cloned().unwrap_or_default(),
    ));
    view
}
/// `ItemStack.EMPTY` as predicates see it: item `minecraft:air`, count 0.
pub(super) fn empty_item_view() -> ItemView {
    ItemView {
        id: "minecraft:air".into(),
        // No custom data, as a known fact: `custom_data` predicates test it.
        custom_data: Some(horizon_core::nbt::Tag::Compound(Default::default())),
        ..Default::default()
    }
}
/// `Player.getSlot` for the slots this view can supply: the main inventory
/// (0..36), the equipment slots (98, 99, 100..103, 105, 106), the carried
/// stack (499) and the inventory menu's 2x2 crafting grid (500..504). The
/// ender chest (200..227) and an open table's 3x3 grid are not projected.
pub(super) fn player_slot_map(
    inventory: &[Option<ItemStack>],
    selected: usize,
    armor: &[Option<ItemStack>; 4],
    offhand: &Option<ItemStack>,
    carried: &Option<ItemStack>,
    craft_grid: &[Option<ItemStack>],
    craft_size: usize,
    defaults: &std::collections::HashMap<String, horizon_core::nbt::Compound>,
) -> BTreeMap<i32, ItemView> {
    let mut slots = BTreeMap::new();
    let empty = empty_item_view;
    let slot = |s: &ItemStack| slot_item_view(s, defaults);
    for (i, stack) in inventory.iter().take(36).enumerate() {
        slots.insert(i as i32, stack.as_ref().map_or_else(empty, slot));
    }
    let held = inventory.get(selected).and_then(Option::as_ref);
    let mut put = |id: i32, stack: Option<&ItemStack>| {
        slots.insert(id, stack.map_or_else(empty, slot));
    };
    put(98, held);
    put(99, offhand.as_ref());
    put(100, armor[3].as_ref());
    put(101, armor[2].as_ref());
    put(102, armor[1].as_ref());
    put(103, armor[0].as_ref());
    put(105, None);
    put(106, None);
    put(499, carried.as_ref());
    if craft_size == 2 {
        for i in 0..4 {
            put(500 + i, craft_grid.get(i as usize).and_then(Option::as_ref));
        }
    }
    slots
}
/// What a player holds and wears, in the order `EntityView::equipment` keeps:
/// the hands, then head to feet. An empty slot holds `ItemStack.EMPTY`
/// (`LivingEntity.getItemBySlot`), which a predicate can ask for.
fn worn_views(
    held: Option<&ItemStack>,
    offhand: Option<&ItemStack>,
    armor: &[Option<ItemStack>; 4],
    defaults: &std::collections::HashMap<String, horizon_core::nbt::Compound>,
) -> [Option<ItemView>; 7] {
    let mut views: [Option<ItemView>; 7] = Default::default();
    let worn = armor.iter().map(Option::as_ref);
    for (view, stack) in views
        .iter_mut()
        .zip([held, offhand].into_iter().chain(worn))
    {
        let stack = stack.map_or_else(empty_item_view, |s| item_view(s, defaults));
        *view = Some(stack);
    }
    views
}
/// A player's body slot, `EntityView::equipment`'s last, as [`worn_views`] shows the others.
fn body_view(
    equipment: &horizon_items::equipment::Equipment,
    defaults: &std::collections::HashMap<String, horizon_core::nbt::Compound>,
) -> ItemView {
    equipment
        .get(horizon_items::equipment::BODY)
        .map_or_else(empty_item_view, |s| item_view(s, defaults))
}
/// A player's active effects as `EntityPredicate` sees them.
fn effect_views(effects: &horizon_client::effects::PlayerEffects) -> Vec<adv::EffectView> {
    let view = |e: &horizon_client::effects::EffectInstance| adv::EffectView {
        id: horizon_client::brewing::namespaced(e.id).to_owned(),
        amplifier: e.amplifier,
        duration: e.duration,
        ambient: e.ambient,
        visible: e.visible,
    };
    effects.list.iter().map(view).collect()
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
    pub(super) fn load_advancements(&mut self) {
        if self.adv.loaded || self.remote.is_some() || self.no_player_here() {
            return;
        }
        self.adv.loaded = true;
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
        self.sync_advancement_registries();
        // `PlayerAdvancements.checkForAutomaticTriggers` grants the rewards of advancements with
        // no criteria, but `Advancement.CRITERIA_CODEC` refuses such a file, so no loaded tree
        // has one (`advancements::parse`).
    }
    pub(super) fn save_advancements(&self) {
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
        if let Err(e) = super::stats::write_player_json(&path, &json) {
            log::warn!("{e}");
        }
    }
    /// The predicate view of a command target, with what it rides (`Entity.getVehicle`).
    pub(super) fn entity_view_of(&self, t: super::commands::Target) -> EntityView {
        self.mounted_view_of(t, true, true)
    }
    /// [`Self::entity_view_of`] with its vehicle and its passengers only where they are asked
    /// for: every one of a vehicle's passengers would read all the others.
    fn mounted_view_of(
        &self,
        t: super::commands::Target,
        vehicle: bool,
        passengers: bool,
    ) -> EntityView {
        let mut view = self.unmounted_view_of(t, passengers);
        if vehicle && let Some(vehicle) = self.passenger_vehicle_target(t) {
            let vehicle = self.mounted_view_of(vehicle, true, passengers);
            if !vehicle.kind.is_empty() {
                view.vehicle = Some(Box::new(vehicle));
            }
        }
        view
    }
    /// [`Self::entity_view_of`] without the vehicle, which a passenger's view leaves out: its
    /// vehicle is the entity whose passengers are being read.
    fn unmounted_view_of(&self, t: super::commands::Target, passengers: bool) -> EntityView {
        use super::commands::Target;
        let mut view = match t {
            Target::Player => self.player_snapshot(true, true, false),
            Target::Mob(id) => self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .map(|m| self.mob_entity(m))
                .unwrap_or_default(),
            // A server's player: what its last `ServerboundPlayerInputPacket`
            // held (shift 32) and its game mode.
            Target::Guest(conn) if self.command_guest(conn).is_some() => {
                let g = self.command_guest(conn).expect("checked");
                // The server's own body of the player, for the `EntityFlagsPredicate` reads it answers:
                // `isOnFire` (its fire ticks: players are not fire immune), `isSwimming` (the shared flag
                // `updateSwimming` sets) and `isInWater` (`wasTouchingWater`).
                let body = g.motion.as_deref();
                let defaults = &self.items().component_defaults;
                // While their turn is open, or was cut short, the record holds an outer
                // player's belongings (`enter_guest_at`): none are shown for theirs.
                let own = !self.lan_guest_swaps.contains(&conn)
                    && !self.lan_interrupted_turns.contains(&conn);
                let (equipment, effects, slots) = if own {
                    let mut equipment = worn_views(
                        g.inventory.get(g.selected).and_then(Option::as_ref),
                        g.offhand.as_ref(),
                        &g.armor,
                        defaults,
                    );
                    equipment[6] = Some(body_view(&g.equipment, defaults));
                    (
                        equipment,
                        effect_views(&g.effects),
                        player_slot_map(
                            &g.inventory,
                            g.selected,
                            &g.armor,
                            &g.offhand,
                            &g.carried,
                            &g.craft_grid,
                            2,
                            defaults,
                        ),
                    )
                } else {
                    Default::default()
                };
                EntityView {
                    kind: self.target_type(t),
                    position: g.position,
                    on_fire: body.is_some_and(|p| p.fire_ticks > 0),
                    sneaking: g.sneaking,
                    input: adv::InputView::from_flags(g.input),
                    sprinting: g.sprinting,
                    swimming: body.is_some_and(|p| p.swimming),
                    // `Abilities.flying`: the guest's own, as the client's toggle and the mods left it (the
                    // body's copy catches up only at its next turn).
                    flying: g.abilities.flying,
                    // `Entity.onGround`, as the player's last move set it.
                    on_ground: g.on_ground,
                    in_water: body.is_some_and(|p| p.fluids.was_touching_water),
                    fall_flying: g.fall_flying,
                    tick_count: Some(g.ticks as i32),
                    team: self
                        .score
                        .board
                        .players_team(&g.name)
                        .map(|t| t.name.clone()),
                    gamemode: Some(
                        match g.game_mode {
                            1 => "creative",
                            2 => "adventure",
                            3 => "spectator",
                            _ => "survival",
                        }
                        .to_owned(),
                    ),
                    equipment,
                    effects,
                    slots,
                    ..EntityView::default()
                }
            }
            other => self.object_entity(other),
        };
        if passengers && let Some(id) = super::native_entities::target_id(t) {
            view.passengers = self.passenger_views(id);
        }
        view.entity_tags = Some(self.tags_of(t).into_iter().collect());
        view.custom_data = self.custom_data_of(t);
        view
    }
    /// A `ContextAwarePredicate` for `this` at `origin`.
    pub(super) fn conditions_hold(
        &self,
        v: &Value,
        this: Option<&EntityView>,
        origin: [f64; 3],
    ) -> bool {
        adv::conditions(
            v,
            &adv::Entities {
                this,
                origin,
                tool: None,
                block_pos: None,
            },
            &View(self),
        )
    }
    /// `ExecuteCommand.checkCustomPredicate`: no seed/sequence override;
    /// reached literal chance leaves use this active level's random source.
    pub(super) fn command_conditions_hold(
        &mut self,
        v: &Value,
        this: Option<&EntityView>,
        origin: [f64; 3],
    ) -> bool {
        let ctx = adv::Entities {
            this,
            origin,
            tool: None,
            block_pos: None,
        };
        // An invalid reference anywhere fails the whole tree, even under an inversion.
        if !adv::references_valid(v, &View(self)) {
            return false;
        }
        adv::conditions_with(v, &ctx, &mut |leaf, ctx| {
            adv::literal_random_chance(leaf, &mut || self.world.random.next_float())
                .unwrap_or_else(|| adv::conditions(leaf, ctx, &View(self)))
        })
    }
    /// [`Self::entity_view_of`] for testing `predicate` (a predicate, a list
    /// of conditions or an item modifier): the player with the level,
    /// statistics, advancements and recipes it may ask for, the entity with
    /// its vehicle and passengers likewise, and nothing copied when it asks
    /// for none.
    pub(super) fn entity_view_asked(
        &self,
        t: super::commands::Target,
        predicate: &Value,
    ) -> EntityView {
        self.entity_view_asking(t, adv::facts_asked_in(predicate))
    }
    /// [`Self::entity_view_asked`] with the entity's saved compound when `predicate` may test
    /// `nbt` (`NbtPredicate.getEntityTagToCompare`), which takes `&mut self` to build.
    pub(super) fn command_entity_view(
        &mut self,
        t: super::commands::Target,
        predicate: &Value,
    ) -> EntityView {
        let mut view = self.entity_view_asked(t, predicate);
        if adv::nbt_asked_in(predicate) {
            view.nbt = self.command_target_nbt(t);
        }
        view
    }
    /// [`Self::entity_view_of`] with the player's records, the vehicle and the
    /// passengers `asked` names.
    pub(super) fn entity_view_asking(
        &self,
        t: super::commands::Target,
        asked: adv::FactsAsked,
    ) -> EntityView {
        use super::commands::Target;
        let mut view = self.mounted_view_of(t, asked.vehicle, asked.passengers);
        match t {
            Target::Player => view.player_facts = self.player_facts(asked),
            Target::Guest(conn) => view.player_facts = self.guest_facts(conn, asked),
            _ => {}
        }
        view
    }
    /// [`Self::player_facts`] of a server's player who is not in place
    /// (selectors leave out the one in place): its own records, kept on the
    /// hub while another acts.
    fn guest_facts(&self, conn: u32, asked: adv::FactsAsked) -> adv::PlayerFacts {
        let Some(host) = self.lan.as_ref() else {
            return adv::PlayerFacts::default();
        };
        let Some(g) = host
            .hub
            .guest(conn)
            .filter(|_| self.lan_acting != Some(conn))
        else {
            return adv::PlayerFacts::default();
        };
        let stats = (host.play.get(&conn).map(|p| &p.stats)).filter(|s| s.loaded);
        adv::PlayerFacts {
            level: asked.level.then_some(g.xp_level),
            // The guest's food as last written back from its body.
            food: Some((g.food, g.saturation)),
            stats: stats.filter(|_| asked.stats).map(|s| s.merged_values()),
            advancements: asked
                .advancements
                .then(|| (self.adv.tree.clone(), g.advancements.clone())),
            recipes: asked.recipes.then(|| g.recipe_book.recipes.clone()),
        }
    }
    /// The player's active effects as `EntityPredicate` sees them, at this
    /// moment. A hurt stashes these with its view so a predicate requiring
    /// an effect the hit applies only afterwards (a shulker bullet's
    /// levitation) does not grant on that hit: the trigger belongs inside
    /// `hurtServer`, before the post-hit effects.
    pub(in crate::game) fn player_effect_views(&self) -> Vec<adv::EffectView> {
        effect_views(&self.potions.effects)
    }
    /// [`Self::player_entity_looking`] for `trigger`'s criteria: what the player
    /// looks at, and its level, statistics, advancements and recipes, only
    /// when one of them may ask (a ray against every entity and copies of
    /// the player's records otherwise), and its compound only when one of
    /// them may test `nbt`.
    pub(super) fn player_entity_for(&mut self, trigger: &str) -> EntityView {
        let mut me = self.player_entity_for_any(&[trigger]);
        if self.adv.tree.may_test_nbt(trigger) {
            me.nbt = self.player_nbt();
        }
        me
    }
    /// [`Self::player_entity_for`] for the criteria of several triggers,
    /// without the player's compound (building it needs `&mut self`).
    pub(super) fn player_entity_for_any(&self, triggers: &[&str]) -> EntityView {
        let tree = &self.adv.tree;
        let mut me = self.player_entity_looking(
            triggers.iter().any(|t| tree.may_look(t)),
            triggers.iter().any(|t| tree.may_test_slots(t)),
        );
        let asked = (triggers.iter()).fold(adv::FactsAsked::default(), |all, t| {
            all.or(tree.player_facts_asked(t))
        });
        me.player_facts = self.player_facts(asked);
        if triggers.iter().any(|t| tree.may_test_scores(t)) {
            me.scores = Some(self.known_scores(super::commands::Target::Player));
        }
        me
    }
    /// `Scoreboard.getPlayerScoreInfo` of `t` for every objective, for
    /// `EntityHasScoreCondition`: its holder is the player's name or the
    /// entity's UUID text, as `/scoreboard` writes it. An entity that was
    /// never given a UUID has no scores under any holder.
    pub(in crate::game) fn known_scores(
        &self,
        t: super::commands::Target,
    ) -> BTreeMap<String, i32> {
        use super::commands::Target;
        let holder = match t {
            Target::Player => Some(self.acting_player_name().to_owned()),
            Target::Mob(id) => self
                .try_known_resident_entity_uuid_at(self.dim.key(), id)
                .or_else(|| self.persist.uuids.get(&id).copied())
                .map(horizon_client::save::uuid_text),
            _ => None,
        };
        holder.map_or_else(BTreeMap::new, |holder| self.holder_scores(&holder))
    }
    /// The score `holder` has in each objective that has one.
    pub(in crate::game) fn holder_scores(&self, holder: &str) -> BTreeMap<String, i32> {
        let scores = self.score.board.holder_scores(holder).into_iter();
        scores
            .map(|(objective, value)| (objective.name.clone(), value))
            .collect()
    }
    /// The player's level, statistics, advancements and recipes that
    /// `asked` names, and its food, for `PlayerPredicate`; records not
    /// loaded stay `None`.
    fn player_facts(&self, asked: adv::FactsAsked) -> adv::PlayerFacts {
        let Some(p) = self.player.as_ref() else {
            return adv::PlayerFacts::default();
        };
        adv::PlayerFacts {
            level: asked.level.then_some(self.experience.level),
            // `ServerPlayer.getFoodData`, read by every player predicate:
            // two numbers, so always filled.
            food: Some((p.health.food.food, p.health.food.saturation)),
            stats: (asked.stats && self.stats.loaded).then(|| self.stats.merged_values()),
            advancements: (asked.advancements && self.adv.loaded)
                .then(|| (self.adv.tree.clone(), self.adv.progress.clone())),
            recipes: asked
                .recipes
                .then(|| self.level.recipe_book.recipes.clone()),
        }
    }
    /// The player as predicates see it, with what it looks at when `looking`
    /// and its numbered slots when a criterion may ask.
    pub(super) fn player_entity_looking(&self, looking: bool, slots_asked: bool) -> EntityView {
        self.player_snapshot(looking, slots_asked, true)
    }
    /// [`Self::player_entity_looking`], with its vehicle only when `mounted`.
    fn player_snapshot(&self, looking: bool, slots_asked: bool, mounted: bool) -> EntityView {
        use super::commands::Target;
        let Some(p) = self.player.as_ref() else {
            return EntityView::default();
        };
        let defaults = &self.items().component_defaults;
        let mut eq = worn_views(self.held(), self.offhand.as_ref(), &self.armor, defaults);
        eq[6] = Some(body_view(&self.equipment, defaults));
        let vehicle = self.riding.and_then(|id| {
            if !mounted {
                return None;
            }
            self.mobs
                .iter()
                .find(|m| m.id == id)
                .map(|m| Box::new(self.mob_entity(m)))
                .or_else(|| {
                    self.boats
                        .iter()
                        .find(|b| b.id == id)
                        .map(|b| Box::new(self.object_entity(Target::Boat(b.id))))
                })
                .or_else(|| {
                    let cart = self.carts.iter().find(|c| c.id == id)?;
                    Some(Box::new(self.object_entity(Target::Cart(cart.id))))
                })
        });
        let slots = slots_asked.then(|| {
            player_slot_map(
                &self.inventory,
                self.selected,
                &self.armor,
                &self.offhand,
                &self.carried,
                &self.craft_grid,
                self.craft_size,
                &self.items().component_defaults,
            )
        });
        let known = self.known_player_movement();
        EntityView {
            // `ServerPlayer.getKnownMovement`: what its client moved this
            // tick, or its vehicle's when it does not steer it.
            movement: Some(adv::MovementView {
                per_tick: [known.x, known.y, known.z],
                fall_distance: p.fall_distance,
            }),
            kind: "minecraft:player".into(),
            position: [p.position.x, p.position.y, p.position.z],
            // Entity.isOnFire on a server: remainingFireTicks (players aren't fire immune).
            on_fire: p.fire_ticks > 0,
            sneaking: p.pose == horizon_client::pose::Pose::Crouching,
            // Input: the held keys, as `ServerboundPlayerInputPacket` sends
            // them (`Input.shift` being the sneak key).
            input: self.player_input(),
            sprinting: p.sprinting,
            swimming: p.pose == horizon_client::pose::Pose::Swimming,
            flying: p.flying,
            on_ground: p.ground.on_ground,
            supporting_block: p.ground.supporting_block.map(|b| [b.x, b.y, b.z]),
            in_water: p.fluids.was_touching_water,
            fall_flying: p.fall_flying,
            tick_count: Some(p.health.tick_count),
            equipment: eq,
            slots: slots.unwrap_or_default(),
            vehicle,
            effects: self.player_effect_views(),
            gamemode: Some(self.mode.name().to_owned()),
            team: self.player_team().map(|t| t.name.clone()),
            entity_tags: Some(
                self.tags_of(super::commands::Target::Player)
                    .into_iter()
                    .collect(),
            ),
            custom_data: self.custom_data_of(super::commands::Target::Player),
            // Vanilla looks for it inside PlayerPredicate.matches whatever the
            // trigger; skipped for a trigger whose criteria can't ask.
            looking_at: looking
                .then(|| self.looking_at_entity().map(Box::new))
                .flatten(),
            ..Default::default()
        }
    }
    /// The acting player's held inputs: the window player's held keys, or
    /// the acting guest's client-input flags while a guest acts (the keys
    /// left behind then hold only the guest's sneak, `turns.rs`).
    fn player_input(&self) -> adv::InputView {
        if let Some(conn) = self.lan_acting
            && let Some(host) = self.lan.as_ref()
            && let Some(g) = host.hub.guests.iter().find(|g| g.conn == conn)
        {
            return adv::InputView::from_flags(g.input);
        }
        adv::InputView {
            forward: self.keys.held(Action::Forward),
            backward: self.keys.held(Action::Back),
            left: self.keys.held(Action::Left),
            right: self.keys.held(Action::Right),
            jump: self.keys.held(Action::Jump),
            shift: self.keys.held(Action::Sneak),
            sprint: self.keys.held(Action::Sprint),
        }
    }
    /// The player as a passenger of the vehicle `id` (`Entity.getPassengers`), without what it
    /// looks at.
    fn rider_entity(&self, id: u32, slots_asked: bool) -> Option<EntityView> {
        self.player.as_ref().filter(|_| self.riding == Some(id))?;
        Some(self.player_snapshot(false, slots_asked, false))
    }
    /// The known movement of the player that sits first on `vehicle`
    /// (`getControllingPassenger() instanceof Player`): the acting player's,
    /// or that guest's. None when a mob or nobody sits first.
    fn controlling_movement(&self, vehicle: u32) -> Option<Vec3> {
        let &(_, first, player) = self.seated_passengers(vehicle).first()?;
        if !player {
            return None;
        }
        if first == self.lan_acting_entity.unwrap_or(0) {
            return Some(self.known_player_movement());
        }
        let guests = &self.lan.as_ref()?.hub.guests;
        let [x, y, z] = guests.find_entity(first as i32, |_| true)?.known_movement;
        Some(Vec3::new(x, y, z))
    }
    /// A boat as the predicates see it: its type, and its passengers (the
    /// mobs seated on it, then the player riding it). Its known movement is
    /// its driver's when a player drives it, else its own velocity
    /// (`Entity.getKnownMovement`).
    pub(super) fn boat_entity(&self, b: &super::boats::Boat) -> EntityView {
        let v = self.controlling_movement(b.id).unwrap_or(b.velocity);
        let movement = adv::MovementView {
            per_tick: [v.x, v.y, v.z],
            fall_distance: b.fall_distance,
        };
        EntityView {
            movement: Some(movement),
            kind: b.entity_type(),
            position: [b.position.x, b.position.y, b.position.z],
            on_ground: b.on_ground,
            supporting_block: b.support.supporting_block.map(|p| [p.x, p.y, p.z]),
            passengers: self
                .mobs
                .iter()
                .filter(|m| m.extra.mount == Some(b.id))
                .map(|m| self.mob_entity(m))
                .chain(self.rider_entity(b.id, false))
                .collect(),
            entity_tags: Some(
                self.tags_of(super::commands::Target::Boat(b.id))
                    .into_iter()
                    .collect(),
            ),
            custom_data: self.custom_data_of(super::commands::Target::Boat(b.id)),
            ..Default::default()
        }
    }
    /// A minecart as the predicates see it, with its passenger. A cart has no
    /// controlling passenger, so its known movement is its own velocity, which
    /// `OldMinecartBehavior.getKnownMovement` cuts to 0.4 along x and z.
    fn cart_entity(&self, c: &super::minecarts::Minecart) -> EntityView {
        let target = super::commands::Target::Cart(c.id);
        let limit = if self.minecart_improvements() {
            f64::INFINITY
        } else {
            0.4
        };
        let [x, z] = [c.velocity.x, c.velocity.z].map(|v| v.clamp(-limit, limit));
        EntityView {
            movement: Some(adv::MovementView {
                per_tick: [x, c.velocity.y, z],
                fall_distance: c.fall_distance,
            }),
            kind: self.target_type(target),
            position: [c.position.x, c.position.y, c.position.z],
            on_fire: self.cart_loaded_on_fire(c.id),
            on_ground: c.on_ground,
            in_water: c.in_water,
            tick_count: Some(c.tick_count),
            supporting_block: c.support.supporting_block.map(|p| [p.x, p.y, p.z]),
            passengers: self
                .mobs
                .iter()
                .filter(|m| m.extra.mount == Some(c.id))
                .map(|m| self.mob_entity(m))
                .chain(self.rider_entity(c.id, false))
                .collect(),
            entity_tags: Some(self.tags_of(target).into_iter().collect()),
            custom_data: self.custom_data_of(target),
            ..Default::default()
        }
    }
    /// A dropped item as the predicates see it.
    /// A projectile (an arrow, a thrown item, a fireball, a trident) as an
    /// entity predicate sees it: `kind` at `at`, with its compound from `nbt`
    /// (`NbtPredicate.getEntityTagToCompare`: the entity's `saveWithoutId`)
    /// only while a criterion may test `nbt`.
    pub(in crate::game) fn projectile_view(
        &mut self,
        kind: &str,
        at: Vec3,
        nbt: impl FnOnce(&mut Self) -> Option<horizon_core::nbt::Tag>,
    ) -> EntityView {
        let nbt = self.predicate_nbt(nbt);
        EntityView {
            kind: kind.into(),
            position: [at.x, at.y, at.z],
            nbt,
            ..Default::default()
        }
    }
    /// `nbt`'s compound for an entity predicate, made only while a criterion
    /// may test `nbt`.
    pub(in crate::game) fn predicate_nbt(
        &mut self,
        nbt: impl FnOnce(&mut Self) -> Option<horizon_core::nbt::Tag>,
    ) -> Option<horizon_core::nbt::Tag> {
        // The tree decides whether any criterion tests `nbt`: load it first,
        // or the first hit after joining finds it empty and skips the compound.
        self.load_advancements();
        if self.adv.tree.tests_nbt() {
            nbt(self)
        } else {
            None
        }
    }
    pub(super) fn item_entity_view(&self, e: &horizon_client::entities::ItemEntity) -> EntityView {
        EntityView {
            kind: "minecraft:item".into(),
            position: [e.position.x, e.position.y, e.position.z],
            on_ground: e.on_ground,
            supporting_block: e.support.supporting_block.map(|p| [p.x, p.y, p.z]),
            on_fire: e.fire_ticks > 0,
            in_water: e.was_touching_water,
            tick_count: Some(e.ticks as i32),
            entity_tags: Some(
                self.tags_of(super::commands::Target::Item(e.id))
                    .into_iter()
                    .collect(),
            ),
            custom_data: self.custom_data_of(super::commands::Target::Item(e.id)),
            ..Default::default()
        }
    }
    /// `Entity.get`: the mob's live custom-name component, type variants, colours
    /// and sound variant, alongside the other state the entity predicate asks for.
    pub(super) fn mob_entity(&self, m: &horizon_client::mobs::Mob) -> EntityView {
        // mainhand, offhand, head, chest, legs, feet. Built from the stored stacks, not
        // bare ids, so a removed or patched-over component on the held stack reads as
        // stored instead of as the item prototype (#25607 review).
        let defaults = &self.items().component_defaults;
        use horizon_client::mobs::finalize;
        let slot = |index: usize, id: Option<&str>| {
            finalize::item_stack(m, index)
                .map(|s| item_view(&s, defaults))
                .or_else(|| id.map(|id| item_view(&ItemStack::new(id, 1), defaults)))
        };
        let mut equipment: [Option<ItemView>; 7] = Default::default();
        equipment[0] = slot(finalize::MAINHAND, m.extra.main_hand_id());
        equipment[1] = slot(finalize::OFFHAND, m.extra.off_hand_id());
        equipment[2] = slot(finalize::HEAD, m.extra.head_id());
        equipment[3] = slot(
            finalize::CHEST,
            m.extra.slot_id(horizon_items::equipment::CHEST),
        );
        equipment[4] = slot(
            finalize::LEGS,
            m.extra.slot_id(horizon_items::equipment::LEGS),
        );
        equipment[5] = slot(
            finalize::FEET,
            m.extra.slot_id(horizon_items::equipment::FEET),
        );
        equipment[6] = m
            .extra
            .body_stack()
            .map(|s| item_view(s, &self.items().component_defaults));
        // Only the new snapshot is adopted; the existing view fields stay as
        // constructed above. Body and other view consumers stay unprojected.
        for (view, slot) in equipment[..6].iter_mut().zip([
            finalize::MAINHAND,
            finalize::OFFHAND,
            finalize::HEAD,
            finalize::CHEST,
            finalize::LEGS,
            finalize::FEET,
        ]) {
            if let Some(view) = view {
                let data = finalize::item_stack(m, slot)
                    .and_then(|stack| stack.custom_data().cloned())
                    .unwrap_or_default();
                view.custom_data = Some(horizon_core::nbt::Tag::Compound(data));
            }
        }
        // `LivingEntity.getItemBySlot`: an empty slot holds `ItemStack.EMPTY`.
        for view in &mut equipment {
            view.get_or_insert_with(empty_item_view);
        }
        // `LivingEntity.getSlot`: the hands, armour, body and saddle. The
        // view has all of them, so an empty one still counts as a real slot.
        let mut slots = BTreeMap::new();
        for (id, view) in [
            (98, &equipment[0]),
            (99, &equipment[1]),
            (100, &equipment[5]),
            (101, &equipment[4]),
            (102, &equipment[3]),
            (103, &equipment[2]),
            (105, &equipment[6]),
        ] {
            slots.insert(id, view.clone().unwrap_or_else(empty_item_view));
        }
        slots.insert(
            106,
            slot(
                horizon_items::equipment::SADDLE,
                m.extra.slot_id(horizon_items::equipment::SADDLE),
            )
            .unwrap_or_else(empty_item_view),
        );

        let passengers: Vec<EntityView> = self
            .mobs
            .iter()
            .filter(|r| r.extra.mount == Some(m.id))
            .map(|r| self.mob_entity(r))
            .chain(self.rider_entity(m.id, false))
            .collect();
        let nbt = self.adv.tree.tests_nbt().then(|| {
            let uuid = self.persist.uuids.get(&m.id).copied().unwrap_or_default();
            let raw = self.persist.raw.get(&m.id);
            let registry = Some(&self.pack.assets.registry);
            let mut tag = horizon_client::entity_nbt::mob_to_nbt(m, uuid, raw, registry, |other| {
                self.persist.uuid_of(other)
            });
            self.put_last_hurt_by_mob(m, &mut tag);
            let riders = passengers.iter().filter_map(|r| r.nbt.clone()).collect();
            super::persist::add_passengers(&mut tag, riders);
            tag
        });
        // `Entity.getKnownMovement`: a living mount a player controls takes
        // that player's movement, any other its own (`getDeltaMovement`). A
        // mob that is itself a passenger keeps no movement view here.
        let movement = m.extra.mount.is_none().then(|| {
            let controlled = m.alive() && horizon_client::mobs::equine::controlled(m);
            let v = controlled
                .then(|| self.controlling_movement(m.id))
                .flatten()
                .unwrap_or(m.velocity);
            adv::MovementView {
                per_tick: [v.x, v.y, v.z],
                fall_distance: m.fall_distance,
            }
        });
        EntityView {
            movement,
            kind: m.kind.id.clone(),
            position: [m.position.x, m.position.y, m.position.z],
            on_fire: m.is_on_fire_by_type(),
            sneaking: m.is_crouching(),
            baby: m.is_baby(),
            on_ground: m.on_ground,
            supporting_block: m.supporting,
            in_water: m.fluids.in_water,
            fall_flying: m.extra.fall_flying,
            tick_count: Some(m.age as i32),
            equipment,
            slots,
            // LivingEntity.getActiveEffectsMap supplies the active predicate instances.
            effects: m
                .extra
                .effects
                .iter()
                .map(|effect| adv::EffectView {
                    id: horizon_client::brewing::namespaced(effect.id).to_owned(),
                    amplifier: effect.amplifier,
                    duration: effect.duration,
                    ambient: m.extra.ambient_effects.contains(&effect.id),
                    visible: !m.extra.hidden_effects.contains(&effect.id),
                })
                .collect(),
            sheep_sheared: (m.species() == horizon_client::mobs::Species::Sheep)
                .then_some(m.extra.sheared),
            // `AbstractCubeMob.getSize`; 0 is this codebase's "not sized"
            // sentinel, so an unknown size fails instead of inventing one.
            cube_size: (m.extra.size > 0
                && matches!(
                    m.species(),
                    horizon_client::mobs::Species::Slime
                        | horizon_client::mobs::Species::MagmaCube
                        | horizon_client::mobs::Species::SulfurCube
                ))
            .then_some(m.extra.size),
            raider: horizon_client::mobs::raider::is_raider(m.species()).then(|| adv::RaiderView {
                has_raid: horizon_client::mobs::raider::in_raid(m)
                    || horizon_client::mobs::raider::state(m).is_some_and(|s| s.raided),
                is_captain: horizon_client::mobs::raider::is_captain(m),
            }),
            // `Villager.getVillagerData().type()` (also ZombieVillager's
            // implicit `minecraft:villager/variant` component).
            variant: matches!(
                m.species(),
                horizon_client::mobs::Species::Villager
                    | horizon_client::mobs::Species::ZombieVillager
            )
            .then(|| {
                let table = horizon_client::mobs::render::VILLAGER_TYPES;
                format!(
                    "minecraft:{}",
                    table[m.extra.variant as usize % table.len()]
                )
            }),
            components: horizon_client::mobs::entity_components::reported(m)
                .into_iter()
                .map(|(id, value)| (id.to_owned(), value))
                .collect(),
            entity_tags: Some(
                self.tags_of(super::commands::Target::Mob(m.id))
                    .into_iter()
                    .collect(),
            ),
            custom_data: self.custom_data_of(super::commands::Target::Mob(m.id)),
            custom_name: m
                .custom_name_text
                .as_ref()
                .map(Text::component)
                .or_else(|| {
                    m.custom_name
                        .as_ref()
                        .map(|name| Text::literal(name.as_str()).component())
                }),
            passengers,
            targeted_entity: m.ai.target,
            nbt,
            team: self.mob_team_of(m).map(|t| t.name.clone()),
            scores: (self.adv.tree.tests_scores())
                .then(|| self.known_scores(super::commands::Target::Mob(m.id))),
            ..Default::default()
        }
    }
    /// `SimpleCriterionTrigger.trigger`: test each open criterion of the
    /// trigger and award what it completes.
    pub(super) fn trigger(&mut self, name: &str, test: impl Fn(&Value, &dyn adv::World) -> bool) {
        if self.lan_acting_fake || self.remote.is_some() || self.no_player_here() {
            return;
        }
        self.load_advancements();
        let tree = self.adv.tree.clone();
        let Some(list) = tree.by_trigger.get(name) else {
            return;
        };
        self.trigger_criteria(&tree, list, test);
    }
    /// `trigger` for some of a trigger's criteria: (advancement, criterion)
    /// indexes in `tree`, in tree order.
    fn trigger_criteria(
        &mut self,
        tree: &Tree,
        list: &[(usize, usize)],
        test: impl Fn(&Value, &dyn adv::World) -> bool,
    ) {
        if self.lan_acting_fake {
            return;
        }
        let mut hits = Vec::new();
        {
            let view = CachedView::new(self);
            for &(ai, ci) in list {
                let a = &tree.list[ai];
                let c = &a.criteria[ci];
                if self.adv.progress.has(&a.id, &c.name) || self.adv.progress.done(a) {
                    continue;
                }
                if test(&c.conditions, &view) {
                    hits.push((ai, ci));
                }
            }
        }
        self.award_criteria_hits(tree, hits);
    }
    fn award_criteria_hits(&mut self, tree: &Tree, hits: Vec<(usize, usize)>) {
        if hits.is_empty() {
            return;
        }
        let date = now_text();
        for (ai, ci) in hits {
            self.grant_criterion(&tree.list[ai], &tree.list[ai].criteria[ci].name, &date);
        }
    }

    /// Mutate progress first, then tell listeners. Only the grant that actually completed the
    /// advancement may give rewards, and only if that completion survives the listeners.
    fn grant_criterion(&mut self, a: &adv::Advancement, criterion: &str, date: &str) -> bool {
        let was_done = self.adv.progress.done(a);
        if !self.adv.progress.grant(&a.id, criterion, date) {
            return false;
        }
        let player = self.lan_acting_uuid.unwrap_or(0);
        let completed = !was_done && self.adv.progress.done(a);
        let eligible = self.with_pending_completion(player, a, completed, |game| {
            game.advancement_progress(a, criterion, ProgressType::Grant);
        });
        // A hook can reload the tree. Queue the change under the current index, not the old one.
        if let Some(&index) = self.adv.tree.by_id.get(&a.id) {
            self.progress_changed(index);
        }
        if eligible {
            // A hook may have reloaded the tree: award the definition it holds
            // now, and only if it is still done under that definition.
            let tree = Arc::clone(&self.adv.tree);
            let award_index = tree.by_id.get(&a.id).copied().filter(|_| {
                tree.get(&a.id)
                    .is_some_and(|current| self.adv.progress.done(current))
            });
            if let Some(index) = award_index {
                self.award(index);
            }
        }
        true
    }

    fn with_pending_completion(
        &mut self,
        player: u128,
        a: &adv::Advancement,
        completed: bool,
        notify: impl FnOnce(&mut Self),
    ) -> bool {
        if !completed {
            notify(self);
            return false;
        }
        if let Some(outer) = self
            .adv
            .pending_completions
            .iter_mut()
            .rev()
            .find(|pending| pending.player == player && pending.advancement == a.id)
        {
            outer.superseded = true;
        }
        // A first-tick or reload grant can belong to a guest outside their
        // turn. Compare that same player's import count before and after.
        let replaced = self.replacements_of(player);
        self.adv.pending_completions.push(PendingCompletion {
            player,
            advancement: a.id.clone(),
            superseded: false,
        });
        notify(self);
        let pending = self
            .adv
            .pending_completions
            .pop()
            .expect("pending completion");
        // Imported progress does not pay out rewards, even if it is complete.
        !pending.superseded && self.replacements_of(player) == replaced
    }
    /// How many times a mod replaced the progress of the player the game acts as now.
    pub(in crate::game) fn replacements(&self) -> u32 {
        self.replacements_of(self.lan_acting_uuid.unwrap_or(0))
    }
    /// How many times a mod replaced the progress of one player.
    fn replacements_of(&self, player: u128) -> u32 {
        self.adv.replaced.get(&player).copied().unwrap_or(0)
    }
    /// A mod replaced the acting player's whole progress.
    pub(in crate::game) fn note_replacement(&mut self) {
        let player = self.lan_acting_uuid.unwrap_or(0);
        let count = self.replacements().wrapping_add(1);
        self.adv.replaced.insert(player, count);
    }
    /// `PlayerAdvancements.award` / `revoke` after a criterion's progress changed.
    fn advancement_progress(
        &mut self,
        advancement: &adv::Advancement,
        criterion: &str,
        progress_type: ProgressType,
    ) {
        if !mod_api::__private::listened(mod_api::HookId::PlayerAdvancementProgress) {
            return;
        }
        if let (Some(uuid), Some(entity_id), Some(name)) = (
            self.lan_acting_uuid,
            self.lan_acting_entity,
            self.lan_acting_name.clone(),
        ) {
            let progress = progress_snapshot(advancement, &self.adv.progress);
            self.native_player_advancement_progress(
                mod_api::__private::PlayerAdvancementProgressCall {
                    player: uuid,
                    player_entity_id: entity_id as i32,
                    name: &name,
                    advancement: &advancement.id,
                    criterion,
                    progress_type,
                    progress: &progress,
                },
            );
        }
    }
    /// Lend the hub each guest turn's actual advancement storage, without
    /// moving it back into a record while that turn is still active.
    pub(super) fn with_advancement_hub<R>(
        &mut self,
        run: impl FnOnce(
            &mut horizon_client::lan::hub::Hub,
            &mut horizon_client::lan::hub::advancements::AdvancementOwners<'_>,
        ) -> R,
    ) -> Option<R> {
        use horizon_client::lan::hub::advancements::{AdvancementOwners, AdvancementState};
        let host = self.lan.as_mut()?;
        let mut owners = AdvancementOwners::active(
            &self.lan_guest_swaps,
            AdvancementState {
                progress: &mut self.adv.progress,
                changed: &mut self.adv.changed,
                unlocked: &mut self.adv.unlocked,
                book: &mut self.level.recipe_book,
            },
        );
        Some(run(&mut host.hub, &mut owners))
    }

    /// Grant the hub's tick criteria one at a time: each hook sees the new
    /// progress before the completion's rewards and packets are applied.
    pub(super) fn run_native_advancement_grants(&mut self) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let tasks = std::mem::take(&mut host.hub.native_advancement_grants);
        for task in tasks {
            let mut fresh = Vec::new();
            for grant in &task.grants {
                let Some(completed) = self
                    .with_advancement_hub(|hub, owners| hub.grant_native_tick(&task, grant, owners))
                    .flatten()
                else {
                    continue;
                };
                fresh.push(grant.clone());
                let definition = task
                    .sync
                    .advancements
                    .definition(&grant.advancement)
                    .expect("granted advancement");
                let eligible =
                    self.with_pending_completion(task.player, definition, completed, |game| {
                        if mod_api::__private::listened(mod_api::HookId::PlayerAdvancementProgress)
                        {
                            let progress = game
                                .with_advancement_hub(|hub, owners| {
                                    hub.advancement_task_progress(&task, owners, |progress| {
                                        progress_snapshot(definition, progress)
                                    })
                                })
                                .flatten()
                                .expect("granted task's progress");
                            game.native_player_advancement_progress(
                                mod_api::__private::PlayerAdvancementProgressCall {
                                    player: task.player,
                                    player_entity_id: task.entity_id,
                                    name: &task.name,
                                    advancement: &grant.advancement,
                                    criterion: &grant.criterion,
                                    progress_type: ProgressType::Grant,
                                    progress: &progress,
                                },
                            );
                        }
                    });
                if !eligible {
                    continue;
                }
                let acting = self.lan_acting == Some(task.conn);
                if acting || mod_api::__private::listened(mod_api::HookId::PlayerAdvancementEffects)
                {
                    let done = self
                        .with_advancement_hub(|hub, owners| {
                            hub.advancement_task_progress(&task, owners, |progress| {
                                progress.done(definition)
                            })
                        })
                        .flatten()
                        .unwrap_or(false);
                    if !done {
                        continue;
                    }
                }
                if acting {
                    self.award_definition(definition);
                } else if self.allow_advancement_effects(task.player, definition) {
                    self.with_advancement_hub(|hub, owners| {
                        hub.reward_native_tick(&task, grant, owners);
                    });
                }
            }
            self.with_advancement_hub(|hub, owners| {
                hub.finish_native_first_tick(&task, &fresh, owners);
            });
        }
        self.with_advancement_hub(|hub, owners| {
            if hub.native_reload_pending {
                hub.finish_reload_resources(owners);
            }
        });
    }
    /// `PlayerAdvancements.progressChanged`, kept for a network player's client.
    fn progress_changed(&mut self, index: usize) {
        if self.lan_acting.is_some() {
            self.adv.changed.insert(index);
        }
    }
    /// After `ServerRecipeBook.addRecipes`: the toast and the
    /// `recipe_unlocked` trigger of each recipe now known. Returns the
    /// number of recipe displays taken back out because a mod refused their
    /// discovery.
    pub(super) fn recipe_unlocked(&mut self, unlocked: &[String]) -> usize {
        let mut allowed = Vec::with_capacity(unlocked.len());
        let mut refused = Vec::new();
        let mut taken_back = 0;
        if let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone()) {
            for recipe in unlocked {
                let mut cancel = false;
                self.native_player_recipe_discovered(player, &name, recipe, &mut cancel);
                if cancel {
                    refused.push(recipe.clone());
                } else {
                    allowed.push(recipe.clone());
                }
            }
            if !refused.is_empty() {
                let removed = self
                    .level
                    .recipe_book
                    .remove_recipes(&world_stations!(self).recipe_index, &refused);
                taken_back = removed.len();
                if self.lan_acting.is_some() && !removed.is_empty() {
                    self.guest_packets.push(C::RecipeBookRemove(
                        horizon_protocol::packets::recipes::RecipeBookRemove { ids: removed },
                    ));
                }
            }
        } else {
            allowed.extend_from_slice(unlocked);
        }
        if self.lan_acting.is_some() {
            // A network player's client gets them in ClientboundRecipeBookAddPacket.
            self.adv.unlocked.extend_from_slice(&allowed);
        } else {
            self.recipe_toast(&allowed);
        }
        if !allowed.is_empty() {
            self.invalidate_mod_book_placement_knowledge();
        }
        if allowed.is_empty() || self.remote.is_some() || self.no_player_here() {
            return taken_back;
        }
        self.load_advancements();
        let tree = self.adv.tree.clone();
        for r in &allowed {
            let list = tree.recipe_criteria(r);
            if list.is_empty() {
                continue;
            }
            // Seen anew for each recipe: an advancement's reward may change the player.
            // Nearly every recipe's own advancement asks nothing of them.
            let asks = |&(a, c): &(usize, usize)| {
                !tree.list[a].criteria[c].conditions.read()["player"].is_null()
            };
            let me = if list.iter().any(asks) {
                self.player_entity_for("minecraft:recipe_unlocked")
            } else {
                EntityView::default()
            };
            self.trigger_criteria(&tree, &list, |c, w| adv::recipe_unlocked(c, &me, r, w));
        }
        taken_back
    }
    /// `ServerPlayer.awardRecipes`: fake players learn no recipes.
    pub(super) fn award_recipes(&mut self, recipes: &[String]) -> usize {
        if self.lan_acting_fake {
            return 0;
        }
        let index = &world_stations!(self).recipe_index;
        let (count, unlocked) = self.level.recipe_book.add_recipes(index, recipes);
        count.saturating_sub(self.recipe_unlocked(&unlocked))
    }

    /// `KnowledgeBookItem.use`: the book is used up and its recipes pass through
    /// `award_recipes`; a fake player learns nothing. A book naming a recipe this server does not have is
    /// vanilla's `Invalid recipe: {}` and knows nothing. Whether the click
    /// ends here: `InteractionResult.SUCCESS` does and swings, `FAIL` leaves
    /// the other hand its turn (`Minecraft.startUseItem`).
    pub(super) fn use_knowledge_book(&mut self, stack: &ItemStack) -> bool {
        if &*stack.item != "minecraft:knowledge_book" {
            return false;
        }
        let slot = self.held_slot();
        let mut hand = self.stack_in(slot).cloned();
        let infinite = self.creative;
        let index = &world_stations!(self).recipe_index;
        let result = horizon_client::recipe_book::Settings::knowledge_book_recipes(
            index, &mut hand, infinite,
        );
        *self.stack_in_mut(slot) = hand;
        match result {
            Ok(recipes) => {
                self.award_recipes(&recipes);
                self.award_stat("used", &stack.item, 1);
                self.swing_arm();
                true
            }
            Err(invalid) => {
                if let Some(id) = invalid {
                    log::error!("Invalid recipe: {id}");
                }
                false
            }
        }
    }
    /// `AdvancementRewards.grant`'s pickup: volume 0.2 at the player's feet,
    /// pitch `(nextFloat - nextFloat) * 0.7 + 1`, times 2. `playSound(null, …)`
    /// so the player hears it. The draws are the player's own random
    /// (`player.getRandom()`), which no level draw shares.
    fn advancement_pickup_sound(&mut self) {
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let at = [p.position.x, p.position.y, p.position.z];
        let mut random = horizon_client::random_source::entity();
        let pitch = ((random.next_float() - random.next_float()) * 0.7 + 1.0) * 2.0;
        self.audio
            .play("minecraft:entity.item.pickup", Some(at), 0.2, pitch);
    }
    /// `PlayerAdvancements.award` once done: `AdvancementRewards.grant`,
    /// then toast and announcement.
    fn award(&mut self, index: usize) {
        if self.lan_acting_fake {
            return;
        }
        let tree = self.adv.tree.clone();
        self.award_definition(&tree.list[index]);
    }

    /// `PlayerAdvancements.award` once done: `AdvancementRewards.grant`,
    /// then toast and announcement. Callers pass the definition they granted to.
    fn award_definition(&mut self, a: &adv::Advancement) {
        if self.lan_acting_fake {
            return;
        }
        if let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone()) {
            self.native_player_advancement_done(player, &name, &a.id);
            if !self.allow_advancement_effects(player, a) {
                return;
            }
        }
        let rewards = self.grant_rewards(a);
        if let Some(d) = &a.display {
            // A network player's client shows its own toast.
            if d.show_toast && !self.adv.quiet && self.lan_acting.is_none() {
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
            if d.announce
                && !self.lan_acting_virtual_operator
                && self
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::SHOW_ADVANCEMENT_MESSAGES)
            {
                let key = match d.frame {
                    Frame::Task => "chat.type.advancement.task",
                    Frame::Goal => "chat.type.advancement.goal",
                    Frame::Challenge => "chat.type.advancement.challenge",
                };
                let name = adv_name(a);
                // PlayerList.broadcastSystemMessage: everyone hears of a
                // network player's advancement.
                match self.lan_acting_name.as_ref() {
                    // Player.getDisplayName.
                    Some(_) => {
                        let player = self.target_name(super::commands::Target::Player);
                        self.adv
                            .announced
                            .push((self.lan_acting_uuid, Text::translate(key, &[player, name])));
                    }
                    None => {
                        let text = Text::translate(key, &[self.player_display_text(), name]);
                        // The guests hear of the host's advancement too, unless the host is hidden.
                        if let Some(host) = &self.lan {
                            let content =
                                horizon_client::lan::data::component_nbt(&text.component());
                            if let Some(uuid) = self
                                .level
                                .player_uuid
                                .map(horizon_client::lan::playerdata::ints_uuid)
                            {
                                host.hub.system_line_about(
                                    uuid,
                                    Some(horizon_client::lan::SystemLine::Advancement),
                                    content,
                                    |_| true,
                                );
                            } else {
                                host.hub.system_message(content);
                            }
                        }
                        self.system_message(text);
                    }
                }
            }
        }
        self.recipe_unlocked(&rewards);
    }
    /// `AdvancementRewards.grant`: the experience, recipes, loot and function of
    /// a finished advancement, and the recipes it unlocked for the
    /// `recipe_unlocked` trigger, which the caller runs after its toast and
    /// announcement. Returns those recipes.
    fn grant_rewards(&mut self, a: &adv::Advancement) -> Vec<String> {
        // AdvancementRewards.grant: giveExperiencePoints runs even for 0.
        self.give_experience_points(a.rewards.experience);
        // ServerPlayer.awardRecipesByKey: the rewards that name a recipe.
        let rewards: Vec<String> = a
            .rewards
            .recipes
            .iter()
            .filter(|r| world_stations!(self).recipe_index.contains(r))
            .cloned()
            .collect();
        let (_, unlocked) = self
            .level
            .recipe_book
            .add_recipes(&world_stations!(self).recipe_index, &rewards);
        for table in &a.rewards.loot {
            let mut items = self.roll_advancement_loot(table);
            let origin = self
                .player
                .as_ref()
                .map(|p| [p.position.x, p.position.y, p.position.z]);
            self.search_drop_maps(&mut items, origin, false);
            for s in items {
                // Inventory.add returns false when anything is left, and
                // AdvancementRewards then drops that remainder with no
                // pickup sound. A stack the inventory takes whole plays
                // entity.item.pickup at the player's feet.
                if let Some(rest) = self.add_stack_to_inventory(s) {
                    // `player.drop(rest, false)`: the main hand swings and
                    // the stack leaves from the eyes along the view, then
                    // `setNoPickUpDelay` and `setTarget(player.getUUID())`
                    // restrict it to the rewarded player.
                    let target = self.acting_player_uuid();
                    if let Some(id) = self.drop_stack_from_eyes(rest, false)
                        && let Some(item) = self.dropped.iter_mut().rev().find(|d| d.id == id)
                    {
                        item.pickup_delay = 0;
                        item.target = Some(target);
                    }
                } else {
                    self.advancement_pickup_sound();
                }
            }
        }
        if let Some(function) = &a.rewards.function {
            self.run_advancement_reward_function(function);
        }
        unlocked
    }
    /// `AdvancementRewards.grant`'s loot roll: `LootParams` with
    /// THIS_ENTITY the player and ORIGIN the player's position, on the
    /// player's level (`LootContextParamSets.ADVANCEMENT_REWARD`), so a
    /// reward table's location and entity conditions read the player, as
    /// the predicate-check path already does.
    fn roll_advancement_loot(&mut self, table: &str) -> Vec<ItemStack> {
        let Some(at) = self
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z])
        else {
            return world_items!(self).loot_table(table, false, None, &mut self.world.random);
        };
        let place = self.loot_place_at(at, None);
        let this = self.killer_loot_entity(None);
        let data = horizon_client::structure_blocks::loot_data(
            &self.options.resources,
            &self.pack_files(),
            self.res.item_defaults(),
        );
        let items = world_items!(self);
        let random = &mut self.world.random;
        match data {
            Some(data) => {
                let matcher = |p: &Value, e: &horizon_world::loot::LootEntity| {
                    data.entity_matches(p, Some(e))
                };
                horizon_world::loot::with_native_loot_place(place, || {
                    items.loot_table_with_target(table, false, None, &this, &matcher, random)
                })
            }
            None => horizon_world::loot::with_native_loot_place(place, || {
                items
                    .roll_loot_table(table, None, true, random)
                    .unwrap_or_default()
            }),
        }
    }
    /// `InventoryChangeTrigger`, checked when the inventory changes.
    pub(super) fn check_inventory_trigger(&mut self) {
        use std::hash::{Hash, Hasher};
        let memo = &mut self.adv.component_hashes;
        let first = self.adv.last_inventory.is_none();
        let menu = match self.lan_acting {
            Some(conn) => self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn)?.menu.as_ref())
                .map(|menu| InventoryMenu::Guest(menu.window)),
            None => self.container.map(InventoryMenu::Host),
        };
        let seen = self.adv.last_inventory.get_or_insert_default();
        // `ServerPlayer.initMenu`: a new menu's `lastSlots` are empty, so each
        // stack in the main inventory and hotbar is new to it.
        let opened = menu.is_some() && seen.menu != menu;
        seen.menu = menu;
        let last = &mut seen.slots;
        // The slots `triggerSlotListeners` calls `slotChanged` for.
        let mut changed: Vec<usize> = Vec::new();
        let mut heard = first;
        for (i, s) in self
            .inventory
            .iter()
            .chain(self.armor.iter())
            .chain(std::iter::once(&self.offhand))
            .enumerate()
        {
            // `AbstractContainerMenu.triggerSlotListeners` fires when a slot no
            // longer `ItemStack.matches` what it last saw: the item, the count or
            // any component (the damage, a name, enchantments...). Components are
            // hashed only when their allocation is new to `component_hashes`:
            // unchanged ones cost a pointer comparison, not a walk through a
            // shulker box's contents, every tick.
            let key = s.as_ref().map_or(0, |s| {
                let components = s.extra.as_ref().map(|data| {
                    const WAYS: usize = 4;
                    if memo.len() < (i + 1) * WAYS {
                        memo.resize_with((i + 1) * WAYS, Default::default);
                    }
                    let ways = &mut memo[i * WAYS..(i + 1) * WAYS];
                    let at = ways
                        .iter()
                        .position(|(seen, _)| std::ptr::eq(seen.as_ptr(), Arc::as_ptr(data)))
                        .unwrap_or_else(|| {
                            let mut c = horizon_core::fast_hash::FxHasher::default();
                            data.hash(&mut c);
                            ways[WAYS - 1] = (Arc::downgrade(data), c.finish());
                            WAYS - 1
                        });
                    ways[..=at].rotate_right(1);
                    ways[0].1
                });
                let mut h = horizon_core::fast_hash::FxHasher::default();
                (&s.item, s.count, s.damage, components).hash(&mut h);
                h.finish().max(1)
            });
            if last.len() <= i {
                last.push(0);
            }
            let differs = last[i] != key;
            last[i] = key;
            heard |= differs;
            let slot_changed = if i < self.inventory.len() {
                if opened { key != 0 } else { differs }
            } else if seen.menu.is_none() {
                let previous = &mut seen.equipment[i - self.inventory.len()];
                std::mem::replace(previous, key) != key
            } else {
                false
            };
            if slot_changed {
                changed.push(i);
            }
        }
        // Native mods hear the change before any criterion is looked at, so
        // they do with no `inventory_changed` advancement in the tree too
        // (`native_player_inventory_changed`, API 579).
        if heard
            && self.remote.is_none()
            && !self.no_player_here()
            && mod_api::__private::listened(mod_api::HookId::PlayerInventoryChanged)
        {
            let stacks = inventory_slots(&self.inventory, &self.armor, &self.offhand);
            let player = self.native_acting_id();
            self.native_player_inventory_changed(player, &stacks);
        }
        // `ServerPlayer.containerListener` triggers for a changed slot only.
        if changed.is_empty() {
            return;
        }
        let stacks: Vec<(usize, ItemView)> = self
            .inventory
            .iter()
            .chain(self.armor.iter())
            .chain(std::iter::once(&self.offhand))
            .enumerate()
            .filter_map(|(slot, s)| Some((slot, s.as_ref()?)))
            .map(|(slot, s)| (slot, item_view(s, &self.items().component_defaults)))
            .collect();
        // InventoryChangeTrigger slots: occupied, full and empty counts.
        let all: Vec<&Option<ItemStack>> = self
            .inventory
            .iter()
            .chain(self.armor.iter())
            .chain(std::iter::once(&self.offhand))
            .collect();
        let occupied = all.iter().filter(|s| s.is_some()).count() as f64;
        let empty = all.len() as f64 - occupied;
        let full = all
            .iter()
            .filter_map(|s| s.as_ref())
            .filter(|s| {
                self.res
                    .items()
                    .get(&s.item)
                    .is_some_and(|i| s.count >= i.max_stack)
            })
            .count() as f64;
        // Only the criteria the items held could pass (`InventoryIndex`).
        if self.remote.is_some() || self.no_player_here() {
            return;
        }
        self.load_advancements();
        let tree = self.adv.tree.clone();
        let index = self.inventory_index();
        let list = index.candidates(stacks.iter().map(|(_, s)| s.id.as_str()));
        if list.is_empty() {
            return;
        }
        let me = self.player_entity_for("minecraft:inventory_changed");
        self.trigger_criteria(&tree, &list, move |c, w| {
            let slots = &c["slots"];
            let range = |k: &str, v: f64| {
                let r = &slots[k];
                r.is_null()
                    || r.as_f64().is_some_and(|n| (n - v).abs() < 0.5)
                    || r.is_object()
                        && r["min"].as_f64().is_none_or(|m| v >= m)
                        && r["max"].as_f64().is_none_or(|m| v <= m)
            };
            if !(range("occupied", occupied) && range("full", full) && range("empty", empty)) {
                return false;
            }
            let mut wanted: Vec<&Value> = c["items"]
                .as_array()
                .map(|a| a.iter().collect())
                .unwrap_or_default();
            // `TriggerInstance.matches`: one predicate is tested on the stack
            // of the changed slot, several on the whole inventory.
            let changed_only = wanted.len() == 1;
            for (slot, s) in &stacks {
                if !changed_only || changed.contains(slot) {
                    wanted.retain(|p| !adv::item(p, s, w));
                }
            }
            // `InventoryChangeTrigger.TriggerInstance`'s `player`
            // (`ContextAwarePredicate`), tested by `SimpleCriterionTrigger.trigger`.
            wanted.is_empty()
                && adv::conditions(
                    &c["player"],
                    &adv::Entities {
                        this: Some(&me),
                        origin: me.position,
                        tool: None,
                        block_pos: None,
                    },
                    w,
                )
        });
    }
    fn has_open_trigger(&mut self, name: &str) -> bool {
        if self.lan_acting_fake || self.remote.is_some() || self.no_player_here() {
            return false;
        }
        self.load_advancements();
        let Some(list) = self.adv.tree.by_trigger.get(name) else {
            return false;
        };
        list.iter().any(|&(ai, ci)| {
            let a = &self.adv.tree.list[ai];
            !self.adv.progress.has(&a.id, &a.criteria[ci].name) && !self.adv.progress.done(a)
        })
    }
    fn tick_filter_matches(&self, f: &adv::TickFilter) -> bool {
        let Some(p) = self.player.as_ref() else {
            return false;
        };
        if f.requires_sneaking && p.pose != horizon_client::pose::Pose::Crouching {
            return false;
        }
        if f.requires_sprinting && !p.sprinting {
            return false;
        }
        if f.requires_swimming && p.pose != horizon_client::pose::Pose::Swimming {
            return false;
        }
        if f.requires_on_fire && p.fire_ticks <= 0 {
            return false;
        }
        if f.requires_vehicle && self.riding.is_none() {
            return false;
        }
        if f.requires_effects && self.potions.effects.list.is_empty() {
            return false;
        }
        let eq = f.requires_equipment_mask;
        if eq != 0 {
            if eq & 1 != 0 && self.held().is_none() {
                return false;
            }
            if eq & 2 != 0 && self.offhand.is_none() {
                return false;
            }
            for slot in 0..4 {
                if eq & (1 << (2 + slot)) != 0 && self.armor[slot].is_none() {
                    return false;
                }
            }
        }
        if let Some(wanted) = &f.requires_location_block {
            let pos = [
                p.position.x.floor() as i32,
                p.position.y.floor() as i32,
                p.position.z.floor() as i32,
            ];
            let state = self.world.block(pos[0], pos[1], pos[2]);
            let name: &str = &self.res.facts().get(state).name;
            if name != wanted {
                return false;
            }
        }
        true
    }
    /// `PlayerTrigger.LOCATION` every 20 of the player's own ticks (`tickCount % 20`), and the others.
    pub(super) fn tick_advancements(&mut self) {
        if self.player.is_none() || self.remote.is_some() {
            return;
        }
        self.check_inventory_trigger();
        // ServerPlayer.tick: PlayerTrigger.TICK every tick, pre-filtered against
        // necessary top-level criteria flags/equipment/blocks before building `EntityView`.
        if !self.lan_acting_fake && !self.no_player_here() {
            self.load_advancements();
            let tree = self.adv.tree.clone();
            if let Some(list) = tree.by_trigger.get("minecraft:tick") {
                let filters = tree.tick_filters();
                let mut candidates = std::mem::take(&mut self.adv.tick_candidates);
                candidates.clear();
                for (pos, &(ai, ci)) in list.iter().enumerate() {
                    let a = &tree.list[ai];
                    if self.adv.progress.done(a)
                        || self.adv.progress.has(&a.id, &a.criteria[ci].name)
                    {
                        continue;
                    }
                    if filters
                        .get(pos)
                        .is_some_and(|f| !self.tick_filter_matches(f))
                    {
                        continue;
                    }
                    candidates.push((ai, ci));
                }
                if !candidates.is_empty() {
                    let me = self.player_entity_for("minecraft:tick");
                    self.trigger_criteria(&tree, &candidates, |c, w| {
                        let ctx = adv::Entities {
                            this: Some(&me),
                            origin: me.position,
                            tool: None,
                            block_pos: None,
                        };
                        adv::conditions(&c["player"], &ctx, w)
                    });
                }
                candidates.clear();
                self.adv.tick_candidates = candidates;
            }
        }
        // ServerPlayer.onEffectAdded and onEffectsRemoved keep the start of a
        // levitation; tick fires LEVITATION while there is one.
        let levitating = self
            .potions
            .effects
            .list
            .iter()
            .any(|e| e.id == "levitation");
        match (levitating, self.adv.levitation) {
            (true, None) => {
                let at = self
                    .player
                    .as_ref()
                    .map(|p| [p.position.x, p.position.y, p.position.z]);
                self.adv.levitation = at.map(|at| (at, self.ticks));
            }
            (false, Some(_)) => self.adv.levitation = None,
            _ => {}
        }
        if let Some((start, since)) = self.adv.levitation {
            self.trigger_levitation(start, (self.ticks - since) as i64);
        }
        self.tick_marks();
        if self.own_tick_count().is_some_and(|n| n % 20 == 0)
            && self.has_open_trigger("minecraft:location")
        {
            self.tick_location();
        }
    }
    /// A player condition plus one entity (`player`, `entity` keys).
    pub(super) fn trigger_entity(&mut self, name: &str, key: &str, target: &EntityView) {
        let me = self.player_entity_for(name);
        let target = target.clone();
        let key = key.to_owned();
        self.trigger(name, move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            let ectx = adv::Entities {
                this: Some(&target),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w) && adv::conditions(&c[&key], &ectx, w)
        });
    }
    /// `KilledTrigger` (`player_killed_entity`): the entity killed and the
    /// killing blow's damage source (none: any `killing_blow` fails).
    pub(super) fn trigger_killed(&mut self, target: &EntityView, blow: Option<&adv::DamageView>) {
        self.trigger_killed_as("minecraft:player_killed_entity", target, blow);
    }
    /// `KilledTrigger.trigger` for any of its three instances
    /// (`player_killed_entity`, `entity_killed_player`,
    /// `kill_mob_near_sculk_catalyst`).
    pub(super) fn trigger_killed_as(
        &mut self,
        name: &str,
        target: &EntityView,
        blow: Option<&adv::DamageView>,
    ) {
        let me = self.player_entity_for(name);
        let target = target.clone();
        let blow = blow.cloned();
        self.trigger(name, move |c, w| {
            adv::killed(c, &me, &target, blow.as_ref(), w)
        });
    }
    /// `KilledByArrowTrigger`: what the arrow killed and the weapon it came from.
    pub(super) fn trigger_killed_by_arrow(
        &mut self,
        victims: &[EntityView],
        weapon: Option<&ItemStack>,
    ) {
        let me = self.player_entity_for("minecraft:killed_by_arrow");
        let victims = victims.to_vec();
        let weapon = weapon.map(|s| item_view(s, &self.items().component_defaults));
        self.trigger("minecraft:killed_by_arrow", move |c, w| {
            adv::killed_by_arrow(c, &me, &victims, weapon.as_ref(), w)
        });
    }
    /// `LevitationTrigger`: how far the player rose from where it started
    /// levitating, and for how long.
    fn trigger_levitation(&mut self, start: [f64; 3], duration: i64) {
        let me = self.player_entity_for("minecraft:levitation");
        self.trigger("minecraft:levitation", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && (c["distance"].is_null() || adv::distance(&c["distance"], start, me.position))
                && adv::range_i(&c["duration"], duration)
        });
    }
    /// `ServerPlayer.tick`: `trackStartFallingPosition` and the end of a fall
    /// (`resetFallDistance`), `trackEnteredOrExitedLavaOnVehicle`, the way back
    /// from the Nether, and `onEffectAdded`, `onEffectUpdated` and
    /// `onEffectsRemoved`, which are seen as each tick ends.
    fn tick_marks(&mut self) {
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let at = [p.position.x, p.position.y, p.position.z];
        let falling = p.fall_distance > 0.0;
        let dead = p.health.dead_or_dying();
        let lava = self
            .riding
            .and_then(|id| self.mobs.iter().find(|m| m.id == id))
            .is_some_and(|m| m.fluids.in_lava);
        match (falling, self.adv.marks.fall) {
            (true, None) => {
                self.adv.marks.fall = Some(at);
                // `trackStartFallingPosition`: the last blast is spent by the
                // fall (whatever made it), and counts only if the player was
                // above where it hit.
                if let Some((impact, cause)) = self.adv.marks.blast.take()
                    && impact[1] <= at[1]
                {
                    self.trigger_fall_after_explosion(impact, cause);
                }
            }
            // `resetFallDistance`: a fall ends by landing, climbing or water.
            (false, Some(start)) => {
                self.adv.marks.fall = None;
                if !dead {
                    self.trigger_distance("minecraft:fall_from_height", start);
                }
            }
            _ => {}
        }
        match (lava, self.adv.marks.lava_ride) {
            (true, None) => self.adv.marks.lava_ride = Some(at),
            (true, Some(start)) => self.trigger_distance("minecraft:ride_entity_in_lava", start),
            (false, Some(_)) => self.adv.marks.lava_ride = None,
            (false, None) => {}
        }
        // Back in the Overworld from the Nether: measured from where it was entered.
        if let Some(start) = self.adv.marks.nether
            && self.dim == Dim::Overworld
        {
            self.adv.marks.nether = None;
            self.trigger_distance("minecraft:nether_travel", start);
        }
        let effects = self.effects_seen();
        // `onEffectAdded`, `onEffectUpdated` (an `update` that changed the
        // duration, amplifier or flags too) and `onEffectsRemoved`.
        let changes = self.potions.effects.changes;
        if effects != self.adv.marks.effects || changes != self.adv.marks.effect_changes {
            self.adv.marks.effects = effects;
            self.adv.marks.effect_changes = changes;
            self.trigger_effects_changed(None);
        }
    }
    /// The (effect, amplifier) pairs `marks.effects` compares.
    fn effects_seen(&self) -> Vec<(&'static str, i32)> {
        self.potions
            .effects
            .list
            .iter()
            .map(|e| (e.id, e.amplifier))
            .collect()
    }
    /// `EffectsChangedTrigger` for a change the caller knows the source of;
    /// the end-of-tick check then does not fire it a second time.
    pub(super) fn trigger_effects_changed_by(&mut self, source: Option<EntityView>) {
        self.adv.marks.effects = self.effects_seen();
        self.adv.marks.effect_changes = self.potions.effects.changes;
        self.trigger_effects_changed(source);
    }
    /// `DistanceTrigger`: the player's `player` condition, `start_position`
    /// at `start`, and the `distance` from `start` to the player.
    pub(super) fn trigger_distance(&mut self, name: &str, start: [f64; 3]) {
        let me = self.player_entity_for(name);
        self.trigger(name, move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::location(&c["start_position"], start, w)
                && (c["distance"].is_null() || adv::distance(&c["distance"], start, me.position))
        });
    }
    /// `FallAfterExplosionTrigger.trigger`: a blast that hit the player at
    /// `impact` (made by `cause`, or by nothing), measured to where the
    /// player is now. `matches` tests `cause` only when the instance has one,
    /// and a missing cause fails it.
    fn trigger_fall_after_explosion(&mut self, impact: [f64; 3], cause: Option<EntityView>) {
        let me = self.player_entity_for("minecraft:fall_after_explosion");
        self.trigger("minecraft:fall_after_explosion", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::location(&c["start_position"], impact, w)
                && (c["distance"].is_null() || adv::distance(&c["distance"], impact, me.position))
                && (c["cause"].is_null()
                    || cause.as_ref().is_some_and(|cause| {
                        let cctx = adv::Entities {
                            this: Some(cause),
                            origin: me.position,
                            tool: None,
                            block_pos: None,
                        };
                        adv::conditions(&c["cause"], &cctx, w)
                    }))
        });
    }
    /// `EffectsChangedTrigger`: the player's `effects`, and for an effect that
    /// `source` gave, that entity (`source`).
    fn trigger_effects_changed(&mut self, source: Option<EntityView>) {
        let me = self.player_entity_for("minecraft:effects_changed");
        self.trigger("minecraft:effects_changed", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            let effects = c["effects"].is_null()
                || adv::entity(
                    &serde_json::json!({ "minecraft:effects": c["effects"] }),
                    &me,
                    w,
                    me.position,
                );
            let source = c["source"].is_null()
                || source.as_ref().is_some_and(|s| {
                    let sctx = adv::Entities {
                        this: Some(s),
                        origin: me.position,
                        tool: None,
                        block_pos: None,
                    };
                    adv::conditions(&c["source"], &sctx, w)
                });
            adv::conditions(&c["player"], &pctx, w) && effects && source
        });
    }
    /// `ItemDurabilityTrigger.trigger` and `TriggerInstance.matches`: a player's
    /// item takes damage (`ItemStack.applyDamage`), `stack` as it is before the
    /// damage and `new_damage` the unclamped damage value it is about to get.
    /// `durability` tests `maxDamage - newDamage`, `delta` tests
    /// `damageValue - newDamage`.
    pub(super) fn trigger_item_durability(&mut self, stack: &ItemStack, new_damage: i32) {
        if self.remote.is_some() || self.no_player_here() {
            return;
        }
        let me = self.player_entity_for("minecraft:item_durability_changed");
        let item = item_view(stack, &self.items().component_defaults);
        let max = match stack
            .data()
            .and_then(|data| data.other("minecraft:max_damage"))
        {
            Some(horizon_core::nbt::Tag::Int(value)) => i64::from(*value),
            _ => i64::from(
                self.res
                    .items()
                    .get(&stack.item)
                    .map_or(0, |i| i.max_damage),
            ),
        };
        // ItemStack.getDamageValue clamps to 0..=getMaxDamage.
        let damage = i64::from(stack.damage).clamp(0, max);
        let new_damage = i64::from(new_damage);
        self.trigger("minecraft:item_durability_changed", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && (c["item"].is_null() || adv::item(&c["item"], &item, w))
                && adv::range_i(&c["durability"], max - new_damage)
                && adv::range_i(&c["delta"], damage - new_damage)
        });
    }
    /// `ServerPlayer.updateUsingItem`: USING_ITEM for the item in use.
    pub(super) fn trigger_using_item(&mut self, stack: &ItemStack) {
        if self.remote.is_some() || self.no_player_here() {
            return;
        }
        let me = self.player_entity_for("minecraft:using_item");
        let it = item_view(stack, &self.items().component_defaults);
        self.trigger("minecraft:using_item", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w) && adv::item(&c["item"], &it, w)
        });
    }
    /// `UsedEnderEyeTrigger.trigger`: the player threw an eye of ender toward
    /// a structure `sqr_distance` (squared, horizontal) away.
    pub(super) fn trigger_used_ender_eye(&mut self, sqr_distance: f64) {
        if self.remote.is_some() || self.no_player_here() {
            return;
        }
        let me = self.player_entity_for("minecraft:used_ender_eye");
        self.trigger("minecraft:used_ender_eye", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w) && matches_sqr(&c["distance"], sqr_distance)
        });
    }
    /// The entity a 100 block ray from the eyes meets first, if no block is
    /// in the way (`ProjectileUtil.getEntityHitResult` over every entity but
    /// the player that is not a spectator, then `hasLineOfSight`).
    fn looking_at_entity(&self) -> Option<EntityView> {
        use super::commands::Target;
        use super::entity::{Entity as _, entity_lists_of, for_each_entity};
        use horizon_core::geometry::Aabb;
        let eye = self.eye_position()?;
        let dir = super::view_vector(self.yaw, self.pitch);
        let mut best: Option<(Target, f64)> = None;
        let mut offer = |t: Option<Target>, b: Aabb| {
            if let Some(t) = t
                && let Some(d) = super::ray_box(eye, dir, 100.0, b)
                && (d > 0.0
                    || !matches!(t, Target::Mob(id) if self.mobs.iter().any(|m| m.id == id && !super::pick_entity::mob_can_be_picked_from_inside(m))))
                && best.is_none_or(|(_, bd)| d < bd)
            {
                best = Some((t, d));
            }
        };
        for_each_entity!(entity_lists_of!(self), e => {
            // `ProjectileUtil.getEntityHitResult`: `e -> !e.isSpectator()`.
            if !e.is_removed() && !e.is_spectator() {
                offer(e.selector_target(), e.bounds());
            }
        });
        let aabb = |(l, h): ([f64; 3], [f64; 3])| {
            Aabb::new(Vec3::new(l[0], l[1], l[2]), Vec3::new(h[0], h[1], h[2]))
        };
        for f in self.item_frames.iter() {
            offer(Some(Target::Frame(f.id)), aabb(f.bounds()));
        }
        for p in self.paintings.iter() {
            offer(Some(Target::Painting(p.id)), aabb(p.bounds()));
        }
        for c in self.crystals.iter() {
            offer(Some(Target::Crystal(c.id)), c.bounds());
        }
        let (t, _) = best?;
        // `LivingEntity.hasLineOfSight`: eye to the target's eye height,
        // `ClipContext.Block.COLLIDER`, no fluids, within 128 blocks.
        let at = self.target_position(t)?;
        let from = Vec3::new(eye[0], eye[1], eye[2]);
        let to = Vec3::new(at[0], at[1] + self.target_eye_height(t), at[2]);
        let world = self.mob_world_base(&[]);
        let clear = to.distance(from) <= 128.0 && world.clear_between(from, to, false);
        if !clear {
            return None;
        }
        Some(match t {
            Target::Mob(id) => self.mob_entity(self.mobs.iter().find(|m| m.id == id)?),
            Target::Boat(_) => self.object_entity(t),
            other => self.entity_view_of(other),
        })
    }
    /// `PlayerHurtEntityTrigger`: the player, the damage and the victim.
    pub(super) fn trigger_player_hurt_entity(
        &mut self,
        victim: &EntityView,
        damage: &adv::DamageView,
    ) {
        let me = self.player_entity_for("minecraft:player_hurt_entity");
        let (victim, damage) = (victim.clone(), damage.clone());
        self.trigger("minecraft:player_hurt_entity", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            let vctx = adv::Entities {
                this: Some(&victim),
                ..pctx
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::damage(&c["damage"], &damage, w, me.position)
                && adv::conditions(&c["entity"], &vctx, w)
        });
    }
    /// The player's hit on `victim` as `LivingEntity.hurtServer` reports it:
    /// `kind` damage of `amount` from `direct` (the player's own hand when
    /// `None`), nothing blocked.
    pub(super) fn player_hit(
        &mut self,
        victim: &EntityView,
        kind: &str,
        direct: Option<EntityView>,
        amount: f32,
    ) {
        let me = self.player_entity_for("minecraft:player_hurt_entity");
        self.trigger_player_hurt_entity(
            victim,
            &adv::DamageView {
                kind: kind.to_owned(),
                is_direct: direct.is_none(),
                direct: direct.or_else(|| Some(me.clone())),
                source: Some(me),
                original: amount,
                actual: amount,
                blocked: false,
            },
        );
    }
    /// `EntityHurtPlayerTrigger`: the player and the damage it took.
    /// `effects` is the player's effects at the hurt, stashed with a known
    /// view: a hit that applies an effect afterwards must not satisfy a
    /// predicate requiring it.
    pub(super) fn trigger_entity_hurt_player(
        &mut self,
        damage: &adv::DamageView,
        effects: Option<&[adv::EffectView]>,
    ) {
        let mut me = self.player_entity_for("minecraft:entity_hurt_player");
        if let Some(effects) = effects {
            me.effects = effects.to_vec();
        }
        let damage = damage.clone();
        self.trigger("minecraft:entity_hurt_player", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::damage(&c["damage"], &damage, w, me.position)
        });
    }
    /// A player condition plus one item (`item` key).
    pub(super) fn trigger_item(&mut self, name: &str, stack: &ItemStack) {
        let me = self.player_entity_for(name);
        let it = item_view(stack, &self.items().component_defaults);
        self.trigger(name, move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w) && adv::item(&c["item"], &it, w)
        });
    }
    pub(super) fn trigger_item_entity(
        &mut self,
        name: &str,
        stack: &ItemStack,
        target: &EntityView,
    ) {
        let me = self.player_entity_for(name);
        let it = item_view(stack, &self.items().component_defaults);
        self.trigger(name, |c, w| adv::item_entity(c, &me, target, &it, w));
    }
    /// `ServerPlayer.onItemPickup`: the player in place (the host, or the
    /// guest `as_guest` runs) picked up an item entity whose owner
    /// (`ItemEntity.getOwner`, the thrower) is `thrower`: the whole stack, or
    /// what is left after a partial take. An owner that is that player also
    /// fires `LivingEntity.onItemPickup` (the by-entity trigger); one that is
    /// gone, or another player, fires nothing here.
    pub(super) fn trigger_thrown_picked_up_by_player(
        &mut self,
        stack: &ItemStack,
        thrower: [i32; 4],
    ) {
        let target = if thrower == self.acting_uuid() {
            // The player is the entity of both triggers.
            let me = self.player_entity_for_any(&[
                "minecraft:thrown_item_picked_up_by_entity",
                "minecraft:thrown_item_picked_up_by_player",
            ]);
            self.trigger_item_entity("minecraft:thrown_item_picked_up_by_entity", stack, &me);
            me
        } else if let Some(id) = self.mob_by_uuid(thrower) {
            let Some(m) = self.mobs.iter().find(|m| m.id == id) else {
                return;
            };
            self.mob_entity(m)
        } else {
            return;
        };
        self.trigger_item_entity("minecraft:thrown_item_picked_up_by_player", stack, &target);
    }
    /// `ConstructBeaconTrigger`: the pyramid levels of the new beacon.
    pub(super) fn trigger_construct_beacon(&mut self, levels: i32) {
        let me = self.player_entity_for("minecraft:construct_beacon");
        self.trigger("minecraft:construct_beacon", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w) && adv::range_i(&c["level"], i64::from(levels))
        });
    }
    /// `EnchantedItemTrigger`: the enchanted item and the levels it cost.
    pub(super) fn trigger_enchanted_item(&mut self, stack: &ItemStack, levels: i32) {
        let me = self.player_entity_for("minecraft:enchanted_item");
        let it = item_view(stack, &self.items().component_defaults);
        self.trigger("minecraft:enchanted_item", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::item(&c["item"], &it, w)
                && adv::range_i(&c["levels"], i64::from(levels))
        });
    }
    /// `BrewedPotionTrigger`: the potion contents of a stack taken from a
    /// brewing stand.
    pub(super) fn trigger_brewed_potion(&mut self, stack: &ItemStack) {
        let me = self.player_entity_for("minecraft:brewed_potion");
        let potion = stack.potion().map(str::to_owned);
        self.trigger("minecraft:brewed_potion", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::potions(&c["potion"], potion.as_deref(), w)
        });
    }
    /// `TradeTrigger`: the villager and the item the trade gave.
    pub(super) fn trigger_trade(&mut self, villager: &EntityView, stack: &ItemStack) {
        let me = self.player_entity_for("minecraft:villager_trade");
        let villager = villager.clone();
        let it = item_view(stack, &self.items().component_defaults);
        self.trigger("minecraft:villager_trade", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            let vctx = adv::Entities {
                this: Some(&villager),
                ..pctx
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::conditions(&c["villager"], &vctx, w)
                && adv::item(&c["item"], &it, w)
        });
    }
    /// `FishingRodHookedTrigger`: the rod, what the hook is in (or the hook)
    /// and the items it caught. `hooked_stack` is the stack of a hooked
    /// `ItemEntity`: `TriggerInstance.matches` tests `item` against it as
    /// well as against the caught items.
    pub(super) fn trigger_fishing_rod_hooked(
        &mut self,
        rod: &ItemStack,
        hooked: &EntityView,
        hooked_stack: Option<&ItemStack>,
        items: &[ItemStack],
    ) {
        let me = self.player_entity_for("minecraft:fishing_rod_hooked");
        let rod = item_view(rod, &self.items().component_defaults);
        let hooked = hooked.clone();
        // `custom_data` projected: an empty compound is the actual absence, so
        // a `minecraft:custom_data` requirement fails on a stack without it.
        let items: Vec<ItemView> = hooked_stack
            .into_iter()
            .chain(items)
            .map(|stack| ItemView {
                custom_data: Some(horizon_core::nbt::Tag::Compound(
                    stack.custom_data().cloned().unwrap_or_default(),
                )),
                ..item_view(stack, &self.items().component_defaults)
            })
            .collect();
        self.trigger("minecraft:fishing_rod_hooked", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            let ectx = adv::Entities {
                this: Some(&hooked),
                ..pctx
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::item(&c["rod"], &rod, w)
                && adv::conditions(&c["entity"], &ectx, w)
                && (c["item"].is_null() || items.iter().any(|i| adv::item(&c["item"], i, w)))
        });
    }
    /// `EnterBlockTrigger`: the block, its state properties and the player.
    pub(super) fn trigger_enter_block(&mut self, state: horizon_world::registry::BlockStateId) {
        let Some(definition) = self.pack.assets.registry.state(state).cloned() else {
            return;
        };
        let me = self.player_entity_for("minecraft:enter_block");
        self.trigger("minecraft:enter_block", move |c, w| {
            let block_ok = adv::id_matches(&c["blocks"], "block", &definition.name, w);
            let state_ok = c["state"]
                .as_object()
                .into_iter()
                .flatten()
                .all(|(k, v)| definition.properties.get(k).map(String::as_str) == v.as_str());
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            block_ok && state_ok && adv::conditions(&c["player"], &pctx, w)
        });
    }
    /// `SlideDownBlockTrigger`: match the actual block and its state.
    pub(super) fn trigger_honey_slide(&mut self, pos: [i32; 3]) {
        let me = self.player_entity_for("minecraft:slide_down_block");
        self.trigger("minecraft:slide_down_block", move |c, w| {
            let ctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &ctx, w) && adv::block(c, pos, w)
        });
    }
    /// The block-contact criteria of a tick's motion events
    /// (`ServerPlayer.onInsideBlock`, `HoneyBlock.entityInside`):
    /// `enter_block` for every block the player's pass was inside, and
    /// `slide_down_block` on the twentieth tick. Shared by the guest drain
    /// (`guest_body`) and the integrated owner's drain (`record_combat`), so
    /// both fire the same triggers once per event.
    pub(super) fn drain_motion_triggers(&mut self, events: &[horizon_client::motion::MotionEvent]) {
        for event in events {
            match event {
                horizon_client::motion::MotionEvent::EnterBlock { state } => {
                    self.trigger_enter_block(*state);
                }
                horizon_client::motion::MotionEvent::HoneySlide { pos, .. }
                    if self.world.game_time % 20 == 0 =>
                {
                    self.trigger_honey_slide([pos.x, pos.y, pos.z]);
                }
                _ => {}
            }
        }
    }
    /// `TargetBlockTrigger`: signal and projectile conditions are evaluated in
    /// the shooter's context, including distance from the shooter.
    pub(super) fn trigger_target_hit(&mut self, projectile: &EntityView, strength: i32) {
        let me = self.player_entity_for("minecraft:target_hit");
        let projectile = projectile.clone();
        self.trigger("minecraft:target_hit", move |c, w| {
            let player = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            let target = adv::Entities {
                this: Some(&projectile),
                ..player
            };
            adv::conditions(&c["player"], &player, w)
                && adv::range_i(&c["signal_strength"], i64::from(strength))
                && adv::conditions(&c["projectile"], &target, w)
        });
    }
    /// `ItemUsedOnLocationTrigger` (placed_block, item_used_on_block).
    pub(super) fn trigger_block(&mut self, name: &str, pos: [i32; 3], stack: &ItemStack) {
        self.trigger_block_use(name, pos, Some(stack));
    }
    /// `DefaultBlockInteractionTrigger` (default_block_use): the player, and
    /// the block's `BLOCK_USE` context at its centre, with no tool.
    pub(super) fn trigger_default_block_use(&mut self, pos: [i32; 3]) {
        self.trigger_block_use("minecraft:default_block_use", pos, None);
    }
    /// `AnyBlockInteractionTrigger` (any_block_use): the player, and the
    /// block's `ADVANCEMENT_LOCATION` context at its centre with the original
    /// stack and its in-place edits, as documented on `Game::finish_block_use`.
    pub(super) fn trigger_any_block_use(&mut self, pos: [i32; 3], stack: &ItemStack) {
        self.trigger_block_use("minecraft:any_block_use", pos, Some(stack));
    }
    fn trigger_block_use(&mut self, name: &str, pos: [i32; 3], stack: Option<&ItemStack>) {
        #[cfg(test)]
        crate::game::block_use_completion_tests::record(name, stack);
        let me = self.player_entity_for(name);
        let it = stack.map(|s| item_view(s, &self.items().component_defaults));
        self.trigger(name, move |c, w| {
            adv::used_on_block(c, &me, pos, it.as_ref(), w)
        });
    }
    /// `LightningStrikeTrigger`: the bolt, and the mobs around it that it did
    /// not hit (`bystander`), each tested from this player's position.
    pub(super) fn trigger_lightning_strike(&mut self, bolt: &EntityView, viewers: &[EntityView]) {
        let me = self.player_entity_for("minecraft:lightning_strike");
        let (bolt, viewers) = (bolt.clone(), viewers.to_vec());
        self.trigger("minecraft:lightning_strike", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            let bctx = adv::Entities {
                this: Some(&bolt),
                ..pctx
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::conditions(&c["lightning"], &bctx, w)
                && (c["bystander"].is_null()
                    || viewers.iter().any(|v| {
                        adv::conditions(
                            &c["bystander"],
                            &adv::Entities {
                                this: Some(v),
                                ..pctx
                            },
                            w,
                        )
                    }))
        });
    }
    /// `ChanneledLightningTrigger`: each victim condition matched by some
    /// mob the bolt hit, from the player who channelled it.
    pub(super) fn trigger_channeled_lightning(&mut self, victims: &[EntityView]) {
        let me = self.player_entity_for("minecraft:channeled_lightning");
        let victims = victims.to_vec();
        self.trigger("minecraft:channeled_lightning", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && c["victims"].as_array().into_iter().flatten().all(|want| {
                    victims.iter().any(|v| {
                        adv::conditions(
                            want,
                            &adv::Entities {
                                this: Some(v),
                                ..pctx
                            },
                            w,
                        )
                    })
                })
        });
    }
    /// `SpearMobsTrigger`: the living entities the spear stabbed in this use.
    pub(super) fn trigger_spear_mobs(&mut self, stabbed: usize) {
        let me = self.player_entity_for("minecraft:spear_mobs");
        self.trigger("minecraft:spear_mobs", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && c["count"].as_u64().is_none_or(|n| stabbed as u64 >= n)
        });
    }
    /// `BeeNestDestroyedTrigger`: the nest's block state, the tool that broke
    /// it and the bees left inside.
    pub(super) fn trigger_bee_nest_destroyed(
        &mut self,
        state: horizon_world::registry::BlockStateId,
        tool: Option<&ItemStack>,
        bees: i64,
    ) {
        let Some(definition) = self.pack.assets.registry.state(state).cloned() else {
            return;
        };
        let me = self.player_entity_for("minecraft:bee_nest_destroyed");
        let tool = tool
            .map(|s| item_view(s, &self.items().component_defaults))
            .unwrap_or_default();
        self.trigger("minecraft:bee_nest_destroyed", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            let state_ok = c["state"]
                .as_object()
                .into_iter()
                .flatten()
                .all(|(k, v)| definition.properties.get(k).map(String::as_str) == v.as_str());
            adv::id_matches(&c["blocks"], "block", &definition.name, w)
                && state_ok
                && adv::item(&c["item"], &tool, w)
                && adv::range_i(&c["num_bees_inside"], bees)
                && adv::conditions(&c["player"], &pctx, w)
        });
    }
    /// `Entity.startRiding`'s `sendEventAndTriggers`: `START_RIDING_TRIGGER`
    /// for every `ServerPlayer` in `entityToRide.getIndirectPassengersStream()`.
    pub(super) fn trigger_started_riding(&mut self, vehicle: u32) {
        let mounts: Vec<(u32, Option<u32>)> =
            self.mobs.iter().map(|m| (m.id, m.extra.mount)).collect();
        let aboard = super::boarding::passenger_vehicles(vehicle, &mounts);
        self.for_each_player(|g| {
            if g.riding.is_some_and(|v| aboard.contains(&v)) {
                g.trigger_player("minecraft:started_riding");
            }
        });
    }
    /// A trigger with only the player condition (slept_in_bed, started_riding).
    pub(super) fn trigger_player(&mut self, name: &str) {
        let me = self.player_entity_for(name);
        self.trigger(name, move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
        });
    }
    /// `RecipeCraftedTrigger`: the recipe and the stacks that went into it, for
    /// `recipe_crafted` (`ServerPlayer.triggerRecipeCrafted`) and
    /// `crafter_recipe_crafted`; an empty slot is air.
    pub(super) fn trigger_recipe_crafted(
        &mut self,
        trigger: &str,
        recipe: &str,
        ingredients: &[Option<ItemStack>],
    ) {
        let me = self.player_entity_for(trigger);
        let defaults = &self.items().component_defaults;
        let used: Vec<ItemView> = ingredients
            .iter()
            .map(|s| {
                s.as_ref().map_or_else(
                    || ItemView {
                        id: "minecraft:air".to_owned(),
                        ..Default::default()
                    },
                    |s| item_view(s, defaults),
                )
            })
            .collect();
        let recipe = recipe.to_owned();
        self.trigger(trigger, move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w) && adv::recipe_crafted(c, &recipe, &used, w)
        });
    }
    /// `LootTableTrigger`: a container's loot table unpacked for this player
    /// (`RandomizableContainer.unpackLootTable`).
    pub(super) fn trigger_loot_table(&mut self, table: &str) {
        let me = self.player_entity_for("minecraft:player_generates_container_loot");
        let table = table.to_owned();
        self.trigger("minecraft:player_generates_container_loot", move |c, w| {
            let pctx = adv::Entities {
                this: Some(&me),
                origin: me.position,
                tool: None,
                block_pos: None,
            };
            adv::conditions(&c["player"], &pctx, w)
                && adv::id_matches(&c["loot_tables"], "loot_table", &table, w)
        });
    }
    /// `BredAnimalsTrigger`.
    pub(super) fn trigger_bred(
        &mut self,
        parent: &EntityView,
        partner: &EntityView,
        child: Option<&EntityView>,
    ) {
        let me = self.player_entity_for("minecraft:bred_animals");
        let (parent, partner, child) = (parent.clone(), partner.clone(), child.cloned());
        self.trigger("minecraft:bred_animals", move |c, w| {
            adv::bred_animals(c, &me, [&parent, &partner], child.as_ref(), w)
        });
    }
    /// `ChangeDimensionTrigger`, and `ServerPlayer.enteredNetherPosition`: the
    /// Overworld position the player went into the Nether from (`at`) is kept
    /// for the way back, and any other trip drops it.
    pub(super) fn trigger_dimension(&mut self, from: Dim, to: Dim, at: [f64; 3]) {
        self.trigger_changed_dimension(from, to);
        if from == Dim::Overworld && to == Dim::Nether {
            self.adv.marks.nether = Some(at);
        } else if !(from == Dim::Nether && to == Dim::Overworld) {
            self.adv.marks.nether = None;
        }
    }
    /// `CriteriaTriggers.CHANGED_DIMENSION` alone, without the
    /// `enteredNetherPosition` bookkeeping of
    /// `ServerPlayer.triggerDimensionChangeTriggers`: a respawn after the
    /// credits triggers the criterion (`END` → `OVERWORLD`, whatever level
    /// the point is in) and leaves that position as it is.
    pub(super) fn trigger_changed_dimension(&mut self, from: Dim, to: Dim) {
        let me = self.player_entity_for("minecraft:changed_dimension");
        let (from_id, to_id) = (from.id().to_owned(), to.id().to_owned());
        self.trigger("minecraft:changed_dimension", move |c, w| {
            adv::changed_dimension(c, &me, &from_id, &to_id, w)
        });
    }
    /// `ToastManager.SLOT_COUNT`.
    pub(super) const TOAST_SLOTS: usize = 5;
    /// `ToastManager.update` and `extractRenderState` for the `AdvancementToast`s and
    /// `RecipeToast`s: up to five stack in 32-pixel slots, the rest queue. `hidden` (F1)
    /// keeps them timing out without drawing them.
    pub(super) fn draw_toasts(&mut self, batch: &mut HudBatch, hidden: bool) {
        let multiplier = f64::from(self.settings.notification_display_time);
        let mut sound_played = false;
        let mut i = 0;
        while i < self.adv.toasts.len() {
            let t = &mut self.adv.toasts[i];
            if t.slot.is_none() {
                i += 1;
                continue;
            }
            let origin = *t.slide.origin.get_or_insert_with(Instant::now);
            let now = origin.elapsed().as_millis() as i64;
            let mut slide = std::mem::take(&mut t.slide);
            let (sound, finished) = slide.update(now, |fully| t.wants_show(fully, multiplier));
            t.slide = slide;
            if finished {
                self.adv.toasts.remove(i);
                continue;
            }
            // Only the first visibility change of an update plays its sound.
            if let Some(show) = sound
                && !std::mem::replace(&mut sound_played, true)
            {
                let event = if show { "ui.toast.in" } else { "ui.toast.out" };
                self.audio
                    .play(&format!("minecraft:{event}"), None, 1.0, 1.0);
            }
            i += 1;
        }
        // The queued toasts take the free slots in order; a challenge's own sound
        // plays once as it leaves the queue.
        let used = self.toast_slots_used();
        if admit_queued_toasts(&mut self.adv.toasts, used) {
            self.audio
                .play("minecraft:ui.toast.challenge_complete", None, 1.0, 1.0);
        }
        if hidden {
            return;
        }
        for i in 0..self.adv.toasts.len() {
            if let Some(slot) = self.adv.toasts[i].slot {
                self.draw_toast(batch, i, 32.0 * slot as f32, multiplier);
            }
        }
    }
    /// The slots held by shown advancement, recipe, pack, narrator, insecure-chat and mods'
    /// toasts, as bits. While any enabled mod holds toasts, all slots report occupied so newly
    /// queued toasts wait until the last holder releases.
    pub(super) fn toast_slots_used(&self) -> u32 {
        let packs = self.server_packs.toast_slots();
        let occupied = self
            .adv
            .toasts
            .iter()
            .filter_map(|t| t.slot)
            .chain(packs)
            .chain(self.narrator_toast.as_ref().and_then(|t| t.slot))
            .chain(self.insecure_chat.toast.as_ref().and_then(|t| t.slot))
            .fold(
                self.tutorial_toast_slots() | self.mod_toasts.slots(),
                |used, slot| used | 1 << slot,
            );
        self.toast_holds.blocked_slots(occupied, Self::TOAST_SLOTS)
    }
    pub(super) fn add_advancement_toast(&mut self, mut toast: Toast) {
        let kind = if toast.is_recipe() {
            mod_api::ToastKind::Recipe
        } else {
            mod_api::ToastKind::Advancement
        };
        if self.add_toast(kind, &mut toast.title, &mut toast.description) {
            self.adv.toasts.push_back(toast);
        }
    }

    /// The `AdvancementToast` or `RecipeToast` at `index` in its slot at `y`.
    fn draw_toast(&self, batch: &mut HudBatch, index: usize, y: f32, multiplier: f64) {
        let t = &self.adv.toasts[index];
        let x = batch.width - 160.0 * t.slide.portion;
        let fully_for = t.slide.fully_for;
        let (title, frame, icon) = (&t.title, t.frame, &t.icon);
        let empty = Text::literal("");
        let description = t.description.as_ref().unwrap_or(&empty);
        let recipe = t
            .is_recipe()
            .then(|| &t.recipes[t.displayed_recipe(fully_for, multiplier)]);
        if let Some((station, item)) = recipe {
            // RecipeToast: black description under a purple title, the
            // station at 0.6 scale in the corner over the cycling result.
            let atlas = &self.gui.atlas;
            batch.sprite(atlas, "gui/sprites/toast/recipe", x, y);
            batch.text_styled(atlas, title, x + 30.0, y + 7.0, 0xFF50_0050, false);
            batch.text_styled(atlas, description, x + 30.0, y + 18.0, 0xFF00_0000, false);
            let start = batch.vertices.len();
            self.draw_item_model(batch, &ItemStack::new(station, 1), x + 3.0, y + 3.0);
            batch.scale_since(start, x, y, 0.6, 0.6);
            self.draw_item_model(batch, item, x + 8.0, y + 8.0);
            return;
        }
        let atlas = &self.gui.atlas;
        batch.sprite(atlas, "gui/sprites/toast/advancement", x, y);
        let (_, color) = toast_label(frame);
        // AdvancementToast.extractRenderState: a title of one line sits under
        // the frame's label; a longer one is wrapped at 125, the label fading
        // out first (to 1.5 s) and the lines fading in after it over 0.3 s.
        let lines = atlas.font.split(&description.resolve_legacy(), 125.0);
        let label = title;
        let rgb = color & 0x00FF_FFFF;
        if let [line] = lines.as_slice() {
            batch.text_styled(atlas, label, x + 30.0, y + 7.0, color, false);
            batch.text_styled(atlas, line, x + 30.0, y + 18.0, u32::MAX, false);
        } else if fully_for < 1500 {
            let fade = ((1500 - fully_for) as f32 / 300.0).clamp(0.0, 1.0);
            let alpha = (fade * 255.0).floor() as u32;
            if alpha != 0 {
                batch.text_styled(atlas, label, x + 30.0, y + 11.0, alpha << 24 | rgb, false);
            }
        } else {
            let fade = ((fully_for - 1500) as f32 / 300.0).clamp(0.0, 1.0);
            let alpha = (fade * 252.0).floor() as u32;
            if alpha != 0 {
                let mut line_y = y + (16 - lines.len() as i32 * 9 / 2) as f32;
                for line in &lines {
                    batch.text_styled(
                        atlas,
                        line,
                        x + 30.0,
                        line_y,
                        alpha << 24 | 0x00FF_FFFF,
                        false,
                    );
                    line_y += 9.0;
                }
            }
        }
        self.draw_fake_item(batch, icon, x + 8.0, y + 8.0);
    }
}
/// Assign free slots in `0..Game::TOAST_SLOTS` to queued toasts in FIFO order.
/// Returns whether any newly admitted toast is a challenge advancement (for its sound).
fn admit_queued_toasts(toasts: &mut VecDeque<Toast>, mut used: u32) -> bool {
    let mut challenge_sound = false;
    for t in toasts {
        if t.slot.is_some() {
            continue;
        }
        let Some(slot) = (0..Game::TOAST_SLOTS).find(|s| used & (1 << s) == 0) else {
            break;
        };
        used |= 1 << slot;
        t.slot = Some(slot);
        challenge_sound |= !t.is_recipe() && t.frame == Frame::Challenge;
    }
    challenge_sound
}

/// The toast's frame label and its colour (`AdvancementToast`: -30465, pink,
/// for a challenge, else -256, yellow), packed as `hud::rgba` for the batch.
fn toast_label(frame: Frame) -> (&'static str, u32) {
    match frame {
        Frame::Task => ("advancements.toast.task", rgba(255, 255, 0, 255)),
        Frame::Goal => ("advancements.toast.goal", rgba(255, 255, 0, 255)),
        Frame::Challenge => ("advancements.toast.challenge", rgba(255, 136, 255, 255)),
    }
}
/// `Advancement.name`: the bracketed title in the frame's colour, with the
/// description on hover; the id when there is no display.
pub(super) fn adv_name(a: &adv::Advancement) -> Text {
    let Some(d) = &a.display else {
        return Text::literal(a.id.clone());
    };
    let color = frame_color(d.frame);
    let title = text_of(&d.title).with_style(&Style {
        hover: Some(std::sync::Arc::new(decorate_name(d))),
        ..Style::default()
    });
    Text::translate("chat.square_brackets", &[title]).with_color(color)
}
fn frame_color(frame: Frame) -> u32 {
    match frame {
        Frame::Challenge => text::DARK_PURPLE,
        _ => text::GREEN,
    }
}
/// `Advancement.decorateName`: a copy of the title with the frame's colour
/// under its own style (mergeStyles), then a new line and the description
/// after the title's own siblings, so both inherit the title's root style.
/// Built on the title's JSON (a list as its first element with the rest as
/// siblings): a parsed Text moves a styled root's style down a level once it
/// has siblings.
fn decorate_name(d: &adv::Display) -> Text {
    let mut component = match horizon_client::scoreboard::canonical_component(&d.title) {
        Value::String(s) => serde_json::json!({ "text": s }),
        c => c,
    };
    if let Some(o) = component.as_object_mut() {
        let frame = Text::empty().with_color(frame_color(d.frame)).component();
        o.entry("color").or_insert_with(|| frame["color"].clone());
        let extra = o.entry("extra").or_insert_with(|| serde_json::json!([]));
        if let Some(extra) = extra.as_array_mut() {
            extra.extend(["\n".into(), d.description.clone()]);
        }
    }
    text_of(&component).with_component(component)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn helmet_wear_reports_the_old_stack_and_the_unclamped_damage() {
        const ID: &str = "testmod:wear";
        let scratch = std::env::temp_dir().join(format!("helmet-wear-{}", std::process::id()));
        let dir = scratch.join("data/testmod/advancement");
        std::fs::create_dir_all(&dir).unwrap();
        // An iron helmet has 165 points. At 164, a hit of 8 takes 2: damage 166, one past the
        // maximum, so durability -1, and a delta of -2 from the damage the stack had.
        std::fs::write(
            dir.join("wear.json"),
            r#"{
            "criteria": {
                "worn": {
                    "trigger": "minecraft:item_durability_changed",
                    "conditions": {
                        "durability": {"min": -1, "max": -1},
                        "delta": {"min": -2, "max": -2}
                    }
                }
            },
            "requirements": [["worn"]]
        }"#,
        )
        .unwrap();
        super::super::native_entity_refs::tests::with_game(|game| {
            game.adv.tree = Arc::new(Tree::load(&scratch.join("data")));
            let origin = horizon_core::geometry::Vec3::ZERO;
            game.player =
                Some(horizon_client::motion::PlayerMotion::new(game.motion, origin).unwrap());
            let mut helmet = ItemStack::new("minecraft:iron_helmet", 1);
            helmet.damage = 164;
            game.armor[0] = Some(helmet);
            let source =
                horizon_client::health::NO_ATTACK.player_source("minecraft:falling_anvil", 0);
            game.hurt_helmet(&source, 8.0);
            assert_eq!(game.armor[0], None);
            assert!(game.adv.progress.has(ID, "worn"));
        });
        std::fs::remove_dir_all(scratch).unwrap();
    }

    /// `AdvancementRewards.grant` with a full inventory: the remainder
    /// leaves by `player.drop(rest, false)` (main-hand swing, from the
    /// eyes along the view over `eyeY - 0.3`, the player's own random),
    /// then `setNoPickUpDelay` and `setTarget(player.getUUID())`.
    #[test]
    #[ignore = "daily"]
    fn reward_loot_remainder_drops_targeted_at_the_eyes_with_view_motion() {
        super::super::native_entity_refs::tests::with_game(|game| {
            let at = Vec3::new(8.5, 64.0, 8.5);
            game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, at).unwrap());
            game.yaw = 90.0;
            game.pitch = 0.0;
            for slot in &mut game.inventory {
                *slot = Some(ItemStack::new("minecraft:stone", 64));
            }
            game.offhand = Some(ItemStack::new("minecraft:stone", 64));
            let uuid = game.acting_player_uuid();
            let eye = game.eye_position().unwrap();
            let mut random = game.player.as_ref().unwrap().random.clone();
            let velocity =
                horizon_client::entities::drop_motion(&mut random, game.yaw, game.pitch, false);
            let before = game.dropped.len();
            let advancement = adv::Advancement {
                id: "test:reward_loot".to_owned(),
                parent: None,
                display: None,
                criteria: vec![],
                requirements: vec![],
                rewards: adv::Rewards {
                    loot: vec!["minecraft:gameplay/cat_morning_gift".to_owned()],
                    ..adv::Rewards::default()
                },
            };
            game.grant_rewards(&advancement);
            assert_eq!(game.dropped.len(), before + 1, "the remainder drops");
            let item = game.dropped.iter().last().unwrap();
            assert_eq!(item.target, Some(uuid), "only the rewarded player");
            assert_eq!(item.pickup_delay, 0, "setNoPickUpDelay");
            assert_eq!(
                [item.position.x, item.position.y, item.position.z],
                [eye[0], eye[1] - f64::from(0.3f32), eye[2]],
                "eyeY - 0.3"
            );
            assert_eq!(
                [item.velocity.x, item.velocity.y, item.velocity.z],
                velocity,
                "the view motion from the player's random"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn toast_admission_cancels_edits_and_preserves_queue_behavior() {
        use mod_api::{ClientHost, Flow, Hooks, ModEntry, ToastAddEvent, ToastKind};
        struct Listener;
        #[mod_api::__subscriptions]
        impl Hooks for Listener {
            fn toast_add(&self, _: &dyn ClientHost, event: &mut ToastAddEvent<'_>) -> Flow {
                match event.description.as_ref().map(|text| &text.content) {
                    Some(mod_api::text::TextContent::Literal(value)) if value == "cancel" => {
                        Flow::Cancel
                    }
                    Some(mod_api::text::TextContent::Literal(value)) if value == "edit" => {
                        *event.title = mod_api::Text::literal("replacement");
                        event.title.style.color = Some("#123456".into());
                        *event.description = Some(mod_api::Text::literal("changed"));
                        Flow::Continue
                    }
                    _ => Flow::Continue,
                }
            }
        }
        let mods: mod_api::Mods = vec![ModEntry::new("toasts", Box::new(Listener))].into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.options.execution_role = super::super::execution_role::ExecutionRole::Client;
                game.adv.toasts.clear();
                let advancement = |name: &str| Toast {
                    icon: ItemStack::new("minecraft:stone", 1),
                    frame: Frame::Challenge,
                    title: Text::translate("advancements.toast.challenge", &[]),
                    description: Some(Text::literal(name)),
                    slide: Slide::default(),
                    slot: None,
                    recipes: vec![],
                    changed: false,
                    last_changed: 0,
                };
                game.add_advancement_toast(advancement("cancel"));
                assert!(game.adv.toasts.is_empty());
                game.add_advancement_toast(advancement("untouched"));
                let original = &game.adv.toasts[0];
                assert_eq!(
                    original.title.component(),
                    serde_json::json!({"translate": "advancements.toast.challenge"})
                );
                assert_eq!(original.description.as_ref().unwrap().plain(), "untouched");
                assert_eq!(original.icon, ItemStack::new("minecraft:stone", 1));
                assert!(original.slot.is_none());
                assert!(
                    original.slide.origin.is_none(),
                    "not animated before admission"
                );
                game.add_advancement_toast(advancement("edit"));
                let edited = &game.adv.toasts[1];
                assert_eq!(edited.title.plain(), "replacement");
                assert_eq!(edited.title.component()["color"], "#123456");
                assert_eq!(edited.description.as_ref().unwrap().plain(), "changed");
                assert_eq!(edited.frame, Frame::Challenge);
                for kind in [
                    ToastKind::Recipe,
                    ToastKind::Tutorial,
                    ToastKind::System,
                    ToastKind::Other,
                ] {
                    let mut title = Text::literal("title");
                    let mut description = Some(Text::literal("cancel"));
                    assert!(!game.add_toast(kind, &mut title, &mut description));
                }
                let mut system = horizon_client::toasts::SystemToast::new("system".into(), None);
                system.message = Some(Text::literal("edit"));
                let system = game.add_system_toast(system).unwrap();
                assert_eq!(system.title.plain(), "replacement");
                assert_eq!(system.message.unwrap().plain(), "changed");
                for role in [
                    super::super::execution_role::ExecutionRole::IntegratedServer,
                    super::super::execution_role::ExecutionRole::DedicatedServer,
                ] {
                    game.options.execution_role = role;
                    let mut title = Text::literal("server");
                    let mut description = Some(Text::literal("edit"));
                    assert!(!game.add_toast(ToastKind::Advancement, &mut title, &mut description));
                    assert_eq!(title.plain(), "server", "server must not invoke listener");
                    assert_eq!(description.unwrap().plain(), "edit");
                }
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mob_name_components_read_live_text_without_saved_nbt() {
        use crate::game::commands::Target;
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();
        let kind = game.res.mob_types()["minecraft:pig"].clone();
        game.mobs.push(horizon_client::mobs::Mob::new(
            12500,
            kind,
            Vec3::new(4.5, 200.0, 4.5),
            0.0,
        ));
        let matches = |game: &Game<'_>, key: &str, want: Value| {
            let view = game.entity_view_of(Target::Mob(12500));
            assert_eq!(view.kind, "minecraft:pig");
            assert!(view.nbt.is_none());
            let mut predicate = serde_json::Map::new();
            predicate.insert(
                key.into(),
                serde_json::json!({"minecraft:custom_name": want}),
            );
            adv::entity(
                &Value::Object(predicate),
                &view,
                &View(game),
                [4.5, 200.0, 4.5],
            )
        };
        for key in ["components", "minecraft:components"] {
            assert!(!matches(&game, key, serde_json::json!("Bob")));
        }
        for (name, unequal) in [
            (serde_json::json!("Bob"), serde_json::json!("minecraft:Bob")),
            (serde_json::json!("minecraft:Bob"), serde_json::json!("Bob")),
            (
                serde_json::json!({"text": "Bob", "color": "red", "bold": true}),
                serde_json::json!("Bob"),
            ),
            (
                serde_json::json!({"text": "B", "extra": [{"text": "ob"}]}),
                serde_json::json!("Bob"),
            ),
        ] {
            let text = horizon_client::scoreboard::comp_text(&name);
            game.mobs[0].custom_name = Some(text.plain());
            game.mobs[0].custom_name_text = Some(text);
            for key in ["components", "minecraft:components"] {
                assert!(matches(&game, key, name.clone()), "{key}: {name}");
                assert!(!matches(&game, key, unequal.clone()), "{key}: {unequal}");
            }
        }
        // A mod can set the plain name without storing a styled component.
        game.mobs[0].custom_name = Some("Bob".to_owned());
        game.mobs[0].custom_name_text = None;
        for key in ["components", "minecraft:components"] {
            assert!(matches(&game, key, serde_json::json!("Bob")));
            assert!(!matches(&game, key, serde_json::json!("minecraft:Bob")));
        }
        game.mobs[0].custom_name = None;
        game.mobs[0].custom_name_text = None;
        for key in ["components", "minecraft:components"] {
            assert!(!matches(&game, key, serde_json::json!("Bob")));
        }
    }

    /// `Sheep.get`, `Wolf.get`, `Villager.get`: `components` reads a mob's colour, sound variant
    /// and villager type.
    #[test]
    #[ignore = "daily"]
    fn mob_components_read_colours_sounds_and_types() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        for (kind, data, id, value, other) in [
            ("sheep", "Color:14b", "sheep/color", "red", "white"),
            ("wolf", "CollarColor:11b", "wolf/collar", "blue", "red"),
            (
                "pig",
                r#"sound_variant:"minecraft:big""#,
                "pig/sound_variant",
                "minecraft:big",
                "minecraft:mini",
            ),
            (
                "villager",
                r#"VillagerData:{type:"minecraft:desert",profession:"minecraft:farmer",level:2}"#,
                "villager/variant",
                "desert",
                "snow",
            ),
        ] {
            let summon = format!("summon {kind} 4.5 200 4.5 {{NoAI:1b,NoGravity:1b,{data}}}");
            assert!(game.run_command(&summon), "{summon}");
            let mob = game.mobs.last().unwrap().id;
            let view = game.entity_view_of(crate::game::commands::Target::Mob(mob));
            for (value, holds) in [(value, true), (other, false)] {
                let mut wanted = serde_json::Map::new();
                wanted.insert(format!("minecraft:{id}"), value.into());
                let predicate = serde_json::json!({"components": wanted});
                let found = adv::entity(&predicate, &view, &View(&game), view.position);
                assert_eq!(found, holds, "{predicate}");
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn mob_predicate_view_reads_active_effect_instances() {
        use crate::game::commands::Target;
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();
        let kind = game.res.mob_types()["minecraft:zombie"].clone();
        let actor = |id| {
            let mut mob =
                horizon_client::mobs::Mob::new(id, kind.clone(), Vec3::new(4.5, 200.0, 4.5), 0.0);
            mob.no_ai = true;
            mob.no_gravity = true;
            mob
        };
        game.mobs.push(actor(32300));
        let matches = |game: &Game<'_>, id, effects: Value| {
            let view = game.entity_view_of(Target::Mob(id));
            assert_eq!(view.kind, "minecraft:zombie");
            adv::entity(
                &serde_json::json!({"minecraft:effects": effects}),
                &view,
                &View(game),
                [4.5, 200.0, 4.5],
            )
        };
        let speed_two = serde_json::json!({"minecraft:speed": {"amplifier": 2}});
        assert!(!matches(&game, 32300, speed_two.clone()));
        game.mobs[0].add_effect_with("minecraft:speed", -1, 2, false, false);
        let mut expected = horizon_client::mobs::StoredEffect::new("minecraft:speed", -1, 2);
        expected.show_icon = false;
        assert_eq!(game.mobs[0].extra.effects, vec![expected]);
        assert_eq!(
            game.entity_view_of(Target::Mob(32300)).effects,
            vec![adv::EffectView {
                id: "minecraft:speed".into(),
                amplifier: 2,
                duration: -1,
                ambient: false,
                visible: false,
            }]
        );
        assert!(matches(&game, 32300, speed_two));
        assert!(!matches(
            &game,
            32300,
            serde_json::json!({"minecraft:speed": {"amplifier": 5}})
        ));
        game.mobs[0].add_effect("minecraft:fire_resistance", 400, 0);
        assert!(matches(
            &game,
            32300,
            serde_json::json!({
                "minecraft:speed": {"amplifier": 2},
                "minecraft:fire_resistance": {"amplifier": 0, "duration": 400}
            })
        ));
        let mut finite = actor(32301);
        finite.add_effect("minecraft:speed", 400, 0);
        game.mobs.push(finite);
        assert!(matches(
            &game,
            32301,
            serde_json::json!({
                "minecraft:speed": {"amplifier": 0, "duration": 400}
            })
        ));
        assert!(!matches(
            &game,
            32301,
            serde_json::json!({
                "minecraft:speed": {"amplifier": 0, "duration": {"max": 399}}
            })
        ));
    }

    /// `Entity.getKnownMovement`: a mount a player controls (saddled, with
    /// the player on it) is read with its controller's movement, not its
    /// own velocity.
    #[test]
    #[ignore = "daily"]
    fn a_controlled_mounts_movement_is_its_players() {
        super::super::native_entity_refs::tests::with_game(|game| {
            let kind = game.res.mob_types()["minecraft:horse"].clone();
            let mut horse =
                horizon_client::mobs::Mob::new(32400, kind, Vec3::new(0.5, 64.0, 5.5), 0.0);
            horse.extra.set_saddled(true);
            horse.rider = Some(horizon_client::mobs::equine::Rider::default());
            horse.velocity = Vec3::new(0.0, 0.0, 9.0);
            horse.fall_distance = 2.5;
            game.mobs.push(horse);
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 5.5))
                    .unwrap(),
            );
            game.previous_position = Vec3::new(0.0, 64.0, 5.5);
            game.riding = Some(32400);
            let view = game.mob_entity(&game.mobs[0]);
            assert_eq!(
                view.movement.map(|m| (m.per_tick, m.fall_distance)),
                Some(([0.5, 0.0, 0.0], 2.5)),
                "the controller's move (0.5 a tick), the mount's fall distance"
            );
            assert!(adv::entity(
                &serde_json::json!({"minecraft:movement": {"speed": 10.0}}),
                &view,
                &View(game),
                view.position,
            ));
        });
    }

    /// A boat the window player rides alone is read with that player's
    /// move, not the boat's own velocity.
    #[test]
    #[ignore = "daily"]
    fn a_driven_boats_movement_is_the_window_players() {
        super::super::native_entity_refs::tests::with_game(|game| {
            let at = Vec3::new(0.5, 64.0, 5.5);
            let mut boat = super::super::boats::Boat::new(32430, "oak".into(), at, 0.0);
            boat.velocity = Vec3::new(0.0, 0.0, 9.0);
            game.boats.push(boat);
            game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, at).unwrap());
            game.previous_position = Vec3::new(0.0, 64.0, 5.5);
            game.riding = Some(32430);
            let view = game.boat_entity(&game.boats[0]);
            assert_eq!(view.movement.map(|m| m.per_tick), Some([0.5, 0.0, 0.0]));
        });
    }

    /// `EntityPredicate`'s vehicle is `Entity.getVehicle`, a minecart too. It
    /// was looked for among mobs and boats only.
    #[test]
    #[ignore = "daily"]
    fn a_minecart_is_the_vehicle_of_the_player_in_it() {
        use super::super::minecarts::{CartKind, Minecart};
        super::super::native_entity_refs::tests::with_game(|game| {
            let at = Vec3::new(0.5, 64.0, 5.5);
            game.carts
                .push(Minecart::new(32440, CartKind::Rideable, at));
            game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, at).unwrap());
            let rides = |game: &Game<'_>, kind: &str| {
                let player = game.player_entity_looking(true, true);
                let wanted = serde_json::json!({"minecraft:vehicle": {
                    "minecraft:entity_type": kind,
                    "minecraft:passenger": {"minecraft:entity_type": "minecraft:player"}}});
                adv::entity(&wanted, &player, &View(game), player.position)
            };
            assert!(!rides(game, "minecraft:minecart"), "not aboard yet");
            game.riding = Some(32440);
            assert!(rides(game, "minecraft:minecart"));
            assert!(!rides(game, "minecraft:oak_boat"));
            let cart_is = |game: &Game<'_>, wanted: serde_json::Value| {
                let player = game.player_entity_looking(true, true);
                let wanted = serde_json::json!({"minecraft:vehicle": wanted});
                adv::entity(&wanted, &player, &View(game), player.position)
            };
            let wet = |wet: bool| serde_json::json!({"minecraft:flags": {"is_in_water": wet}});
            let every_five = serde_json::json!({"minecraft:periodic_tick": 5});
            let burning = serde_json::json!({"minecraft:flags": {"is_on_fire": true}});
            assert!(!cart_is(game, burning.clone()));
            let fire = horizon_core::nbt::Tag::Short(40);
            let saved = horizon_core::nbt::Tag::compound([("Fire", fire)]);
            game.persist.raw.insert(32440, saved);
            assert!(cart_is(game, burning));
            for (in_water, ticks) in [(false, 10), (true, 11)] {
                game.carts.update(0, |c| {
                    c.in_water = in_water;
                    c.tick_count = ticks;
                });
                assert!(cart_is(game, wet(in_water)), "in water: {in_water}");
                assert!(!cart_is(game, wet(!in_water)), "in water: {in_water}");
                assert_eq!(cart_is(game, every_five.clone()), ticks == 10);
            }
        });
    }

    /// `Entity.getKnownMovement` fallback: a mount ridden without being
    /// controlled (unsaddled here, its rider holding no stick on a pig)
    /// is read with its own velocity, not left without movement.
    #[test]
    #[ignore = "daily"]
    fn an_uncontrolled_mount_reads_its_own_velocity() {
        super::super::native_entity_refs::tests::with_game(|game| {
            let kind = game.res.mob_types()["minecraft:horse"].clone();
            let mut horse =
                horizon_client::mobs::Mob::new(32420, kind, Vec3::new(0.5, 64.0, 5.5), 0.0);
            horse.rider = Some(horizon_client::mobs::equine::Rider::default());
            horse.velocity = Vec3::new(0.25, 0.0, 0.0);
            horse.fall_distance = 1.5;
            game.mobs.push(horse);
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 5.5))
                    .unwrap(),
            );
            game.previous_position = Vec3::new(0.0, 64.0, 5.5);
            game.riding = Some(32420);
            let view = game.mob_entity(&game.mobs[0]);
            assert_eq!(
                view.movement.map(|m| (m.per_tick, m.fall_distance)),
                Some(([0.25, 0.0, 0.0], 1.5)),
                "the uncontrolled mount's own velocity"
            );
        });
    }

    /// `EntityFlagsPredicate` asks the entity itself: a charged blaze is on
    /// fire though it is fire-immune, a fox crouches by its own flag and any
    /// other mob by its pose. A loot table's condition sees the same fire.
    #[test]
    #[ignore = "daily"]
    fn fire_and_sneaking_conditions_follow_the_mobs_own_answer() {
        use horizon_client::mobs::{Mob, drops, fox, sync};
        super::super::native_entity_refs::tests::with_game(|game| {
            let mob =
                |kind: &str| Mob::new(32430, game.res.mob_types()[kind].clone(), Vec3::ZERO, 0.0);
            let flags = |m: &Mob| {
                let view = game.mob_entity(m);
                let flag = |name: &str| {
                    let predicate = serde_json::json!({"minecraft:flags": {name: true}});
                    adv::entity(&predicate, &view, &View(game), view.position)
                };
                let loot = drops::loot_entity(m, None);
                (flag("is_on_fire"), loot.on_fire, flag("is_sneaking"))
            };
            let mut blaze = mob("minecraft:blaze");
            blaze.fire_ticks = 100;
            assert_eq!(flags(&blaze), (false, false, false));
            blaze.fire_ticks = 0;
            blaze.extra.flag = true;
            assert_eq!(flags(&blaze), (true, true, false));
            let mut fox = mob("minecraft:fox");
            fox.fire_ticks = 100;
            assert_eq!(flags(&fox), (true, true, false));
            fox.fire_ticks = 0;
            fox.extra.ints[0] |= fox::CROUCHING;
            assert_eq!(flags(&fox), (false, false, true));
            let mut cat = mob("minecraft:cat");
            assert_eq!(flags(&cat), (false, false, false));
            cat.extra.pose = sync::CROUCHING;
            assert_eq!(flags(&cat), (false, false, true));
        });
    }

    /// `PlayerPredicate.lookingAt`: the ray's entity test is
    /// `e -> !e.isSpectator()`, so a spectator in the crosshair is passed
    /// through to what stands behind it.
    #[test]
    #[ignore = "daily"]
    fn looking_at_passes_through_a_spectator_to_whats_behind() {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5))
                    .unwrap(),
            );
            game.yaw = 0.0;
            game.pitch = 0.0;
            // A spectator player mob (its flag set from the tab list,
            // `tick_entities`); a zombie stands in here so the kind tells
            // the two apart.
            let ghost_kind = game.res.mob_types()["minecraft:zombie"].clone();
            let mut ghost =
                horizon_client::mobs::Mob::new(32410, ghost_kind, Vec3::new(0.5, 64.0, 5.5), 0.0);
            ghost.extra.spectator = true;
            game.mobs.push(ghost);
            let pig_kind = game.res.mob_types()["minecraft:pig"].clone();
            game.mobs.push(horizon_client::mobs::Mob::new(
                32411,
                pig_kind,
                Vec3::new(0.5, 65.0, 9.5),
                0.0,
            ));
            let seen = game
                .looking_at_entity()
                .expect("the pig behind the spectator");
            assert_eq!(seen.kind, "minecraft:pig");
        });
    }

    #[test]
    fn looking_at_triggers_are_the_ones_that_ask() {
        let criterion = |trigger: &str, conditions: serde_json::Value| adv::Criterion {
            name: "c".into(),
            trigger: trigger.into(),
            conditions: horizon_world::lazy_json::LazyJson::new(&conditions),
        };
        let looking = serde_json::json!({"player": {"type": "minecraft:entity_properties",
            "entity": "this", "predicate": {"minecraft:type_specific/player":
            {"looking_at": {"minecraft:entity_type": "minecraft:oak_boat"}}}}});
        let reference = serde_json::json!({"player": [{"condition": "minecraft:reference",
            "name": "pack:looks"}]});
        let plain = serde_json::json!({"player": {"type": "minecraft:entity_properties",
            "entity": "this", "predicate": {"minecraft:flags": {"is_sneaking": true}}}});
        let mut tree = Tree::default();
        tree.list.push(adv::Advancement {
            id: "pack:a".into(),
            parent: None,
            display: None,
            criteria: vec![
                criterion("minecraft:using_item", looking),
                criterion("minecraft:location", reference),
                criterion("minecraft:tick", plain),
            ],
            requirements: Vec::new(),
            rewards: Default::default(),
        });
        tree.index_looking_at();
        assert!(tree.may_look("minecraft:using_item"));
        assert!(tree.may_look("minecraft:location"));
        assert!(!tree.may_look("minecraft:tick"));
    }

    #[test]
    fn nbt_triggers_are_the_ones_that_ask() {
        let criterion = |trigger: &str, conditions: serde_json::Value| adv::Criterion {
            name: "c".into(),
            trigger: trigger.into(),
            conditions: horizon_world::lazy_json::LazyJson::new(&conditions),
        };
        let nbt = serde_json::json!({"entity": [{"condition": "minecraft:entity_properties",
            "entity": "this", "predicate": {"minecraft:nbt": "{Variant:1}"}}]});
        let reference = serde_json::json!({"player": [{"condition": "minecraft:reference",
            "name": "pack:saved"}]});
        let plain = serde_json::json!({"entity": [{"condition": "minecraft:entity_properties",
            "entity": "this", "predicate": {"minecraft:flags": {"is_baby": true}}}]});
        let mut tree = Tree::default();
        tree.index_nbt();
        assert!(!tree.tests_nbt());
        tree.list.push(adv::Advancement {
            id: "pack:a".into(),
            parent: None,
            display: None,
            criteria: vec![
                criterion("minecraft:player_interacted_with_entity", nbt),
                criterion("minecraft:location", reference),
                criterion("minecraft:tame_animal", plain),
            ],
            requirements: Vec::new(),
            rewards: Default::default(),
        });
        tree.index_nbt();
        assert!(tree.tests_nbt());
        assert!(tree.may_test_nbt("minecraft:player_interacted_with_entity"));
        assert!(tree.may_test_nbt("minecraft:location"));
        assert!(!tree.may_test_nbt("minecraft:tame_animal"));
    }

    #[test]
    fn toast_labels_are_yellow_or_pink() {
        // The batch takes colours as `rgba`: 0xFFFF_FF00 there is cyan (#5850).
        for frame in [Frame::Task, Frame::Goal] {
            assert_eq!(toast_label(frame).1.to_le_bytes(), [255, 255, 0, 255]);
        }
        assert_eq!(
            toast_label(Frame::Challenge).1.to_le_bytes(),
            [255, 136, 255, 255]
        );
    }

    fn recipes(n: usize) -> Toast {
        Toast::recipe(
            (0..n)
                .map(|i| {
                    let item = ItemStack::new(&format!("minecraft:item_{i}"), 1);
                    ("minecraft:crafting_table".to_owned(), item)
                })
                .collect(),
        )
    }
    /// Drives a toast frame by frame (every `step` ms) and returns the slide
    /// portions at the given times and when it finished.
    fn run(toast: &mut Toast, step: i64, until: i64, at: &[i64]) -> (Vec<f32>, Option<i64>) {
        let mut slide = Slide::default();
        let mut seen = Vec::new();
        for now in (0..=until).step_by(step as usize) {
            let (_, finished) = slide.update(now, |f| toast.wants_show(f, 1.0));
            if finished {
                return (seen, Some(now));
            }
            if at.contains(&now) {
                seen.push(slide.portion);
            }
        }
        (seen, None)
    }

    #[test]
    fn titles_keep_their_siblings_and_styles() {
        let title = text_of(&serde_json::json!({
            "text": "",
            "extra": [{"text": "Quest ", "color": "gold"}, "Board"],
        }));
        assert_eq!(title.plain(), "Quest Board");
        assert_eq!(title.spans[0].style.color, Some(text::GOLD));
        assert_eq!(title.spans[1].style.color, None);
        let vanilla = text_of(&serde_json::json!({"translate": "advancements.story.root.title"}));
        assert_eq!(
            vanilla,
            Text::translate("advancements.story.root.title", &[])
        );
        assert_eq!(
            vanilla.translation_key(),
            Some("advancements.story.root.title")
        );
    }

    fn announced(title: Value, description: Value) -> adv::Advancement {
        adv::Advancement {
            id: "quests:board".into(),
            parent: None,
            display: Some(adv::Display {
                icon: horizon_client::items::ItemStack::new("minecraft:book", 1),
                title,
                description,
                frame: Frame::Task,
                background: None,
                show_toast: true,
                announce: true,
                hidden: false,
            }),
            criteria: Vec::new(),
            requirements: Vec::new(),
            rewards: adv::Rewards::default(),
        }
    }
    /// The chat hover: the JSON a client receives, and the spans drawn here.
    fn hover(a: &adv::Advancement) -> (Value, Text) {
        let local = decorate_name(a.display.as_ref().unwrap());
        let sent = adv_name(a).component()["with"][0]["hover_event"]["value"].clone();
        (sent, local)
    }

    #[test]
    fn chat_hover_keeps_the_titles_siblings_before_the_description() {
        let a = announced(
            serde_json::json!({"text": "", "extra": [{"text": "Quest ", "color": "gold"}, "Board"]}),
            serde_json::json!("Open the board"),
        );
        let (sent, local) = hover(&a);
        let sent = horizon_client::scoreboard::comp_text(&sent);
        assert_eq!(sent.plain(), "Quest Board\nOpen the board");
        let colors = |t: &Text| t.spans.iter().map(|s| s.style.color).collect::<Vec<_>>();
        let (gold, green) = (Some(text::GOLD), Some(text::GREEN));
        assert_eq!(colors(&sent), [gold, green, green, green]);
        // The spans drawn here come from the same JSON a client receives.
        assert_eq!(colors(&local), colors(&sent));
    }

    #[test]
    fn chat_hover_description_takes_a_styled_titles_own_style() {
        // mergeStyles keeps the title's gold; the description inherits it.
        let object = announced(
            serde_json::json!({"text": "Quest", "color": "gold", "bold": true, "extra": [" Board"]}),
            serde_json::json!("Open the board"),
        );
        let list = announced(
            serde_json::json!([{"text": "Quest", "color": "gold", "bold": true}, " Board"]),
            serde_json::json!("Open the board"),
        );
        for a in [object, list] {
            let (sent, local) = hover(&a);
            let sent = horizon_client::scoreboard::comp_text(&sent);
            assert_eq!(sent.plain(), "Quest Board\nOpen the board");
            let last = &sent.spans.last().unwrap().style;
            assert_eq!((last.color, last.bold), (Some(text::GOLD), Some(true)));
            assert_eq!(local.spans.last().unwrap().style, *last);
        }
    }

    #[test]
    fn chat_hover_of_a_vanilla_advancement() {
        let a = announced(
            serde_json::json!({"translate": "advancements.story.root.title"}),
            serde_json::json!({"translate": "advancements.story.root.description"}),
        );
        assert_eq!(
            hover(&a).0,
            serde_json::json!({
                "translate": "advancements.story.root.title",
                "color": "green",
                "extra": ["\n", {"translate": "advancements.story.root.description"}],
            })
        );
    }

    #[test]
    fn held_toasts_wait_in_the_queue_until_last_holder_releases_or_unloads() {
        use crate::game::native_hooks::ToastHolds;
        use mod_api::content::crash::{ModCall, enter_native_mod};
        use mod_api::{Hooks, ModEntry};

        struct DummyMod;
        #[mod_api::__subscriptions]
        impl Hooks for DummyMod {}

        let call = |id: &'static str| ModCall {
            id,
            hook: "toast_hold_test",
            part: None,
        };
        let challenge = |name: &str| Toast {
            icon: ItemStack::new("minecraft:stone", 1),
            frame: Frame::Challenge,
            title: Text::translate("advancements.toast.challenge", &[]),
            description: Some(Text::literal(name)),
            slide: Slide::default(),
            slot: None,
            recipes: vec![],
            changed: false,
            last_changed: 0,
        };
        let occupied = |toasts: &VecDeque<Toast>| {
            toasts
                .iter()
                .filter_map(|t| t.slot)
                .fold(0u32, |used, slot| used | (1 << slot))
        };

        let holds = ToastHolds::default();
        let admit = |toasts: &mut VecDeque<Toast>| {
            let used = holds.blocked_slots(occupied(toasts), Game::TOAST_SLOTS);
            admit_queued_toasts(toasts, used)
        };
        let mut toasts = VecDeque::new();
        toasts.push_back(challenge("already_shown"));

        let mods: mod_api::Mods = vec![
            ModEntry::new("alpha", Box::new(DummyMod)),
            ModEntry::new("beta", Box::new(DummyMod)),
        ]
        .into();
        mod_platform::testing::with_mods(mods, || {
            // Outside a mod call: refused and holds nothing.
            assert!(!holds.set_for_current_mod(true));
            assert!(!holds.is_held());

            // Unknown mod: refused and holds nothing.
            {
                let _unknown = enter_native_mod(call("unknown"));
                assert!(!holds.set_for_current_mod(true));
            }
            assert!(!holds.is_held());

            // Admit one toast before holding: it takes slot 0.
            assert!(admit(&mut toasts));
            assert_eq!(toasts[0].slot, Some(0));

            // Both mods hold independently.
            {
                let _alpha = enter_native_mod(call("alpha"));
                assert!(holds.set_for_current_mod(true));
            }
            {
                let _beta = enter_native_mod(call("beta"));
                assert!(holds.set_for_current_mod(true));
            }
            assert!(holds.is_held());

            // Newly queued toasts wait without taking slots while slot 0 stays shown.
            toasts.push_back(challenge("first"));
            toasts.push_back(challenge("second"));
            assert!(!admit(&mut toasts));
            assert_eq!(toasts[0].slot, Some(0));
            assert_eq!(toasts[1].slot, None);
            assert_eq!(toasts[2].slot, None);

            // Releasing alpha keeps the hold because beta is still holding.
            {
                let _alpha = enter_native_mod(call("alpha"));
                assert!(holds.set_for_current_mod(false));
            }
            assert!(holds.is_held());
            assert!(!admit(&mut toasts));
            assert_eq!(toasts[1].slot, None);
            assert_eq!(toasts[2].slot, None);

            // Releasing beta lets queued toasts enter free slots in FIFO order.
            {
                let _beta = enter_native_mod(call("beta"));
                assert!(holds.set_for_current_mod(false));
            }
            assert!(!holds.is_held());
            assert!(admit(&mut toasts));
            assert_eq!(toasts[0].slot, Some(0));
            assert_eq!(toasts[1].slot, Some(1));
            assert_eq!(toasts[2].slot, Some(2));
            assert_eq!(toasts[1].description.as_ref().unwrap().plain(), "first");
            assert_eq!(toasts[2].description.as_ref().unwrap().plain(), "second");

            // Disabling a holding mod releases its hold and does not resurrect it on re-enable.
            {
                let _alpha = enter_native_mod(call("alpha"));
                assert!(holds.set_for_current_mod(true));
            }
            toasts.push_back(challenge("after_disable"));
            assert!(!admit(&mut toasts));
            assert_eq!(toasts[3].slot, None);

            assert!(mod_api::__private::set_mod_enabled("alpha", false));
            assert!(!holds.is_held());
            assert!(admit(&mut toasts));
            assert_eq!(toasts[3].slot, Some(3));
            assert!(mod_api::__private::set_mod_enabled("alpha", true));
            assert!(!holds.is_held());

            // Hold with beta so we can verify unloading beta drops its hold.
            {
                let _beta = enter_native_mod(call("beta"));
                assert!(holds.set_for_current_mod(true));
            }
            assert!(holds.is_held());
        });

        // After beta is unloaded (no longer in installed mods), its hold is released.
        let without_beta: mod_api::Mods = vec![ModEntry::new("alpha", Box::new(DummyMod))].into();
        mod_platform::testing::with_mods(without_beta, || {
            toasts.push_back(challenge("after_unload"));
            assert!(!holds.is_held());
            assert!(admit(&mut toasts));
            assert_eq!(toasts[4].slot, Some(4));
        });
    }

    #[test]
    fn toasts_slide_in_squared_and_out_after_five_seconds() {
        let mut toast = recipes(1);
        let (portions, finished) = run(&mut toast, 10, 10_000, &[0, 300, 600, 3000]);
        // (300 / 600)² = 0.25: ToastInstance.calculateVisiblePortion.
        assert_eq!(portions, [0.0, 0.25, 1.0, 1.0]);
        // Fully in at 600, shown 5000 ms, out over 600 more.
        assert!(
            finished.is_some_and(|t| (6200..=6220).contains(&t)),
            "{finished:?}"
        );
    }

    #[test]
    fn the_first_update_plays_the_show_sound_and_the_hide_sound_follows() {
        let mut toast = recipes(1);
        let mut slide = Slide::default();
        assert_eq!(slide.update(0, |f| toast.wants_show(f, 1.0)).0, Some(true));
        assert_eq!(slide.update(100, |f| toast.wants_show(f, 1.0)).0, None);
        assert_eq!(
            slide.update(5600, |f| toast.wants_show(f, 1.0)).0,
            Some(false)
        );
    }

    #[test]
    fn recipe_toasts_cycle_through_their_displays_over_the_display_time() {
        let toast = recipes(4);
        let shown: Vec<usize> = [0, 1249, 1250, 2500, 3750, 4999, 5000]
            .iter()
            .map(|&t| toast.displayed_recipe(t, 1.0))
            .collect();
        assert_eq!(shown, [0, 0, 1, 2, 3, 3, 0]);
        // notificationDisplayTime doubles each turn.
        assert_eq!(toast.displayed_recipe(2500, 2.0), 1);
    }

    #[test]
    fn unlocking_more_recipes_keeps_the_toast_up_five_more_seconds() {
        let mut toast = recipes(1);
        let mut slide = Slide::default();
        let mut finished = None;
        for now in (0..=20_000).step_by(10) {
            if now == 4000 {
                toast.add_recipes(recipes(1).recipes);
            }
            if slide.update(now, |f| toast.wants_show(f, 1.0)).1 {
                finished = Some(now);
                break;
            }
        }
        assert_eq!(toast.recipes.len(), 2);
        // lastChanged moved to 3400 ms fully shown: hidden at 8400 + 600.
        assert!(
            finished.is_some_and(|t| (9600..=9620).contains(&t)),
            "{finished:?}"
        );
    }
}
#[cfg(test)]
mod structure_tag_tests {
    use super::View;
    use crate::game::Game;
    use horizon_client::advancements::{World, id_matches};
    use serde_json::json;

    /// `LocationPredicate.structures` names a `#tag`: the game's own
    /// `worldgen/structure` tags, and with a world's data packs theirs over
    /// the game's.
    #[test]
    #[ignore = "daily"]
    fn location_structure_tags_hold_their_structures() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root.clone(),
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        let set = |s: &str| json!(s);
        let holds = |game: &Game, tag: &str, id: &str| {
            id_matches(&set(tag), "worldgen/structure", id, &View(game))
        };
        // A world without packs: the game's own tags.
        assert!(game.world_tables.is_none());
        assert!(holds(
            &game,
            "#minecraft:village",
            "minecraft:village_taiga"
        ));
        assert!(holds(&game, "#shipwreck", "minecraft:shipwreck_beached"));
        assert!(!holds(&game, "#minecraft:village", "minecraft:shipwreck"));
        assert!(!View(&game).in_tag("worldgen/structure", "mypack:village", "minecraft:igloo"));

        // A pack's own tag (nesting the game's) and an addition to the game's.
        let dir =
            std::env::temp_dir().join(format!("horizon-structure-tags-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pack = dir.join("datapacks").join("mypack");
        let tags = pack.join("data/mypack/tags/worldgen/structure");
        let game_tags = pack.join("data/minecraft/tags/worldgen/structure");
        std::fs::create_dir_all(&tags).unwrap();
        std::fs::create_dir_all(&game_tags).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"fixture"}}"#,
        )
        .unwrap();
        std::fs::write(
            tags.join("village.json"),
            r##"{"values": ["#minecraft:village", "minecraft:igloo"]}"##,
        )
        .unwrap();
        std::fs::write(
            game_tags.join("shipwreck.json"),
            r#"{"values": ["minecraft:ocean_ruin_cold"]}"#,
        )
        .unwrap();
        let settings = json!({"enabled": ["file/mypack"], "disabled": []});
        std::fs::write(dir.join("datapacks.json"), settings.to_string()).unwrap();
        game.world_root = dir.clone();
        let stack = crate::game::functions::pack_stack(
            &dir,
            &root,
            &horizon_assets::resource_source::ResourceSource::directory(root.clone()),
            &Default::default(),
            false,
            &[],
            &[],
        );
        let (tables, _, _) = game.stage_world_tables(&stack, false, &root).unwrap();
        game.world_tables = tables;
        assert!(game.world_tables.is_some());
        assert!(holds(&game, "#mypack:village", "minecraft:igloo"));
        assert!(holds(&game, "#mypack:village", "minecraft:village_plains"));
        assert!(!holds(&game, "#mypack:village", "minecraft:shipwreck"));
        assert!(holds(
            &game,
            "#minecraft:shipwreck",
            "minecraft:ocean_ruin_cold"
        ));
        assert!(holds(&game, "#minecraft:shipwreck", "minecraft:shipwreck"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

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
mod custom_data_equipment_tests {
    use super::*;
    use horizon_client::{mobs::finalize, save};
    use horizon_core::nbt::{Tag, parse_snbt};
    use horizon_core::position::BlockPos;

    fn item_predicate(pattern: &str) -> Value {
        serde_json::json!({"items":"minecraft:stick","count":1,
            "predicates":{"minecraft:custom_data":pattern}})
    }
    fn condition(pattern: &str) -> Value {
        serde_json::json!({"type":"minecraft:entity_properties","entity":"this",
            "predicate":{"minecraft:entity_type":"minecraft:pig",
                "minecraft:equipment":{"mainhand":item_predicate(pattern)}}})
    }

    #[test]
    #[ignore = "daily"]
    fn actual_mob_equipment_projects_typed_custom_data_into_named_predicate_evaluation() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.block_ticks
                .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            assert!(game.run_command("forceload add 0 0"));
            assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
            let clock = game.world.game_time;
            let rich = r#"{h289:1b,nested:{k:7,extra:9},entries:[{k:1b,extra:2b},{k:2b}],wide:9007199254740993L,spare:"keep"}"#;
            let mut failures = Vec::new();
            for (i, data) in [(1, Some(rich)), (2, None)] {
                let uuid = [289, 1, 0, i];
                let actor = format!("00000121-0000-0001-0000-{i:012x}");
                let components = data.map_or(String::new(), |d| {
                    format!(",components:{{\"minecraft:custom_data\":{d}}}")
                });
                let x = f64::from(i) + 0.5;
                assert!(game.run_command(&format!(
                "summon minecraft:pig {x} 200 4.5 {{UUID:[I;289,1,0,{i}],NoAI:1b,NoGravity:1b,Silent:1b,PersistenceRequired:1b,Health:10f,equipment:{{mainhand:{{id:\"minecraft:stick\",count:1{components}}}}}}}"
            )));
                assert!(game.world.loaded(i, 4));
                assert_eq!(
                    &*game.res.facts().get(game.world.block(i, 199, 4)).name,
                    "minecraft:stone"
                );
                assert!(game.run_command(&format!("execute as {actor} if entity @s[type=pig,nbt={{UUID:[I;289,1,0,{i}],NoAI:1b,Health:10f,Pos:[{x}d,200d,4.5d]}}]")));
                let id = *game
                    .persist
                    .uuids
                    .iter()
                    .find(|(_, value)| **value == uuid)
                    .expect("actual admitted UUID")
                    .0;
                let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
                assert!(mob.no_ai);
                let stack = finalize::item_stack(mob, finalize::MAINHAND)
                    .expect("actual loaded equipment stack");
                assert_eq!((&*stack.item, stack.count), ("minecraft:stick", 1));
                let saved = save::item_to_nbt(&stack);
                if let Some(data) = data {
                    let (expected, used) = parse_snbt(data).unwrap();
                    assert_eq!(used, data.len());
                    assert_eq!(
                        saved
                            .get("components")
                            .and_then(|t| t.get("minecraft:custom_data")),
                        Some(&expected)
                    );
                    assert_eq!(
                        stack.custom_data().unwrap().get(&"h289".into()),
                        Some(&Tag::Byte(1))
                    );
                    assert_eq!(
                        stack.custom_data().unwrap().get(&"wide".into()),
                        Some(&Tag::Long(9_007_199_254_740_993))
                    );
                    // Contradictory retained raw equipment must not replace actual stack state.
                    let (wrong, _) = parse_snbt(r#"{equipment:{mainhand:{id:"minecraft:stick",count:1,components:{"minecraft:custom_data":{h289:2b}}}}}"#).unwrap();
                    let raw = game
                        .persist
                        .raw
                        .entry(id)
                        .or_insert_with(|| Tag::Compound(Default::default()));
                    let Tag::Compound(raw) = raw else {
                        panic!("actual raw compound")
                    };
                    raw.insert("equipment".into(), wrong.get("equipment").unwrap().clone());
                    assert!(game.run_command(&format!("execute if data entity {actor} equipment.mainhand.components{{\"minecraft:custom_data\":{{h289:1b}}}}")));
                } else {
                    assert!(stack.custom_data().is_none());
                    assert!(game.run_command(&format!("execute unless data entity {actor} equipment.mainhand.components.\"minecraft:custom_data\"")));
                }
                let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
                let view = game.mob_entity(mob);
                assert_eq!(
                    (
                        &*view.equipment[0].as_ref().unwrap().id,
                        view.equipment[0].as_ref().unwrap().count
                    ),
                    ("minecraft:stick", 1)
                );
                let probes: Vec<(&str, bool)> = if data.is_some() {
                    vec![
                        ("{h289:1b}", true),
                        ("{nested:{k:7}}", true),
                        ("{entries:[{k:2b}]}", true),
                        ("{entries:[{k:2b},{k:1b}]}", true),
                        ("{wide:9007199254740993L}", true),
                        ("{}", true),
                        ("{h289:2b}", false),
                        ("{h289:1}", false),
                        ("{missing:1b}", false),
                        ("{entries:[]}", false),
                        ("{wide:9007199254740992L}", false),
                    ]
                } else {
                    vec![("{}", true), ("{h289:1b}", false)]
                };
                for (pattern, want) in probes {
                    let actual =
                        game.conditions_hold(&condition(pattern), Some(&view), [x, 200.0, 4.5]);
                    if actual != want {
                        failures.push((i, pattern, actual, want));
                    }
                }
                // A plain stack is matched on its custom data too.
                assert!(!game.loot_item_filter(&item_predicate("{h289:99b}"), &stack));
                assert_eq!(game.world.game_time, clock, "zero observation ticks");
            }
            assert!(
                failures.is_empty(),
                "actual mob-equipment custom_data mismatch: {failures:?}"
            );
        });
    }
}

#[cfg(test)]
mod movement_predicate_tests {
    use crate::game::game_tests::tests::server_game;
    use horizon_core::geometry::Vec3;
    use horizon_core::position::BlockPos;
    use serde_json::json;

    #[test]
    #[ignore = "daily"]
    fn actual_registered_movement_predicate_uses_admitted_mob() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        game.block_ticks
            .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        assert!(game.run_command("forceload add 0 0"));
        assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
        assert!(game.world.loaded(4, 4));
        let root = std::env::current_dir().unwrap().join("movement-world");
        let pack = root.join("datapacks/movement");
        let folder = pack.join("data/motion/predicate");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":"Movement fixture","min_format":[121,0],"max_format":[121,0]}}"#).unwrap();
        let entity =
            |p| json!({"type":"minecraft:entity_properties","entity":"this","predicate":p});
        let movement =
            |p| entity(json!({"minecraft:entity_type":"minecraft:pig","minecraft:movement":p}));
        let high = movement(json!({"x":{"min":100}}));
        let zero = movement(json!({"x":{"min":0,"max":0}}));
        let probes = [
            ("high", high.clone(), false),
            ("zero", zero.clone(), true),
            ("empty", movement(json!({})), true),
            (
                "not_high",
                json!({"type":"minecraft:inverted","term":high}),
                true,
            ),
            (
                "not_zero",
                json!({"type":"minecraft:inverted","term":zero}),
                false,
            ),
        ];
        for (name, p, _) in &probes {
            std::fs::write(folder.join(format!("{name}.json")), p.to_string()).unwrap();
        }
        std::fs::write(
            folder.join("identity.json"),
            entity(json!({"minecraft:entity_type":"minecraft:pig"})).to_string(),
        )
        .unwrap();
        std::fs::write(
            folder.join("always.json"),
            r#"{"type":"minecraft:all_of","terms":[]}"#,
        )
        .unwrap();
        game.world_root = root;
        game.reload_datapacks(false, &[]).unwrap();
        assert!(game.run_command("scoreboard objectives add motion dummy"));
        assert!(game.run_command("execute if predicate motion:always"));
        let clock = game.world.game_time;
        let actor = "000002a1-0000-0000-0000-000000000001";
        assert!(game.run_command("summon pig 4.5 200 4.5 {UUID:[I;673,0,0,1],NoAI:1b,NoGravity:1b,Health:10f,Motion:[0d,0d,0d]}"));
        assert!(game.run_command(&format!("execute as {actor} if entity @s[type=pig,nbt={{UUID:[I;673,0,0,1],Health:10f,Pos:[4.5d,200d,4.5d],Motion:[0d,0d,0d],NoAI:1b,NoGravity:1b}}]")));
        assert!(game.run_command(&format!("execute as {actor} if predicate motion:identity")));
        let id = *game
            .persist
            .uuids
            .iter()
            .find(|(_, u)| **u == [673, 0, 0, 1])
            .unwrap()
            .0;
        let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
        assert_eq!(mob.velocity, Vec3::ZERO);
        assert_eq!(mob.fall_distance, 0.0);
        assert!(mob.no_ai && mob.no_gravity);
        assert!(mob.extra.mount.is_none());
        let view = game.entity_view_of(super::super::commands::Target::Mob(id));
        assert_eq!(view.kind, "minecraft:pig");
        let mut failures = Vec::new();
        for (name, p, want) in probes {
            assert!(
                game.fns
                    .store
                    .predicates
                    .contains_key(&format!("motion:{name}"))
            );
            let direct = game.conditions_hold(&p, Some(&view), [4.5, 200.0, 4.5]);
            if direct != want {
                failures.push(format!("direct {name}: {direct} != {want}"));
            }
            assert!(game.run_command("scoreboard players set result motion 91"));
            assert!(game.run_command("scoreboard players set success motion 17"));
            game.run_command(&format!("execute store result score result motion store success score success motion as {actor} if predicate motion:{name}"));
            for key in ["result", "success"] {
                let value = game.score.board.score(key, "motion").unwrap().value;
                if value != i32::from(want) {
                    failures.push(format!("registered {name} {key}: {value}"));
                }
            }
        }
        assert_eq!(game.world.game_time, clock, "zero observation ticks");
        assert!(
            failures.is_empty(),
            "actual movement predicate mismatches: {failures:?}"
        );
    }
}

/// A player's 41 slots in `Inventory` numbering, for
/// `native_player_inventory_changed`: the main inventory (0..36), the armour
/// feet to head (36..40; `armor` holds it head first), the off hand (40).
pub(super) fn inventory_slots(
    inventory: &[Option<ItemStack>],
    armor: &[Option<ItemStack>; 4],
    offhand: &Option<ItemStack>,
) -> Vec<Option<ItemStack>> {
    let mut slots: Vec<Option<ItemStack>> = inventory.iter().take(36).cloned().collect();
    slots.resize(36, None);
    slots.extend(armor.iter().rev().cloned());
    slots.push(offhand.clone());
    slots
}

#[cfg(test)]
mod slots_tests {
    use super::*;

    /// `Player.getSlot`'s slots this view supplies: the inventory in its
    /// vanilla ids, the hands and armour, the cursor and the 2x2 grid.
    #[test]
    fn player_slots_project_inventory_equipment_and_menu_slots() {
        let mut inventory = vec![None; 36];
        inventory[0] = Some(ItemStack::new("minecraft:bread", 2));
        inventory[9] = Some(ItemStack::new("minecraft:diamond", 1));
        let mut armor = [None, None, None, None];
        armor[0] = Some(ItemStack::new("minecraft:iron_helmet", 1));
        armor[3] = Some(ItemStack::new("minecraft:iron_boots", 1));
        let offhand = Some(ItemStack::new("minecraft:torch", 3));
        let carried = Some(ItemStack::new("minecraft:stick", 1));
        let mut craft = vec![None; 9];
        craft[0] = Some(ItemStack::new("minecraft:oak_planks", 4));

        let slots = player_slot_map(
            &inventory,
            0,
            &armor,
            &offhand,
            &carried,
            &craft,
            2,
            &std::collections::HashMap::new(),
        );

        assert_eq!(slots[&0].id, "minecraft:bread");
        assert_eq!(slots[&9].id, "minecraft:diamond");
        assert_eq!(slots[&98].id, "minecraft:bread");
        assert_eq!(slots[&99].id, "minecraft:torch");
        assert_eq!(slots[&100].id, "minecraft:iron_boots");
        assert_eq!(slots[&101].id, "minecraft:air");
        assert_eq!(slots[&103].id, "minecraft:iron_helmet");
        assert_eq!(slots[&105].id, "minecraft:air");
        assert_eq!(slots[&106].id, "minecraft:air");
        assert_eq!(slots[&499].id, "minecraft:stick");
        assert_eq!(slots[&500].id, "minecraft:oak_planks");
        assert!(
            !slots.contains_key(&200),
            "the ender chest is not projected"
        );
    }
}

#[cfg(test)]
mod item_predicate_tests {
    use super::*;
    use serde_json::json;

    struct Nowhere;
    impl adv::World for Nowhere {
        fn dimension(&self) -> &str {
            "minecraft:overworld"
        }
        fn weather(&self) -> (bool, bool) {
            (false, false)
        }
        fn biome(&self, _: [i32; 3]) -> String {
            String::new()
        }
        fn structures(&self, _: [i32; 3]) -> Vec<String> {
            Vec::new()
        }
        fn block(&self, _: [i32; 3]) -> (String, BTreeMap<String, String>) {
            ("minecraft:air".into(), BTreeMap::new())
        }
        fn fluid(&self, _: [i32; 3]) -> Option<String> {
            None
        }
        fn can_see_sky(&self, _: [i32; 3]) -> bool {
            true
        }
        fn light(&self, _: [i32; 3]) -> i32 {
            15
        }
        fn smokey(&self, _: [i32; 3]) -> bool {
            false
        }
        fn in_tag(&self, _: &str, _: &str, _: &str) -> bool {
            false
        }
    }
    fn stack(id: &str, components: &[(&str, serde_json::Value)]) -> ItemStack {
        let mut s = ItemStack::new(id, 1);
        for (k, v) in components {
            s.data_mut()
                .set_loot_component(k, &Some(horizon_client::scoreboard::json_to_tag(v)));
        }
        s
    }
    fn matches(predicate: &serde_json::Value, s: &ItemStack) -> bool {
        adv::item(
            predicate,
            &item_view(s, &std::collections::HashMap::new()),
            &Nowhere,
        )
    }

    /// Exact components read the item prototype under the patch (#25607): a plain
    /// iron sword matches its default `max_damage` and `repair_cost: 0`, and a
    /// patched-over value wins over the prototype. The defaults carry the loaded
    /// numeric widths (Short/Byte) the predicate's Int values must still match,
    /// and an explicit nested field on the live patch (`tracked: true`) survives.
    #[test]
    fn exact_components_read_prototype_defaults() {
        use horizon_core::nbt::{Compound, Tag};
        let defaults: std::collections::HashMap<String, Compound> = [(
            "minecraft:iron_sword".to_string(),
            [
                ("minecraft:max_damage".into(), Tag::Short(250)),
                ("minecraft:repair_cost".into(), Tag::Byte(0)),
            ]
            .into_iter()
            .collect(),
        )]
        .into_iter()
        .collect();
        let plain = item_view(&ItemStack::new("minecraft:iron_sword", 1), &defaults);
        for (components, want) in [
            (json!({"minecraft:max_damage": 250}), true),
            (json!({"minecraft:repair_cost": 0}), true),
            (json!({"minecraft:max_damage": 251}), false),
        ] {
            let pred = json!({"items": "minecraft:iron_sword", "components": components});
            assert_eq!(adv::item(&pred, &plain, &Nowhere), want, "{components}");
        }
        let patched = stack(
            "minecraft:iron_sword",
            &[("minecraft:max_damage", json!(300))],
        );
        let patched = item_view(&patched, &defaults);
        assert!(!adv::item(
            &json!({"components": {"minecraft:max_damage": 250}}),
            &patched,
            &Nowhere
        ));
        assert!(adv::item(
            &json!({"components": {"minecraft:max_damage": 300}}),
            &patched,
            &Nowhere
        ));
        // An explicit field on the live patch is not flattened by the saved
        // encoder: the same lodestone tracker on both sides still matches.
        let tracker = json!({
            "pos": [1, 64, 2],
            "dimension": "minecraft:overworld",
            "tracked": true,
        });
        let compass = stack(
            "minecraft:compass",
            &[("minecraft:lodestone_tracker", tracker.clone())],
        );
        let compass = item_view(&compass, &defaults);
        assert!(adv::item(
            &json!({"components": {"minecraft:lodestone_tracker": tracker}}),
            &compass,
            &Nowhere
        ));
    }

    /// `ItemPredicate.test` checks every part it reads: exact `components`
    /// (`DataComponentExactPredicate`), `custom_data` given as an object
    /// (`NbtPredicate` reads SNBT text or a structured tag) and
    /// `stored_enchantments`. Skipping one let a plain stick pass the
    /// Dungeons and Taverns chart and enchanted-book checks.
    #[test]
    fn item_predicates_read_components_custom_data_and_stored_enchantments() {
        let chart = json!({
            "components": {"minecraft:custom_model_data": {"strings": ["dnt:chart"]}},
            "predicates": {"minecraft:custom_data": {"dnt_chart_bundle": false}}
        });
        let model = (
            "minecraft:custom_model_data",
            json!({"strings": ["dnt:chart"]}),
        );
        let map = |bundle: bool| {
            stack(
                "minecraft:filled_map",
                &[
                    model.clone(),
                    ("minecraft:custom_data", json!({"dnt_chart_bundle": bundle})),
                ],
            )
        };
        assert!(matches(&chart, &map(false)));
        assert!(!matches(&chart, &map(true)));
        assert!(!matches(
            &chart,
            &stack("minecraft:filled_map", std::slice::from_ref(&model))
        ));
        assert!(!matches(&chart, &stack("minecraft:stick", &[])));

        let stored = json!({"predicates": {"minecraft:stored_enchantments": [
            {"enchantments": "minecraft:sharpness", "levels": {"min": 1, "max": 5}}
        ]}});
        let levels = json!({"minecraft:sharpness": 2});
        let book = stack(
            "minecraft:enchanted_book",
            &[("minecraft:stored_enchantments", levels.clone())],
        );
        let sword = stack(
            "minecraft:iron_sword",
            &[("minecraft:enchantments", levels)],
        );
        assert!(matches(&stored, &book));
        assert!(!matches(&stored, &sword));
        assert!(!matches(&stored, &stack("minecraft:stick", &[])));
    }
}
