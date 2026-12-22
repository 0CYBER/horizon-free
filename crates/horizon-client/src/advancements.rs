//! Advancements: the tree loaded from `data/*/advancement`, the player's
//! progress (`PlayerAdvancements`) and the predicates criteria test
//! (`EntityPredicate`, `ItemPredicate`, `LocationPredicate`, the loot
//! conditions advancements use).
mod state_ranges;

use horizon_world::lazy_json::LazyJson;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    Task,
    Goal,
    Challenge,
}
#[derive(Clone, Debug)]
pub struct Display {
    /// `DisplayInfo.icon`, an `ItemStackTemplate`: the item with its count and components.
    pub icon: crate::items::ItemStack,
    pub title: Value,
    pub description: Value,
    pub frame: Frame,
    pub background: Option<String>,
    pub show_toast: bool,
    pub announce: bool,
    pub hidden: bool,
}
#[derive(Clone, Debug)]
pub struct Criterion {
    pub name: String,
    pub trigger: String,
    /// Read on first test: ~1,300 recipe advancements' criteria, most never
    /// tested in a game, took ~4 MB as `Value`s.
    pub conditions: LazyJson,
}
#[derive(Clone, Debug, Default)]
pub struct Rewards {
    pub recipes: Vec<String>,
    pub experience: i32,
    pub loot: Vec<String>,
    pub function: Option<String>,
}
#[derive(Clone, Debug)]
pub struct Advancement {
    pub id: String,
    pub parent: Option<String>,
    pub display: Option<Display>,
    pub criteria: Vec<Criterion>,
    pub requirements: Vec<Vec<String>>,
    pub rewards: Rewards,
}
/// Every advancement, indexed by id and by trigger.
#[derive(Default)]
pub struct Tree {
    pub list: Vec<Advancement>,
    pub by_id: HashMap<String, usize>,
    /// trigger id -> (advancement index, criterion index).
    pub by_trigger: HashMap<String, Vec<(usize, usize)>>,
    /// `recipe_unlocked` criteria by the recipe they name (`index_recipes`);
    /// those naming none in `recipes_any`.
    by_recipe: HashMap<String, Vec<(usize, usize)>>,
    recipes_any: Vec<(usize, usize)>,
    /// The triggers with a criterion that may test what the player looks at
    /// (`index_looking_at`).
    looking_at_triggers: BTreeSet<String>,
    /// The triggers with a criterion that may test an entity's `nbt`
    /// (`index_nbt`).
    nbt_triggers: BTreeSet<String>,
    /// The triggers with a criterion that may test an entity's scores
    /// (`index_scores`).
    scores_triggers: BTreeSet<String>,
    /// The triggers with a criterion that may read entity slots
    /// (`index_slots`).
    slots_triggers: BTreeSet<String>,
    /// What the criteria of each trigger may ask of the player's level,
    /// statistics, advancements and recipes (`index_player_facts`).
    player_fact_triggers: HashMap<String, FactsAsked>,
    /// Necessary pre-filters aligned with `by_trigger["minecraft:tick"]` so
    /// unmet tick advancements are skipped before building an `EntityView`.
    tick_filters: Vec<TickFilter>,
}
/// Necessary conjunctive requirements extracted from a `"minecraft:tick"`
/// criterion's top-level player predicate. If any required flag or item slot is
/// absent on the acting player, the full JSON predicate cannot pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TickFilter {
    pub requires_sneaking: bool,
    pub requires_sprinting: bool,
    pub requires_swimming: bool,
    pub requires_on_fire: bool,
    pub requires_vehicle: bool,
    pub requires_effects: bool,
    /// Bitmask over `[mainhand, offhand, head, chest, legs, feet]`.
    pub requires_equipment_mask: u8,
    pub requires_location_block: Option<String>,
}
/// Which of `PlayerPredicate`'s level, `stats`, `advancements` and `recipes`
/// a trigger's criteria may test: only those are filled in its player view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FactsAsked {
    pub level: bool,
    pub stats: bool,
    pub advancements: bool,
    pub recipes: bool,
}
impl FactsAsked {
    pub const ALL: Self = Self {
        level: true,
        stats: true,
        advancements: true,
        recipes: true,
    };
    /// Asked by either.
    pub fn or(self, other: Self) -> Self {
        Self {
            level: self.level || other.level,
            stats: self.stats || other.stats,
            advancements: self.advancements || other.advancements,
            recipes: self.recipes || other.recipes,
        }
    }
}
/// What `v` (a predicate, a list of conditions or an item modifier) may ask
/// of the player's level, statistics, advancements and recipes: the fields
/// of its player predicates, and all four for a `minecraft:reference` to a
/// predicate file. Walked without reading anything else, for the commands
/// that test a predicate on the player.
pub fn facts_asked_in(v: &Value) -> FactsAsked {
    let mut asked = FactsAsked::default();
    let mut todo = vec![v];
    while let Some(v) = todo.pop() {
        match v {
            Value::Array(list) => todo.extend(list),
            Value::Object(o) => {
                // A predicate file, or (`function`) an item modifier file.
                let kind =
                    (o.get("condition").or_else(|| o.get("type"))).or_else(|| o.get("function"));
                if kind
                    .and_then(Value::as_str)
                    .is_some_and(|k| full(k) == "minecraft:reference")
                {
                    return FactsAsked::ALL;
                }
                for (key, value) in o {
                    if full(key) == "minecraft:type_specific/player"
                        && let Some(p) = value.as_object()
                    {
                        asked = asked.or(FactsAsked {
                            level: p.contains_key("level"),
                            stats: p.contains_key("stats"),
                            advancements: p.contains_key("advancements"),
                            recipes: p.contains_key("recipes"),
                        });
                    }
                    todo.push(value);
                }
            }
            _ => {}
        }
    }
    asked
}
fn frame(v: &Value) -> Frame {
    match v.as_str() {
        Some("goal") => Frame::Goal,
        Some("challenge") => Frame::Challenge,
        _ => Frame::Task,
    }
}
impl Tree {
    /// [`Tree::load`], shared while anyone holds it: a server's advancement packets
    /// (`ServerAdvancements`) and its game's criteria read the same files, and each kept its own
    /// copy (7 MB). A world whose packs bring advancements gets its own ([`Tree::load_with`]).
    pub fn shared(data: &Path, overlay: &horizon_world::loot::PackOverlay) -> Arc<Tree> {
        if overlay.kind("advancement").next().is_some() || !overlay.hidden.is_empty() {
            return Arc::new(Tree::load_with(data, overlay));
        }
        type TreeKey = (PathBuf, horizon_world::conditions::LoadConditions);
        static TREES: Mutex<Vec<(TreeKey, Weak<Tree>)>> = Mutex::new(Vec::new());
        // Held while loading: a second reader waits for the first one's tree.
        let key = (data.to_path_buf(), overlay.conditions.clone());
        let mut trees = TREES.lock().unwrap_or_else(|e| e.into_inner());
        trees.retain(|(_, tree)| tree.strong_count() > 0);
        if let Some(tree) = trees
            .iter()
            .find(|(held, _)| held == &key)
            .and_then(|(_, tree)| tree.upgrade())
        {
            return tree;
        }
        let tree = Arc::new(Tree::load_with(data, overlay));
        trees.push((key, Arc::downgrade(&tree)));
        tree
    }
    /// Loads `<data>/<namespace>/advancement/**/*.json`.
    pub fn load(data: &Path) -> Tree {
        Self::load_with(data, &horizon_world::loot::PackOverlay::NONE)
    }
    /// The tree with a world's data packs' advancement files over the game's
    /// own: the top pack's file for each id replaces it.
    pub fn load_with(data: &Path, overlay: &horizon_world::loot::PackOverlay) -> Tree {
        let mut tree = Tree::default();
        let Ok(namespaces) = std::fs::read_dir(data) else {
            return tree;
        };
        // One JSON per id, the packs' over the game's own. Through `json_folder`: from
        // the prepared data file, and read once while a load holds the folder.
        let mut json: BTreeMap<String, Value> = BTreeMap::new();
        for ns in namespaces.flatten() {
            let Ok(folder) = horizon_world::json_folder::read(&ns.path().join("advancement"))
            else {
                continue;
            };
            let ns = ns.file_name().to_string_lossy().into_owned();
            for file in &folder.files {
                // A pack's filter hides the game's own file.
                let id = format!("{ns}:{}", file.name);
                if overlay.hides_id("advancement", &id) {
                    continue;
                }
                if let Ok(v) = serde_json::from_slice::<Value>(file.bytes().unwrap_or_default()) {
                    json.insert(id, v);
                }
            }
        }
        for (id, files) in overlay.kind("advancement") {
            match serde_json::from_slice::<Value>(horizon_world::loot::PackOverlay::top(files)) {
                Ok(v) => {
                    json.insert(id.to_owned(), v);
                }
                Err(e) => log::warn!("Horizon: pack advancement {id} not loaded: {e}"),
            }
        }
        for (id, v) in json {
            if !overlay.conditions.allows_id(&v, "advancement", &id) {
                continue;
            }
            if let Some(a) = parse(&id, &v) {
                let index = tree.list.len();
                for (ci, c) in a.criteria.iter().enumerate() {
                    tree.by_trigger
                        .entry(c.trigger.clone())
                        .or_default()
                        .push((index, ci));
                }
                tree.by_id.insert(id, index);
                tree.list.push(a);
            }
        }
        tree.index_recipes();
        tree.index_looking_at();
        tree.index_nbt();
        tree.index_scores();
        tree.index_slots();
        tree.index_player_facts();
        tree.index_tick_filters();
        tree
    }
    /// Index the `recipe_unlocked` criteria by recipe: a grant that unlocks
    /// twenty recipes tested every one of the ~1,300 recipe advancements'
    /// criteria for each (several ms in one tick).
    pub fn index_recipes(&mut self) {
        self.by_recipe.clear();
        self.recipes_any.clear();
        for &(ai, ci) in self
            .by_trigger
            .get("minecraft:recipe_unlocked")
            .into_iter()
            .flatten()
        {
            // `read`: the index alone keeps none of the criteria read.
            match self.list[ai].criteria[ci].conditions.read()["recipes"].as_str() {
                Some(r) => self
                    .by_recipe
                    .entry(full(r).into_owned())
                    .or_default()
                    .push((ai, ci)),
                None => self.recipes_any.push((ai, ci)),
            }
        }
    }
    /// Index the triggers whose criteria name `looking_at`, or a
    /// `minecraft:reference` to a predicate file that might: the text is
    /// searched, nothing is read.
    pub fn index_looking_at(&mut self) {
        let reference = ["\"minecraft:reference\"", "\"reference\""];
        self.looking_at_triggers = (self.list.iter().flat_map(|a| &a.criteria))
            .filter(|c| {
                let json = c.conditions.json();
                json.contains("\"looking_at\"") || reference.iter().any(|r| json.contains(r))
            })
            .map(|c| c.trigger.clone())
            .collect();
    }
    /// Whether a criterion of `trigger` may test what the player looks at.
    pub fn may_look(&self, trigger: &str) -> bool {
        self.looking_at_triggers.contains(trigger)
    }
    /// Index the triggers whose criteria name `nbt`, or a
    /// `minecraft:reference` to a predicate file that might: the text is
    /// searched, nothing is read.
    pub fn index_nbt(&mut self) {
        let keys = [
            "\"nbt\"",
            "\"minecraft:nbt\"",
            "\"minecraft:reference\"",
            "\"reference\"",
        ];
        self.nbt_triggers = (self.list.iter().flat_map(|a| &a.criteria))
            .filter(|c| {
                let json = c.conditions.json();
                keys.iter().any(|k| json.contains(k))
            })
            .map(|c| c.trigger.clone())
            .collect();
    }
    /// Whether a criterion of `trigger` may test an entity's `nbt`.
    pub fn may_test_nbt(&self, trigger: &str) -> bool {
        self.nbt_triggers.contains(trigger)
    }
    /// Index the triggers whose criteria name `entity_scores`, or a predicate
    /// file that might: a `minecraft:reference`, or a condition written as
    /// the file's bare id. The text is searched first; a criterion it does
    /// not settle is read for a bare id.
    pub fn index_scores(&mut self) {
        let keys = [
            "entity_scores\"",
            "\"minecraft:reference\"",
            "\"reference\"",
        ];
        self.scores_triggers = (self.list.iter().flat_map(|a| &a.criteria))
            .filter(|c| {
                let json = c.conditions.json();
                keys.iter().any(|k| json.contains(k))
                    || c.conditions
                        .read()
                        .as_object()
                        .is_some_and(|o| o.values().any(has_string_reference))
            })
            .map(|c| c.trigger.clone())
            .collect();
    }
    /// Whether a criterion of `trigger` may test an entity's scores.
    pub fn may_test_scores(&self, trigger: &str) -> bool {
        self.scores_triggers.contains(trigger)
    }
    /// Whether any criterion may test an entity's scores.
    pub fn tests_scores(&self) -> bool {
        !self.scores_triggers.is_empty()
    }
    /// Index the triggers whose criteria name `slots`, or a
    /// `minecraft:reference` to a predicate file that might: the text is
    /// searched, nothing is read.
    pub fn index_slots(&mut self) {
        let keys = [
            "\"minecraft:slots\"",
            "\"slots\"",
            "\"minecraft:reference\"",
            "\"reference\"",
        ];
        self.slots_triggers = (self.list.iter().flat_map(|a| &a.criteria))
            .filter(|c| {
                let json = c.conditions.json();
                keys.iter().any(|k| json.contains(k))
            })
            .map(|c| c.trigger.clone())
            .collect();
    }
    /// Whether a criterion of `trigger` may read an entity's slots.
    pub fn may_test_slots(&self, trigger: &str) -> bool {
        self.slots_triggers.contains(trigger)
    }
    /// Whether any criterion may test an entity's `nbt`.
    pub fn tests_nbt(&self) -> bool {
        !self.nbt_triggers.is_empty()
    }
    /// Index what each trigger's criteria may ask of the player's level,
    /// statistics, advancements and recipes: a player predicate naming the
    /// field, or a `minecraft:reference` to a predicate file that might (all
    /// four). The text is searched, nothing is read.
    pub fn index_player_facts(&mut self) {
        let reference = ["\"minecraft:reference\"", "\"reference\""];
        let mut out: HashMap<String, FactsAsked> = HashMap::new();
        for c in self.list.iter().flat_map(|a| &a.criteria) {
            let json = c.conditions.json();
            let asked = if reference.iter().any(|r| json.contains(r)) {
                FactsAsked::ALL
            } else if json.contains("type_specific/player") {
                FactsAsked {
                    level: json.contains("\"level\""),
                    stats: json.contains("\"stats\""),
                    advancements: json.contains("\"advancements\""),
                    recipes: json.contains("\"recipes\""),
                }
            } else {
                continue;
            };
            if asked == FactsAsked::default() {
                continue;
            }
            let e = out.entry(c.trigger.clone()).or_default();
            *e = e.or(asked);
        }
        self.player_fact_triggers = out;
    }
    /// What a criterion of `trigger` may ask of the player's level,
    /// statistics, advancements and recipes.
    pub fn player_facts_asked(&self, trigger: &str) -> FactsAsked {
        self.player_fact_triggers
            .get(trigger)
            .copied()
            .unwrap_or_default()
    }
    /// Pre-compile necessary conjunctive filters aligned with `by_trigger["minecraft:tick"]`.
    pub fn index_tick_filters(&mut self) {
        self.tick_filters.clear();
        let Some(list) = self.by_trigger.get("minecraft:tick") else {
            return;
        };
        self.tick_filters.reserve(list.len());
        for &(ai, ci) in list {
            let conditions = self.list[ai].criteria[ci].conditions.read();
            let mut filter = TickFilter::default();
            collect_tick_player_filter(&conditions["player"], &mut filter);
            self.tick_filters.push(filter);
        }
    }
    /// Necessary pre-filters aligned with `by_trigger["minecraft:tick"]`.
    pub fn tick_filters(&self) -> &[TickFilter] {
        &self.tick_filters
    }
    /// The `recipe_unlocked` criteria that could pass for `recipe`, in tree
    /// order (the others name another recipe).
    pub fn recipe_criteria(&self, recipe: &str) -> Vec<(usize, usize)> {
        let mut out = self.recipes_any.clone();
        out.extend(self.by_recipe.get(recipe).into_iter().flatten());
        out.sort_unstable();
        out
    }
    pub fn find_id(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied().or_else(|| {
            if let Some(rest) = id.strip_prefix("minecraft:") {
                self.by_id.get(rest).copied()
            } else {
                self.by_id.get(full(id).as_ref()).copied()
            }
        })
    }
    pub fn get(&self, id: &str) -> Option<&Advancement> {
        self.find_id(id).map(|i| &self.list[i])
    }
}

/// The `inventory_changed` criteria by the items they need. A criterion whose
/// item predicates include one limited to some items (an id, a `#tag`, a
/// list) can only pass with one of those in the inventory, so an inventory
/// change tests only the criteria of the items it holds, plus those that
/// need no particular item. The same answers as testing them all: the ~1,300
/// recipe advancements each have one, and testing every one of them cost a
/// player 1–4 ms on every tick its inventory changed.
#[derive(Default)]
pub struct InventoryIndex {
    by_item: HashMap<String, Vec<(usize, usize)>>,
    any: Vec<(usize, usize)>,
}
impl InventoryIndex {
    /// `tag` gives a `#tag`'s item ids (none for a tag that doesn't exist,
    /// which matches nothing).
    pub fn build<'t>(tree: &Tree, tag: impl Fn(&str) -> Vec<&'t str>) -> Self {
        fn ids<'t>(v: &Value, tag: &impl Fn(&str) -> Vec<&'t str>, out: &mut Vec<String>) {
            match v {
                Value::String(s) => match s.strip_prefix('#') {
                    Some(t) => out.extend(tag(&full(t)).into_iter().map(str::to_owned)),
                    None => out.push(full(s).into_owned()),
                },
                Value::Array(a) => a.iter().for_each(|x| ids(x, tag, out)),
                _ => {}
            }
        }
        let mut index = Self::default();
        let Some(list) = tree.by_trigger.get("minecraft:inventory_changed") else {
            return index;
        };
        for &(ai, ci) in list {
            let conditions = tree.list[ai].criteria[ci].conditions.read();
            let items = &conditions["items"];
            // `id_matches`: only a string or a list limits the items.
            let limited = items.as_array().and_then(|a| {
                a.iter()
                    .map(|p| &p["items"])
                    .find(|v| v.is_string() || v.is_array())
            });
            match limited {
                Some(v) => {
                    let mut out = Vec::new();
                    ids(v, &tag, &mut out);
                    out.sort();
                    out.dedup();
                    for id in out {
                        index.by_item.entry(id).or_default().push((ai, ci));
                    }
                }
                None => index.any.push((ai, ci)),
            }
        }
        index
    }
    /// The criteria an inventory holding these item ids could pass, in
    /// tree order.
    pub fn candidates<'a>(&self, held: impl IntoIterator<Item = &'a str>) -> Vec<(usize, usize)> {
        let mut out = self.any.clone();
        for id in held {
            if let Some(list) = self.by_item.get(id) {
                out.extend_from_slice(list);
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}
/// `Advancement.CODEC`: `None` for a file vanilla refuses to load (`CRITERIA_CODEC`, then
/// `Advancement.validate`), which `SimpleJsonResourceReloadListener.scanDirectory` logs and skips.
fn parse(id: &str, v: &Value) -> Option<Advancement> {
    let criteria = v["criteria"].as_object()?;
    // `CRITERIA_CODEC`: "Advancement criteria cannot be empty".
    if criteria.is_empty() {
        log::warn!("Couldn't parse data file '{id}': Advancement criteria cannot be empty");
        return None;
    }
    let criteria: Vec<Criterion> = criteria
        .iter()
        .map(|(name, c)| Criterion {
            name: name.clone(),
            trigger: c["trigger"]
                .as_str()
                .map_or(String::new(), |t| full(t).into_owned()),
            conditions: LazyJson::new(&c["conditions"]),
        })
        .collect();
    let requirements: Vec<Vec<String>> = match &v["requirements"] {
        // AdvancementRequirements.allOf: every criterion.
        Value::Null => criteria.iter().map(|c| vec![c.name.clone()]).collect(),
        // `AdvancementRequirements.CODEC`: a list of lists of strings.
        r => r
            .as_array()?
            .iter()
            .map(|group| {
                (group.as_array()?.iter())
                    .map(|s| s.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
            })
            .collect::<Option<_>>()?,
    };
    // `AdvancementRequirements.validate`: the requirements name exactly the criteria defined.
    let named: BTreeSet<&str> = requirements.iter().flatten().map(String::as_str).collect();
    let defined: BTreeSet<&str> = criteria.iter().map(|c| c.name.as_str()).collect();
    if named != defined {
        log::warn!(
            "Couldn't parse data file '{id}': Advancement completion requirements did not exactly \
             match specified criteria. Missing: {:?}. Unknown: {:?}",
            defined.difference(&named).collect::<Vec<_>>(),
            named.difference(&defined).collect::<Vec<_>>()
        );
        return None;
    }
    let d = &v["display"];
    let display = d.is_object().then(|| Display {
        icon: crate::crafting::recipe_result(&d["icon"])
            .unwrap_or_else(|| crate::items::ItemStack::new("minecraft:air", 1)),
        title: d["title"].clone(),
        description: d["description"].clone(),
        frame: frame(&d["frame"]),
        background: d["background"].as_str().map(str::to_owned),
        show_toast: d["show_toast"].as_bool().unwrap_or(true),
        announce: d["announce_to_chat"].as_bool().unwrap_or(true),
        hidden: d["hidden"].as_bool().unwrap_or(false),
    });
    let parent = v["parent"].as_str().map(|p| full(p).into_owned());
    // `Advancement.validate`: only a root has a background, and a shown root must have one.
    let background = display.as_ref().is_some_and(|d| d.background.is_some());
    match (&parent, &display) {
        (None, Some(_)) if !background => {
            log::warn!(
                "Couldn't parse data file '{id}': Visible advancement roots must have background"
            );
            return None;
        }
        (Some(_), _) if background => {
            log::warn!(
                "Couldn't parse data file '{id}': Only advancement roots can have background"
            );
            return None;
        }
        _ => {}
    }
    let r = &v["rewards"];
    let strings = |v: &Value| -> Vec<String> {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s.as_str().map(str::to_owned))
            .collect()
    };
    Some(Advancement {
        id: id.to_owned(),
        parent,
        display,
        criteria,
        requirements,
        rewards: Rewards {
            recipes: strings(&r["recipes"]),
            experience: r["experience"].as_i64().unwrap_or(0) as i32,
            loot: strings(&r["loot"]),
            function: r["function"].as_str().map(|id| full(id).into_owned()),
        },
    })
}

/// `CriterionProgress`'s date as saved, "yyyy-MM-dd HH:mm:ss Z", in UTC.
pub fn date_text(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86400);
    let rem = unix_secs.rem_euclid(86400);
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} +0000",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// A saved date back to milliseconds since the epoch (the network form of
/// `CriterionProgress`), the zone offset applied.
pub fn date_millis(text: &str) -> Option<i64> {
    let (date, rest) = text.trim().split_once(' ')?;
    let (time, zone) = rest.split_once(' ').unwrap_or((rest, "+0000"));
    let mut d = date.split('-').map(|v| v.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.split(':').map(|v| v.parse::<i64>().ok());
    let (h, min, sec) = (t.next()??, t.next()??, t.next()??);
    let sign = if zone.starts_with('-') { -1 } else { 1 };
    let zone = zone.trim_start_matches(['+', '-']);
    let offset =
        zone.get(0..2)?.parse::<i64>().ok()? * 3600 + zone.get(2..4)?.parse::<i64>().ok()? * 60;
    // Days from civil (Howard Hinnant's algorithm), checked: a text outside the range of a date is `None`.
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    let y = if m <= 2 { y.checked_sub(1)? } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era
        .checked_mul(146_097)?
        .checked_add(doe)?
        .checked_sub(719_468)?;
    let secs = days
        .checked_mul(86400)?
        .checked_add(h.checked_mul(3600)?)?
        .checked_add(min.checked_mul(60)?)?
        .checked_add(sec)?
        .checked_sub(sign * offset)?;
    secs.checked_mul(1000)
}

/// The player's progress: advancement -> criterion -> obtained date.
#[derive(Default, Clone)]
pub struct Progress {
    pub criteria: BTreeMap<String, BTreeMap<String, String>>,
    /// What the game keeps with the player's progress (it travels with the player).
    pub memo: Option<std::sync::Arc<dyn std::any::Any + Send + Sync>>,
}
impl Progress {
    pub fn has(&self, adv: &str, criterion: &str) -> bool {
        self.criteria
            .get(adv)
            .is_some_and(|m| m.contains_key(criterion))
    }
    /// `AdvancementProgress.isDone`.
    pub fn done(&self, a: &Advancement) -> bool {
        if a.requirements.is_empty() {
            return false;
        }
        let Some(got) = self.criteria.get(&a.id) else {
            return false;
        };
        a.requirements
            .iter()
            .all(|group| group.iter().any(|c| got.contains_key(c)))
    }
    /// Completed requirement groups and their count (the screen's tooltip).
    pub fn counts(&self, a: &Advancement) -> (usize, usize) {
        let Some(got) = self.criteria.get(&a.id) else {
            return (0, a.requirements.len());
        };
        let done = a
            .requirements
            .iter()
            .filter(|g| g.iter().any(|c| got.contains_key(c)))
            .count();
        (done, a.requirements.len())
    }
    pub fn grant(&mut self, adv: &str, criterion: &str, date: &str) -> bool {
        let m = self.criteria.entry(adv.to_owned()).or_default();
        if m.contains_key(criterion) {
            return false;
        }
        m.insert(criterion.to_owned(), date.to_owned());
        true
    }
    pub fn revoke(&mut self, adv: &str, criterion: &str) -> bool {
        self.memo = None;
        self.criteria
            .get_mut(adv)
            .is_some_and(|m| m.remove(criterion).is_some())
    }
    pub fn from_json(v: &Value) -> Progress {
        let mut p = Progress::default();
        if let Some(o) = v.as_object() {
            for (adv, entry) in o {
                if adv == "DataVersion" {
                    continue;
                }
                if let Some(c) = entry["criteria"].as_object() {
                    let m = p.criteria.entry(adv.clone()).or_default();
                    for (k, d) in c {
                        m.insert(k.clone(), d.as_str().unwrap_or("").to_owned());
                    }
                }
            }
        }
        p
    }
    pub fn to_json(&self, tree: &Tree, data_version: i32) -> Value {
        let mut o = serde_json::Map::new();
        for (adv, m) in &self.criteria {
            if m.is_empty() {
                continue;
            }
            let done = tree.get(adv).is_some_and(|a| self.done(a));
            o.insert(
                adv.clone(),
                serde_json::json!({ "criteria": m, "done": done }),
            );
        }
        o.insert("DataVersion".into(), data_version.into());
        Value::Object(o)
    }
}

/// What predicates may ask about the world.
pub trait World {
    fn dimension(&self) -> &str;
    /// Effective rain/thunder booleans, including the level's dimension rules.
    fn weather(&self) -> (bool, bool);
    fn biome(&self, pos: [i32; 3]) -> String;
    /// Evaluate `f` with the biome id at `pos` without forcing a `String` allocation.
    fn check_biome(&self, pos: [i32; 3], f: &mut dyn FnMut(&str) -> bool) -> bool {
        f(&self.biome(pos))
    }
    fn structures(&self, pos: [i32; 3]) -> Vec<String>;
    /// True when any structure at `pos` satisfies `f`, without cloning the list per criterion.
    fn any_structure(&self, pos: [i32; 3], f: &mut dyn FnMut(&str) -> bool) -> bool {
        self.structures(pos).iter().any(|s| f(s))
    }
    /// Block name and properties.
    fn block(&self, pos: [i32; 3]) -> (String, BTreeMap<String, String>);
    /// Legal values of the actual registered property, unavailable without registry access.
    fn block_property_values(&self, _block: &str, _property: &str) -> Option<Vec<String>> {
        None
    }
    fn fluid(&self, pos: [i32; 3]) -> Option<String>;
    fn can_see_sky(&self, pos: [i32; 3]) -> bool;
    fn light(&self, pos: [i32; 3]) -> i32;
    fn smokey(&self, pos: [i32; 3]) -> bool;
    fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool;
    /// The block entity's `saveWithFullMetadata` at `pos`, `None` without one.
    fn block_entity_nbt(&self, _pos: [i32; 3]) -> Option<horizon_core::nbt::Tag> {
        None
    }
    /// Read-only contents of a loaded named predicate, when this context
    /// supplies a predicate registry. Other contexts keep references absent.
    fn predicate(&self, _id: &str) -> Option<&Value> {
        None
    }
    /// The view of the entity a relation names (`TargetedEntityPredicate`),
    /// resolved when a predicate asks so a target cycle cannot recurse while
    /// a view is built. `None` without entities or without that one.
    fn entity_view(&self, _who: crate::mobs::Who) -> Option<EntityView> {
        None
    }
}
/// An item stack as predicates see it.
#[derive(Clone, Debug, Default)]
pub struct ItemView {
    pub id: String,
    pub count: u32,
    pub damage: u32,
    pub enchantments: Vec<(String, u32)>,
    pub stored_enchantments: Vec<(String, u32)>,
    pub potion: Option<String>,
    pub custom_name: bool,
    /// Typed snapshot for supported mob equipment views. `None` leaves this
    /// family unprojected and unsupported; an empty compound is actual absence.
    pub custom_data: Option<horizon_core::nbt::Tag>,
    /// The stack's component patch as saved (`components_tag`), removals
    /// included as `!id` entries; prototype defaults are not in it.
    pub components: Option<horizon_core::nbt::Tag>,
    /// The item type's component defaults (its prototype), when a builder
    /// projected them: exact tests fall back to it for a component the
    /// patch neither sets nor removes (#25607).
    pub prototype: Option<horizon_core::nbt::Tag>,
}
/// Query snapshot of supported known movement, in blocks/tick, and actual fall distance.
#[derive(Clone, Copy, Debug)]
pub struct MovementView {
    pub per_tick: [f64; 3],
    pub fall_distance: f64,
}

/// A `MobEffectInstance` as `MobEffectsPredicate.MobEffectInstancePredicate`
/// compares it: the effect id, its amplifier and remaining duration, and the
/// two flags a predicate may ask about (`MobEffectInstance.isAmbient` and
/// `isVisible`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectView {
    pub id: String,
    pub amplifier: i32,
    pub duration: i32,
    pub ambient: bool,
    pub visible: bool,
}

/// What `RaiderPredicate` reads of a `Raider`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RaiderView {
    /// `Raider.hasRaid`: the current raid, or an active one at its block.
    pub has_raid: bool,
    /// `Raider.isCaptain`: the patrol leader's ominous banner.
    pub is_captain: bool,
}

/// An entity as predicates see it.
#[derive(Clone, Debug, Default)]
pub struct EntityView {
    /// None is unprojected/unsupported, not a fabricated stationary entity.
    pub movement: Option<MovementView>,
    pub kind: String,
    pub position: [f64; 3],
    pub on_fire: bool,
    pub sneaking: bool,
    pub sprinting: bool,
    pub swimming: bool,
    pub flying: bool,
    pub baby: bool,
    pub on_ground: bool,
    /// `Entity.mainSupportingBlockPos`: the block the entity stood on after
    /// its last move. `None` is no supporting block, not unprojected data
    /// (the vanilla fallback uses the entity's position).
    pub supporting_block: Option<[i32; 3]>,
    /// `Entity.isInWater` (`wasTouchingWater`).
    pub in_water: bool,
    /// `LivingEntity.isFallFlying` (gliding).
    pub fall_flying: bool,
    /// `Entity.tickCount`, for `PeriodicEntityTickPredicate`; `None` where the
    /// view has no count.
    pub tick_count: Option<i32>,
    /// mainhand, offhand, head, chest, legs, feet, body.
    pub equipment: [Option<ItemView>; 7],
    /// `Entity.getSlot` for the slots this view can supply, keyed by vanilla
    /// slot id (`SlotRanges`). An absent id is a slot the view cannot supply,
    /// and `minecraft:slots` fails on it rather than inventing a stack.
    pub slots: BTreeMap<i32, ItemView>,
    pub vehicle: Option<Box<EntityView>>,
    /// `Entity.getPassengers`, for `PassengerPredicate`.
    pub passengers: Vec<EntityView>,
    /// `Mob.getTarget`, for `TargetedEntityPredicate`: the entity this one
    /// targets, as the world names it. The world resolves it to a view on
    /// demand, so a target pair that points at each other cannot recurse
    /// while a snapshot is built. Non-mobs, a player included, have no target.
    pub targeted_entity: Option<crate::mobs::Who>,
    /// Player: what it looks at within 100 blocks (`PlayerPredicate.lookingAt`).
    pub looking_at: Option<Box<EntityView>>,
    pub effects: Vec<EffectView>,
    /// Player: game mode name.
    pub gamemode: Option<String>,
    /// Player: the sneak input is held (`Input.shift`, what `input.sneak`
    /// asks; not the sneaking pose).
    pub input_sneak: bool,
    /// Player: its level, statistics, advancements and recipes, as far as
    /// they were filled.
    pub player_facts: PlayerFacts,
    /// Lightning: entities it struck.
    pub struck: Vec<EntityView>,
    /// Lightning: blocks it set on fire (`LightningBolt.blocksSetOnFire`).
    pub blocks_set_on_fire: i32,
    pub fishing_open_water: Option<bool>,
    /// Sheep: `Sheep.isSheared`; `None` for every other entity, which
    /// `SheepPredicate` fails.
    pub sheep_sheared: Option<bool>,
    /// Slime, magma cube and sulfur cube: `AbstractCubeMob.getSize`; `None`
    /// for every other entity, which `CubeMobPredicate` fails.
    pub cube_size: Option<i32>,
    /// Raider: its raid and captain state; `None` for every other entity.
    pub raider: Option<RaiderView>,
    /// `Entity.get(VILLAGER_VARIANT)` for a villager or zombie villager, as
    /// the registry id a `minecraft:villager/variant` component predicate
    /// tests; `None` for every other entity, which fails that predicate.
    pub variant: Option<String>,
    /// The data components the entity reports (`Entity.get`): id and value.
    pub components: Vec<(String, String)>,
    /// `Entity.get(CUSTOM_DATA)` (`Entity.saveWithoutId`'s `data` compound).
    /// `None` is an unprojected view; an empty compound is real absence.
    pub custom_data: Option<horizon_core::nbt::Tag>,
    /// `Entity.getTags`: the entity command tags. `None` is an unprojected
    /// view; an empty set is a real entity with no tags.
    pub entity_tags: Option<BTreeSet<String>>,
    /// `Entity.get(CUSTOM_NAME)`: the live Text component, preserving styles
    /// and siblings rather than treating its contents as a registry id.
    pub custom_name: Option<Value>,
    /// The entity as saved (`NbtPredicate.getEntityTagToCompare`), for
    /// `minecraft:nbt`; built only when a criterion may ask (`Tree::tests_nbt`).
    pub nbt: Option<horizon_core::nbt::Tag>,
    /// `Entity.getTeam().getName()` (a tamed pet answers its owner's team);
    /// `None` without a team or where the identity is not bound.
    pub team: Option<String>,
    /// Existing objective scores for the entity's scoreboard holder, for
    /// `entity_scores`: a command source's, and a criterion's entity when a
    /// criterion may ask (`Tree::tests_scores`). `None` means this context did
    /// not bind a scoreboard holder; an empty map is a real holder without
    /// scores. Named predicates snapshot current values.
    pub scores: Option<BTreeMap<String, i32>>,
}
/// What `PlayerPredicate` reads of a player beyond its entity. Each record
/// is filled only when a criterion may ask for it (`Tree::player_facts_asked`),
/// the food always (two numbers); a predicate that asks for a part left
/// `None` fails.
#[derive(Clone, Default)]
pub struct PlayerFacts {
    /// `Player.experienceLevel`.
    pub level: Option<i32>,
    /// `Player.getFoodData`: `FoodData.getFoodLevel` and
    /// `FoodData.getSaturationLevel`.
    pub food: Option<(i32, f32)>,
    /// `ServerStatsCounter`: stat type -> stat id -> value, both namespaced.
    pub stats: Option<BTreeMap<String, BTreeMap<String, i32>>>,
    /// `PlayerAdvancements`: the loaded advancements and the player's
    /// progress in them.
    pub advancements: Option<(Arc<Tree>, Progress)>,
    /// `ServerRecipeBook`: the known recipe ids.
    pub recipes: Option<BTreeSet<String>>,
}
impl std::fmt::Debug for PlayerFacts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlayerFacts")
            .field("level", &self.level)
            .field("food", &self.food)
            .field("stats", &self.stats)
            .field(
                "advancements",
                &self.advancements.as_ref().map(|(_, p)| p.criteria.len()),
            )
            .field("recipes", &self.recipes.as_ref().map(BTreeSet::len))
            .finish()
    }
}
fn range_f(v: &Value, x: f64) -> bool {
    match v {
        Value::Null => true,
        Value::Number(n) => n.as_f64().is_some_and(|n| (n - x).abs() < 1e-9),
        Value::Object(o) => {
            o.get("min").and_then(Value::as_f64).is_none_or(|m| x >= m)
                && o.get("max").and_then(Value::as_f64).is_none_or(|m| x <= m)
        }
        _ => false,
    }
}
pub fn range_i(v: &Value, x: i64) -> bool {
    range_f(v, x as f64)
}
/// `Identifier.parse`: an id written without a namespace is a `minecraft:` one.
pub fn full(id: &str) -> std::borrow::Cow<'_, str> {
    if id.starts_with(':') {
        format!("minecraft{id}").into()
    } else if id.contains(':') {
        id.into()
    } else {
        format!("minecraft:{id}").into()
    }
}
/// The entry of a map keyed by registry ids (`Identifier.parse` on the key),
/// such as an item predicate's `components` or `predicates`.
fn keyed<'a>(map: &'a Value, id: &str) -> Option<&'a Value> {
    map.as_object()?
        .iter()
        .find(|(k, _)| full(k) == id)
        .map(|(_, v)| v)
}
/// A registry id, `#tag`, or list matched against one id.
pub fn id_matches(v: &Value, registry: &str, id: &str, w: &dyn World) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => match s.strip_prefix('#') {
            Some(tag) => w.in_tag(registry, &full(tag), id),
            None => full(s) == id,
        },
        Value::Array(a) => a.iter().any(|x| id_matches(x, registry, id, w)),
        _ => false,
    }
}
/// `PotionsPredicate`: the potion in a `HolderSet`, plus a `CollectionPredicate`
/// over the potion's effects (`contains`, `count`, `size`).
pub fn potions(v: &Value, potion: Option<&str>, w: &dyn World) -> bool {
    if v.is_null() {
        return true;
    }
    if !v["potions"].is_null() && !potion.is_some_and(|p| id_matches(&v["potions"], "potion", p, w))
    {
        return false;
    }
    let c = &v["effects"];
    if c.is_null() {
        return true;
    }
    let effects: Vec<(String, i32, i32)> = potion
        .and_then(crate::brewing::potion)
        .map(|d| {
            d.effects
                .iter()
                .map(|(id, dur, amp)| (format!("minecraft:{id}"), *amp, *dur))
                .collect()
        })
        .unwrap_or_default();
    // `MobEffectsPredicate.test`: the one listed effect, amplifier and duration.
    let test = |pred: &Value, e: &(String, i32, i32)| {
        pred.as_object().is_some_and(|m| {
            m.iter()
                .find(|(k, _)| full(k) == e.0)
                .is_some_and(|(_, want)| {
                    range_i(&want["amplifier"], i64::from(e.1))
                        && range_i(&want["duration"], i64::from(e.2))
                        && want["ambient"].as_bool().is_none_or(|b| !b)
                        && want["visible"].as_bool().is_none_or(|b| b)
                })
        })
    };
    c["contains"]
        .as_array()
        .is_none_or(|l| l.iter().all(|p| effects.iter().any(|e| test(p, e))))
        && c["count"].as_array().is_none_or(|l| {
            l.iter().all(|entry| {
                let n = effects.iter().filter(|e| test(&entry["test"], e)).count();
                range_i(&entry["count"], n as i64)
            })
        })
        && range_i(&c["size"], effects.len() as i64)
}
/// Exact component equality as vanilla's decoded-component `equals` sees it: the
/// prototype side carries the loaded NBT numeric width (a `Short` max_damage, a
/// `Byte` repair_cost) where the predicate side decoded an `Int`, and the values
/// are the same component either way (#25607). Non-numeric tags compare exactly.
fn component_tag_eq(
    wanted: Option<&horizon_core::nbt::Tag>,
    actual: Option<&horizon_core::nbt::Tag>,
) -> bool {
    use horizon_core::nbt::Tag;
    fn number(tag: &Tag) -> Option<Result<i64, f64>> {
        match tag {
            Tag::Byte(v) => Some(Ok(i64::from(*v))),
            Tag::Short(v) => Some(Ok(i64::from(*v))),
            Tag::Int(v) => Some(Ok(i64::from(*v))),
            Tag::Long(v) => Some(Ok(*v)),
            Tag::Float(v) => Some(Err(f64::from(f32::from_bits(*v)))),
            Tag::Double(v) => Some(Err(f64::from_bits(*v))),
            _ => None,
        }
    }
    match (wanted, actual) {
        (None, None) => true,
        (Some(w), Some(a)) => {
            w == a
                || match (number(w), number(a)) {
                    (Some(Ok(w)), Some(Ok(a))) => w == a,
                    (Some(Err(w)), Some(Err(a))) => w == a,
                    (Some(Ok(w)), Some(Err(a))) | (Some(Err(a)), Some(Ok(w))) => w as f64 == a,
                    _ => false,
                }
        }
        _ => false,
    }
}
/// `ItemPredicate`.
pub fn item(v: &Value, it: &ItemView, w: &dyn World) -> bool {
    if v.is_null() {
        return true;
    }
    if !id_matches(&v["items"], "item", &it.id, w) {
        return false;
    }
    if !range_i(&v["count"], i64::from(it.count)) {
        return false;
    }
    // Data components: exact matches on the few the data uses.
    let comps = &v["components"];
    if let Some(p) = keyed(comps, "minecraft:potion_contents").and_then(Value::as_str)
        && !it.potion.as_deref().is_some_and(|h| full(h) == full(p))
    {
        return false;
    }
    if let Some(d) = keyed(comps, "minecraft:damage").and_then(Value::as_u64)
        && u64::from(it.damage) != d
    {
        return false;
    }
    // `DataComponentExactPredicate.test`: every other listed component equals
    // the stack's, both read the way a `set_components` patch is.
    for (key, want) in comps.as_object().into_iter().flatten() {
        let id = full(key);
        if (id == "minecraft:potion_contents" && want.is_string())
            || (id == "minecraft:damage" && want.is_u64())
        {
            continue;
        }
        let patch = horizon_core::nbt::Tag::Compound(
            [(id.as_ref().into(), crate::scoreboard::json_to_tag(want))].into(),
        );
        let (damage, data) = crate::item_data::decode_components(Some(&patch));
        let expected = crate::item_data::components_tag(damage, data.as_deref());
        // `DataComponentGetter.get` falls back to the item prototype: a component the
        // patch sets reads from the patch (explicit values keep their live form, unlike
        // the saved encoder), a removed one (`!id`) reads as absent, and only a component
        // the patch never mentions falls back to the prototype (#25607).
        // The expected side re-encodes through the live patch, which drops entries at their
        // zero value (`repair_cost: 0`), so a dropped entry compares as the JSON value itself,
        // the decoded component vanilla holds.
        let patch = it.components.as_ref();
        let actual = patch.and_then(|c| c.get(&id)).or_else(|| {
            if patch.is_some_and(|c| c.get(&format!("!{id}")).is_some()) {
                None
            } else {
                it.prototype.as_ref().and_then(|c| c.get(&id))
            }
        });
        let wanted = expected
            .as_ref()
            .and_then(|c| c.get(&id))
            .cloned()
            .or_else(|| Some(crate::scoreboard::json_to_tag(want)));
        if !component_tag_eq(wanted.as_ref(), actual) {
            return false;
        }
    }
    let preds = &v["predicates"];
    // `EnchantmentsPredicate.Enchantments` / `.StoredEnchantments`.
    for (key, have) in [
        ("minecraft:enchantments", &it.enchantments),
        ("minecraft:stored_enchantments", &it.stored_enchantments),
    ] {
        for e in keyed(preds, key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let ok = have.iter().any(|(id, lvl)| {
                id_matches(&e["enchantments"], "enchantment", id, w)
                    && range_i(&e["levels"], i64::from(*lvl))
            });
            if !ok {
                return false;
            }
        }
    }
    if let Some(d) = keyed(preds, "minecraft:damage").and_then(Value::as_object) {
        let damage = Value::Object(d.clone());
        if !range_i(&damage["damage"], i64::from(it.damage)) {
            return false;
        }
    }
    // `CustomDataPredicate.matches`: typed subset matching of a projected
    // stack snapshot. Unprojected consumers keep their unsupported behavior.
    // `TagParser.LENIENT_CODEC` reads the pattern as SNBT text or a structured tag.
    if let Some(pattern) = keyed(preds, "minecraft:custom_data")
        && let Some(actual) = it.custom_data.as_ref()
    {
        let parsed = match pattern {
            Value::String(s) => crate::command::snbt::parse_fully(s).ok(),
            Value::Object(_) => Some(crate::scoreboard::json_to_tag(pattern)),
            _ => None,
        };
        let Some(pattern @ horizon_core::nbt::Tag::Compound(_)) = parsed else {
            return false;
        };
        if !crate::nbt_path::compare_nbt(&pattern, Some(actual)) {
            return false;
        }
    }
    true
}
/// `LockCode.canUnlock`: a spectator opens any container; otherwise the
/// player's main hand must match the lock's `ItemPredicate`. An empty hand
/// holds nothing to match (`getMainHandItem` is `ItemStack.EMPTY`), while
/// `LockCode.NO_LOCK`'s empty predicate takes any stack.
pub fn can_unlock(
    lock: &Value,
    spectator: bool,
    main_hand: Option<&ItemView>,
    w: &dyn World,
) -> bool {
    let empty = ItemView::default();
    spectator || item(lock, main_hand.unwrap_or(&empty), w)
}
/// `BlockPredicate`.
pub fn block(v: &Value, pos: [i32; 3], w: &dyn World) -> bool {
    if v.is_null() {
        return true;
    }
    let (name, props) = w.block(pos);
    if !id_matches(&v["blocks"], "block", &name, w) {
        return false;
    }
    if let Some(state) = v["state"].as_object() {
        for (k, want) in state {
            let have = props.get(k).cloned().unwrap_or_default();
            let ok = match want {
                Value::String(s) => have == *s,
                Value::Bool(b) => have == b.to_string(),
                Value::Number(n) => have == n.to_string(),
                Value::Object(bounds) => w
                    .block_property_values(&name, k)
                    .is_some_and(|domain| state_ranges::matches(bounds, &have, &domain)),
                _ => false,
            };
            if !ok {
                return false;
            }
        }
    }
    // `matchesBlockEntity`: the block entity's data holds the pattern
    // (`NbtPredicate.matches`, `NbtUtils.compareNbt`); no block entity fails.
    if let Some(nbt) = v["nbt"].as_str() {
        let Ok((pattern, _)) = horizon_core::nbt::parse_snbt(nbt) else {
            return false;
        };
        if !crate::nbt_path::compare_nbt(&pattern, w.block_entity_nbt(pos).as_ref()) {
            return false;
        }
    }
    true
}
/// `LocationPredicate`.
pub fn location(v: &Value, p: [f64; 3], w: &dyn World) -> bool {
    if v.is_null() {
        return true;
    }
    let pos = [
        p[0].floor() as i32,
        p[1].floor() as i32,
        p[2].floor() as i32,
    ];
    let posv = &v["position"];
    if !range_f(&posv["x"], p[0]) || !range_f(&posv["y"], p[1]) || !range_f(&posv["z"], p[2]) {
        return false;
    }
    if let Some(d) = v["dimension"].as_str()
        && full(d) != w.dimension()
    {
        return false;
    }
    if !v["biomes"].is_null()
        && !w.check_biome(pos, &mut |b| {
            id_matches(&v["biomes"], "worldgen/biome", b, w)
        })
    {
        return false;
    }
    if !v["structures"].is_null()
        && !w.any_structure(pos, &mut |s| {
            id_matches(&v["structures"], "worldgen/structure", s, w)
        })
    {
        return false;
    }
    if let Some(b) = v["can_see_sky"].as_bool()
        && b != w.can_see_sky(pos)
    {
        return false;
    }
    if let Some(b) = v["smokey"].as_bool()
        && b != w.smokey(pos)
    {
        return false;
    }
    if !v["light"].is_null() && !range_i(&v["light"]["light"], i64::from(w.light(pos))) {
        return false;
    }
    if !v["block"].is_null() && !block(&v["block"], pos, w) {
        return false;
    }
    if !v["fluid"].is_null() {
        let Some(f) = w.fluid(pos) else {
            return false;
        };
        if !id_matches(&v["fluid"]["fluids"], "fluid", &f, w) {
            return false;
        }
    }
    true
}
/// `DataComponentExactPredicate.test` on an entity: every expected
/// component equals what the entity reports (absent ones never match).
fn components(expected: &Value, entity: &EntityView) -> bool {
    expected.as_object().is_some_and(|o| {
        o.iter().all(|(id, want)| {
            let id = full(id);
            if id == "minecraft:custom_name" {
                return entity.custom_name.as_ref().is_some_and(|have| {
                    crate::scoreboard::canonical_component(have)
                        == crate::scoreboard::canonical_component(want)
                });
            }
            want.as_str().is_some_and(|want| {
                entity
                    .components
                    .iter()
                    .any(|(k, v)| full(k) == id && full(v) == full(want))
            })
        })
    })
}
/// `DistancePredicate.matches` between two points.
pub fn distance(v: &Value, a: [f64; 3], b: [f64; 3]) -> bool {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    range_f(&v["x"], d[0].abs())
        && range_f(&v["y"], d[1].abs())
        && range_f(&v["z"], d[2].abs())
        && range_f(&v["horizontal"], (d[0] * d[0] + d[2] * d[2]).sqrt())
        && range_f(
            &v["absolute"],
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt(),
        )
}
/// `MinMaxBounds.Doubles.matches` and `matchesSqr`, only for movement predicates.
fn movement_range(v: &Value, value: f64, squared: bool) -> bool {
    let (mut min, mut max) = match v {
        Value::Null => (None, None),
        Value::Number(n) => {
            let Some(n) = n.as_f64() else { return false };
            (Some(n), Some(n))
        }
        Value::Object(o) => {
            let read = |key| match o.get(key) {
                None => Some(None),
                Some(n) => n.as_f64().map(Some),
            };
            let (Some(min), Some(max)) = (read("min"), read("max")) else {
                return false;
            };
            (min, max)
        }
        _ => return false,
    };
    if squared {
        min = min.map(|n| n * n);
        max = max.map(|n| n * n);
    }
    if min.is_some_and(|n| n > value) {
        return false;
    }
    max.is_none_or(|n| n >= value)
}

/// `MovementPredicate.matches`: known movement is scaled by 20 before the ordered tests.
fn movement(p: &Value, m: MovementView) -> bool {
    if !p.is_object() {
        return false;
    }
    let [x, y, z] = m.per_tick.map(|v| v * 20.0);
    movement_range(&p["x"], x, false)
        && movement_range(&p["y"], y, false)
        && movement_range(&p["z"], z, false)
        && movement_range(&p["speed"], x * x + y * y + z * z, true)
        && movement_range(&p["horizontal_speed"], x * x + z * z, true)
        && movement_range(&p["vertical_speed"], y.abs(), false)
        && movement_range(&p["fall_distance"], m.fall_distance, false)
}

/// `EntityPredicate` (26.x keyed sub-predicates).
pub fn entity(v: &Value, e: &EntityView, w: &dyn World, origin: [f64; 3]) -> bool {
    if v.is_null() {
        return true;
    }
    let Some(o) = v.as_object() else {
        return false;
    };
    for (key, p) in o {
        // `EntityPredicate.CODEC`: the keys are sub-predicate type ids.
        let ok = match &*full(key) {
            "minecraft:entity_type" => id_matches(p, "entity_type", &e.kind, w),
            "minecraft:location" => location(p, e.position, w),
            // `SteppingOnPredicate.matches`: only while on the ground, at the
            // centre of `Entity.getOnPos()`.
            "minecraft:stepping_on" => {
                e.on_ground && location(p, block_center(on_pos(e, 1.0e-5, w)), w)
            }
            // `MovementAffectedByPredicate.matches`: at the centre of
            // `Entity.getBlockPosBelowThatAffectsMyMovement()`.
            "minecraft:movement_affected_by" => {
                location(p, block_center(on_pos(e, 0.500001, w)), w)
            }
            "minecraft:distance" => distance(p, e.position, origin),
            "minecraft:movement" => e.movement.is_some_and(|m| movement(p, m)),
            "minecraft:flags" => {
                // `EntityFlagsPredicate.matches`; `is_flying` is a gliding
                // `LivingEntity` or a player in creative flight.
                let f = |k: &str, have: bool| p[k].as_bool().is_none_or(|want| want == have);
                f("is_on_fire", e.on_fire)
                    && f("is_sneaking", e.sneaking)
                    && f("is_sprinting", e.sprinting)
                    && f("is_swimming", e.swimming)
                    && f("is_flying", e.flying || e.fall_flying)
                    && f("is_baby", e.baby)
                    && f("is_on_ground", e.on_ground)
                    && f("is_in_water", e.in_water)
                    && f("is_fall_flying", e.fall_flying)
            }
            "minecraft:equipment" => {
                let slots = [
                    "mainhand", "offhand", "head", "chest", "legs", "feet", "body",
                ];
                slots.iter().enumerate().all(|(i, s)| {
                    p[*s].is_null()
                        || e.equipment[i]
                            .as_ref()
                            .is_some_and(|it| item(&p[*s], it, w))
                })
            }
            "minecraft:slots" => slots(p, e, w),
            "minecraft:vehicle" => e
                .vehicle
                .as_ref()
                .is_some_and(|veh| entity(p, veh, w, origin)),
            // PassengerPredicate.matches: any passenger matches the nested predicate.
            "minecraft:passenger" => e
                .passengers
                .iter()
                .any(|passenger| entity(p, passenger, w, origin)),
            // `TargetedEntityPredicate.matches`: the target of the Mob, when
            // it has one, matches the nested predicate (a null target fails).
            "minecraft:targeted_entity" => e
                .targeted_entity
                .and_then(|who| w.entity_view(who))
                .is_some_and(|target| entity(p, &target, w, origin)),
            "minecraft:effects" => p.as_object().is_some_and(|m| {
                // `MobEffectsPredicate.matches`: every listed effect instance
                // exists and passes its amplifier, duration and flags.
                m.iter().all(|(id, want)| {
                    e.effects.iter().any(|have| {
                        have.id == *full(id)
                            && range_i(&want["amplifier"], i64::from(have.amplifier))
                            && range_i(&want["duration"], i64::from(have.duration))
                            && want["ambient"].as_bool().is_none_or(|b| b == have.ambient)
                            && want["visible"].as_bool().is_none_or(|b| b == have.visible)
                    })
                })
            }),
            // `EntityNbtPredicate.matches`: the entity's compound holds the
            // pattern (`NbtUtils.compareNbt`); no compound known fails.
            "minecraft:nbt" => p.as_str().is_some_and(|s| {
                horizon_core::nbt::parse_snbt(s).is_ok_and(|(pattern, _)| {
                    crate::nbt_path::compare_nbt(&pattern, e.nbt.as_ref())
                })
            }),
            "minecraft:type_specific/player" => {
                // `PlayerPredicate.matches`: `instanceof ServerPlayer` first,
                // then the game mode, what it looks at and its `input`.
                e.kind == "minecraft:player"
                    && p["gamemode"].as_array().is_none_or(|modes| {
                        e.gamemode
                            .as_deref()
                            .is_some_and(|g| modes.iter().any(|m| m.as_str() == Some(g)))
                    })
                    && (p["looking_at"].is_null()
                        || e.looking_at
                            .as_ref()
                            .is_some_and(|t| entity(&p["looking_at"], t, w, origin)))
                    && (p["input"].is_null() || input(&p["input"], e))
                    && player_facts(p, &e.player_facts)
            }
            "minecraft:type_specific/lightning" => {
                // `LightningBoltPredicate.matches`: only a bolt, then the
                // blocks it set on fire and any entity it struck.
                e.kind == "minecraft:lightning_bolt"
                    && range_i(&p["blocks_set_on_fire"], i64::from(e.blocks_set_on_fire))
                    && (p["entity_struck"].is_null()
                        || e.struck
                            .iter()
                            .any(|s| entity(&p["entity_struck"], s, w, origin)))
            }
            "minecraft:type_specific/fishing_hook" => p["in_open_water"]
                .as_bool()
                .is_none_or(|want| e.fishing_open_water == Some(want)),
            // `SheepPredicate.matches`: only a sheep, then the optional
            // `sheared` flag (an omitted one asks nothing).
            "minecraft:type_specific/sheep" => e
                .sheep_sheared
                .is_some_and(|have| p["sheared"].as_bool().is_none_or(|want| want == have)),
            // `CubeMobPredicate.matches`: only a slime, magma cube or sulfur
            // cube, then the `size` bounds on `AbstractCubeMob.getSize`.
            "minecraft:type_specific/cube_mob" => e
                .cube_size
                .is_some_and(|size| range_i(&p["size"], i64::from(size))),
            // `RaiderPredicate.matches`: only a raider, then both flags
            // (they default to false in the codec).
            "minecraft:type_specific/raider" => e.raider.is_some_and(|raider| {
                p["has_raid"].as_bool().unwrap_or(false) == raider.has_raid
                    && p["is_captain"].as_bool().unwrap_or(false) == raider.is_captain
            }),
            // `PeriodicEntityTickPredicate.matches`: `entity.tickCount`
            // modulo the period, a positive integer in the codec.
            "minecraft:periodic_tick" => {
                let period = p.as_i64().filter(|n| *n > 0);
                period.is_some_and(|n| e.tick_count.is_some_and(|t| i64::from(t) % n == 0))
            }
            "minecraft:components" => components(p, e),
            // `TeamPredicate.matches`: a non-null effective team whose name
            // equals the string exactly.
            "minecraft:team" => {
                matches!((p.as_str(), &e.team), (Some(want), Some(have)) if want == have)
            }
            // `EntityPartialComponentsPredicate.matches`: every listed
            // component predicate must hold; a type this view cannot supply
            // fails rather than passing unconstrained.
            "minecraft:predicates" => entity_components(p, e, w),
            // `EntityTagPredicate.matches`: any_of, all_of and none_of over
            // `Entity.getTags`; omitted lists ask nothing.
            "minecraft:entity_tags" => entity_tags(p, e),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}
/// `Vec3.atCenterOf(BlockPos)`: the point a location predicate reads for a
/// block a sub-predicate names.
fn block_center(p: [i32; 3]) -> [f64; 3] {
    [
        f64::from(p[0]) + 0.5,
        f64::from(p[1]) + 0.5,
        f64::from(p[2]) + 0.5,
    ]
}
/// `Entity.getOnPos(offset)`: the main supporting block, except that walls,
/// fence gates and (below half a block) fences keep the entity's supporting
/// block instead of the column below its feet; without a supporting block the
/// column below the feet is used.
fn on_pos(e: &EntityView, offset: f32, w: &dyn World) -> [i32; 3] {
    let y = (e.position[1] - f64::from(offset)).floor() as i32;
    let Some(p) = e.supporting_block else {
        return [
            e.position[0].floor() as i32,
            y,
            e.position[2].floor() as i32,
        ];
    };
    if offset <= 1.0e-5 {
        return p;
    }
    let (name, _) = w.block(p);
    let keeps_support = w.in_tag("block", "minecraft:walls", &name)
        || w.in_tag("block", "minecraft:fence_gates", &name)
        || (offset <= 0.5 && w.in_tag("block", "minecraft:fences", &name));
    if keeps_support { p } else { [p[0], y, p[2]] }
}
/// The optional string list a tag predicate field carries. `None` is the
/// omitted field; a non-list or a non-string entry is no predicate.
fn tag_list(p: &Value, key: &str) -> Result<Option<Vec<String>>, ()> {
    match &p[key] {
        Value::Null => Ok(None),
        Value::Array(a) => a
            .iter()
            .map(|v| v.as_str().map(str::to_owned).ok_or(()))
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        _ => Err(()),
    }
}
/// `EntityTagPredicate.matches`: the entity's command tags. A view without
/// them fails rather than matching an invented empty set.
fn entity_tags(p: &Value, e: &EntityView) -> bool {
    let Some(tags) = e.entity_tags.as_ref() else {
        return false;
    };
    if !p.is_object() {
        return false;
    }
    let (Ok(any_of), Ok(all_of), Ok(none_of)) = (
        tag_list(p, "any_of"),
        tag_list(p, "all_of"),
        tag_list(p, "none_of"),
    ) else {
        return false;
    };
    any_of.is_none_or(|list| list.iter().any(|tag| tags.contains(tag)))
        && none_of.is_none_or(|list| !list.iter().any(|tag| tags.contains(tag)))
        && all_of.is_none_or(|list| list.iter().all(|tag| tags.contains(tag)))
}
/// `EntityPartialComponentsPredicate.matches`: the component predicates an
/// entity can carry. `Entity.get` supplies `CUSTOM_NAME` and `CUSTOM_DATA`
/// (plus `VILLAGER_VARIANT` on villagers), so those are read; the remaining
/// registered predicate types name item components, which `Entity.get`
/// answers null for, so they fail, as does any other key.
fn entity_components(v: &Value, e: &EntityView, w: &dyn World) -> bool {
    v.as_object().is_some_and(|map| {
        map.iter().all(|(key, want)| match &*full(key) {
            // `custom_name` has no registered predicate type, so
            // `DataComponentPredicate.Type.CODEC` resolves it through the
            // data-component-type arm to an `AnyValueType` on `CUSTOM_NAME`.
            // That type's codec is `MapCodec.unitCodec`: decoding calls
            // `getMap` on the written value, so any map parses (its contents
            // are dropped) and a non-map is a parse error. `AnyValue.matches`
            // is then presence only (`get(CUSTOM_NAME) != null`), so a map
            // value of any contents matches a named entity and a non-map
            // never does. (The exact predicate in `components` above is a
            // different codec and keeps value equality.)
            "minecraft:custom_name" => want.as_object().is_some() && e.custom_name.is_some(),
            "minecraft:custom_data" => want.as_str().is_some_and(|s| {
                e.custom_data.as_ref().is_some_and(|actual| {
                    horizon_core::nbt::parse_snbt(s).is_ok_and(|(pattern, _)| {
                        crate::nbt_path::compare_nbt(&pattern, Some(actual))
                    })
                })
            }),
            "minecraft:villager/variant" => {
                !want.is_null()
                    && e.variant
                        .as_deref()
                        .is_some_and(|variant| id_matches(want, "villager_type", variant, w))
            }
            _ => false,
        })
    })
}
/// `SlotsPredicate.matches`: every named `SlotRange` needs a slot whose
/// stack matches its `ItemPredicate`. A range the view cannot supply fails
/// (vanilla skips a slot whose `getSlot` is null too).
fn slots(v: &Value, e: &EntityView, w: &dyn World) -> bool {
    v.as_object().is_some_and(|ranges| {
        ranges.iter().all(|(range, item_pred)| {
            slot_range_ids(range).is_some_and(|ids| {
                ids.iter().any(|id| {
                    e.slots
                        .get(id)
                        .is_some_and(|stack| item(item_pred, stack, w))
                })
            })
        })
    })
}
/// The numbered slots a `SlotRanges` name selects. These are the exact names
/// its codec accepts (`container.N`, `container.*` and so on); any other
/// name is no range and fails.
fn slot_range_ids(name: &str) -> Option<Vec<i32>> {
    let fixed = |ids: &[i32]| Some(ids.to_vec());
    match name {
        "contents" => fixed(&[0]),
        "weapon" | "weapon.mainhand" => fixed(&[98]),
        "weapon.offhand" => fixed(&[99]),
        "weapon.*" => fixed(&[98, 99]),
        "armor.head" => fixed(&[103]),
        "armor.chest" => fixed(&[102]),
        "armor.legs" => fixed(&[101]),
        "armor.feet" => fixed(&[100]),
        "armor.body" => fixed(&[105]),
        "armor.*" => fixed(&[103, 102, 101, 100, 105]),
        "saddle" => fixed(&[106]),
        "horse.chest" | "player.cursor" => fixed(&[499]),
        _ => {
            for (prefix, start, len) in [
                ("container.", 0, 54),
                ("hotbar.", 0, 9),
                ("inventory.", 9, 27),
                ("enderchest.", 200, 27),
                ("mob.inventory.", 300, 8),
                ("horse.", 500, 15),
                ("player.crafting.", 500, 4),
            ] {
                let Some(rest) = name.strip_prefix(prefix) else {
                    continue;
                };
                if rest == "*" {
                    return Some((start..start + len).collect());
                }
                let Ok(i) = rest.parse::<i32>() else {
                    return None;
                };
                if i < 0 || i >= len || i.to_string() != rest {
                    return None;
                }
                return Some(vec![start + i]);
            }
            None
        }
    }
}
/// The rest of `PlayerPredicate.matches` (expected from it): the experience
/// level in the `level` bounds; the food (`FoodPredicate.matches`); each
/// `stats` entry's value (0 when never counted) in its bounds; each listed
/// recipe known or not as asked; each listed advancement loaded, and done or
/// not, or each named criterion of it granted or not. A field asked of facts
/// that weren't filled fails.
fn player_facts(p: &Value, f: &PlayerFacts) -> bool {
    let level = &p["level"];
    if !level.is_null() && !f.level.is_some_and(|l| range_i(level, i64::from(l))) {
        return false;
    }
    // `FoodPredicate.matches`: the food level in `level`, then the
    // saturation (a float, compared as a double) in `saturation`.
    let food = &p["food"];
    if !food.is_null() {
        let Some((level, saturation)) = f.food else {
            return false;
        };
        if !range_i(&food["level"], i64::from(level))
            || !range_f(&food["saturation"], f64::from(saturation))
        {
            return false;
        }
    }
    let stats = &p["stats"];
    if !stats.is_null() {
        let Some(list) = stats.as_array() else {
            return false;
        };
        // `StatMatcher.matches`: the counter's value for the type's stat.
        let ok = list.is_empty()
            || f.stats.as_ref().is_some_and(|counts| {
                list.iter().all(|m| {
                    let (Some(ty), Some(stat)) = (m["type"].as_str(), m["stat"].as_str()) else {
                        return false;
                    };
                    let value = counts
                        .get(&*full(ty))
                        .and_then(|of| of.get(&*full(stat)))
                        .copied()
                        .unwrap_or(0);
                    range_i(&m["value"], i64::from(value))
                })
            });
        if !ok {
            return false;
        }
    }
    let recipes = &p["recipes"];
    if !recipes.is_null() {
        let Some(map) = recipes.as_object() else {
            return false;
        };
        let ok = map.is_empty()
            || f.recipes.as_ref().is_some_and(|known| {
                map.iter().all(|(id, want)| {
                    want.as_bool()
                        .is_some_and(|want| known.contains(&*full(id)) == want)
                })
            });
        if !ok {
            return false;
        }
    }
    let advancements = &p["advancements"];
    if !advancements.is_null() {
        let Some(map) = advancements.as_object() else {
            return false;
        };
        let ok = map.is_empty()
            || f.advancements.as_ref().is_some_and(|(tree, progress)| {
                map.iter().all(|(id, want)| {
                    // An advancement that isn't loaded matches nothing.
                    let Some(a) = tree.get(&full(id)) else {
                        return false;
                    };
                    match want {
                        // `AdvancementDonePredicate`.
                        Value::Bool(want) => progress.done(a) == *want,
                        // `AdvancementCriterionsPredicate`: a criterion the
                        // advancement doesn't have matches nothing.
                        Value::Object(criteria) => criteria.iter().all(|(name, want)| {
                            want.as_bool().is_some_and(|want| {
                                a.criteria.iter().any(|c| c.name == *name)
                                    && progress.has(&a.id, name) == want
                            })
                        }),
                        _ => false,
                    }
                })
            });
        if !ok {
            return false;
        }
    }
    true
}
/// `InputPredicate.matches`: the player's held inputs. The sneak input is
/// what the game holds; the other inputs have no source here yet and count
/// as unconstrained.
fn input(p: &Value, e: &EntityView) -> bool {
    p["sneak"]
        .as_bool()
        .is_none_or(|want| want == e.input_sneak)
}
/// `KilledByArrowTrigger.TriggerInstance.matches`: the weapon, each listed
/// victim condition matched by a distinct victim, and the count of entity types.
pub fn killed_by_arrow(
    c: &Value,
    me: &EntityView,
    victims: &[EntityView],
    weapon: Option<&ItemView>,
    w: &dyn World,
) -> bool {
    fn ctx<'a>(e: &'a EntityView, me: &EntityView) -> Entities<'a> {
        Entities {
            this: Some(e),
            origin: me.position,
            tool: None,
            block_pos: None,
        }
    }
    if !conditions(&c["player"], &ctx(me, me), w) {
        return false;
    }
    if !c["fired_from_weapon"].is_null()
        && !weapon.is_some_and(|it| item(&c["fired_from_weapon"], it, w))
    {
        return false;
    }
    let mut left: Vec<&EntityView> = victims.iter().collect();
    for want in c["victims"].as_array().into_iter().flatten() {
        let Some(i) = left.iter().position(|e| conditions(want, &ctx(e, me), w)) else {
            return false;
        };
        left.remove(i);
    }
    let kinds: BTreeSet<&str> = victims.iter().map(|e| e.kind.as_str()).collect();
    range_i(&c["unique_entity_types"], kinds.len() as i64)
}
/// `KilledTrigger.TriggerInstance.matches`: the player, the other entity
/// (the one killed, or the killer for `entity_killed_player`) and the
/// killing blow (none: any `killing_blow` fails).
pub fn killed(
    c: &Value,
    me: &EntityView,
    target: &EntityView,
    blow: Option<&DamageView>,
    w: &dyn World,
) -> bool {
    let pctx = Entities {
        this: Some(me),
        origin: me.position,
        tool: None,
        block_pos: None,
    };
    let ectx = Entities {
        this: Some(target),
        ..pctx
    };
    let blow_ok = c["killing_blow"].is_null()
        || blow.is_some_and(|d| damage_source(&c["killing_blow"], d, w, me.position));
    conditions(&c["player"], &pctx, w) && conditions(&c["entity"], &ectx, w) && blow_ok
}
/// A blow recorded by its damage type and causing entity, as `killing_blow`
/// sees it: the projectile those types name is the direct entity, at `at`;
/// otherwise the causing entity dealt it itself (`DamageSource.isDirect`).
pub fn recorded_blow(kind: String, source: Option<EntityView>, at: [f64; 3]) -> DamageView {
    let projectile = match kind.as_str() {
        "minecraft:arrow" => Some("minecraft:arrow"),
        "minecraft:fireball" | "minecraft:small_fireball" => Some("minecraft:fireball"),
        "minecraft:wither_skull" => Some("minecraft:wither_skull"),
        "minecraft:fireworks" => Some("minecraft:firework_rocket"),
        _ => None,
    };
    DamageView {
        kind,
        is_direct: projectile.is_none(),
        direct: match projectile {
            Some(kind) => Some(EntityView {
                kind: kind.into(),
                position: at,
                ..Default::default()
            }),
            None => source.clone(),
        },
        source,
        ..Default::default()
    }
}
/// A damage event as `DamagePredicate` sees it.
#[derive(Clone, Debug, Default)]
pub struct DamageView {
    /// The damage type id (`minecraft:arrow`).
    pub kind: String,
    /// `DamageSource.getDirectEntity` and `getEntity`.
    pub direct: Option<EntityView>,
    pub source: Option<EntityView>,
    /// `DamageSource.isDirect`: the direct entity is the causing one.
    pub is_direct: bool,
    /// The damage before and after the shield took its share.
    pub original: f32,
    pub actual: f32,
    pub blocked: bool,
}
/// `DamagePredicate`, with its `DamageSourcePredicate` as `type`.
pub fn damage(v: &Value, d: &DamageView, w: &dyn World, origin: [f64; 3]) -> bool {
    if v.is_null() {
        return true;
    }
    let by = |key: &str, e: &Option<EntityView>| {
        v[key].is_null() || e.as_ref().is_some_and(|e| entity(&v[key], e, w, origin))
    };
    if !range_f(&v["dealt"], f64::from(d.original))
        || !range_f(&v["taken"], f64::from(d.actual))
        || !by("source_entity", &d.source)
        || v["blocked"].as_bool().is_some_and(|b| b != d.blocked)
    {
        return false;
    }
    damage_source(&v["type"], d, w, origin)
}
/// `DamageSourcePredicate`: the damage type's tags and the entities behind it.
pub fn damage_source(ty: &Value, d: &DamageView, w: &dyn World, origin: [f64; 3]) -> bool {
    if ty.is_null() {
        return true;
    }
    let tags_ok = ty["tags"].as_array().into_iter().flatten().all(|t| {
        // `TagPredicate`: a `HolderSet`, like `id_matches`.
        id_matches(&t["id"], "damage_type", &d.kind, w) == t["expected"].as_bool().unwrap_or(true)
    });
    let direct_ok = ty["direct_entity"].is_null()
        || d.direct
            .as_ref()
            .is_some_and(|e| entity(&ty["direct_entity"], e, w, origin));
    let source_ok = ty["source_entity"].is_null()
        || d.source
            .as_ref()
            .is_some_and(|e| entity(&ty["source_entity"], e, w, origin));
    tags_ok && direct_ok && source_ok && ty["is_direct"].as_bool().is_none_or(|b| b == d.is_direct)
}
/// The entities a loot-style condition list may refer to.
pub struct Entities<'a> {
    pub this: Option<&'a EntityView>,
    pub origin: [f64; 3],
    pub tool: Option<&'a ItemView>,
    pub block_pos: Option<[i32; 3]>,
}
/// Conditions shared by item/entity interactions and thrown-item pickups.
pub fn item_entity(
    v: &Value,
    player: &EntityView,
    target: &EntityView,
    stack: &ItemView,
    w: &dyn World,
) -> bool {
    let pctx = Entities {
        this: Some(player),
        origin: player.position,
        tool: None,
        block_pos: None,
    };
    let ectx = Entities {
        this: Some(target),
        ..pctx
    };
    conditions(&v["player"], &pctx, w)
        && conditions(&v["entity"], &ectx, w)
        && item(&v["item"], stack, w)
}

/// `RecipeCraftedTrigger.TriggerInstance.matches`: each ingredient predicate
/// takes a different one of the stacks used, in order.
pub fn recipe_ingredients(v: &Value, used: &[ItemView], w: &dyn World) -> bool {
    let Some(preds) = v.as_array() else {
        return true;
    };
    let mut remaining: Vec<&ItemView> = used.iter().collect();
    preds.iter().all(|p| {
        let Some(i) = remaining.iter().position(|it| item(p, it, w)) else {
            return false;
        };
        remaining.remove(i);
        true
    })
}

/// A `ContextAwarePredicate`: a list of loot conditions (or one condition).
/// Invalid references are distinct from false: inversion must not accept them.
pub fn conditions(v: &Value, ctx: &Entities, w: &dyn World) -> bool {
    references_valid(v, w) && conditions_with(v, ctx, &mut |v, ctx| condition_leaf(v, ctx, w))
}

fn collect_tick_player_filter(v: &Value, filter: &mut TickFilter) {
    match v {
        Value::Array(list) => {
            for item in list {
                collect_tick_player_filter(item, filter);
            }
        }
        Value::Object(o) if o.contains_key("condition") || o.contains_key("type") => {
            let ty = o
                .get("condition")
                .or_else(|| o.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match &*full(ty) {
                "minecraft:all_of" => {
                    for term in terms(v) {
                        collect_tick_player_filter(term, filter);
                    }
                }
                "minecraft:entity_properties"
                    if o.get("entity")
                        .and_then(Value::as_str)
                        .is_none_or(|e| e == "this") =>
                {
                    collect_entity_filter(&v["predicate"], filter)
                }
                _ => {}
            }
        }
        Value::Object(_) => collect_entity_filter(v, filter),
        _ => {}
    }
}

fn collect_entity_filter(predicate: &Value, filter: &mut TickFilter) {
    let Some(o) = predicate.as_object() else {
        return;
    };
    for (key, p) in o {
        match &*full(key) {
            "minecraft:flags" => {
                if p["is_sneaking"].as_bool() == Some(true) {
                    filter.requires_sneaking = true;
                }
                if p["is_sprinting"].as_bool() == Some(true) {
                    filter.requires_sprinting = true;
                }
                if p["is_swimming"].as_bool() == Some(true) {
                    filter.requires_swimming = true;
                }
                if p["is_on_fire"].as_bool() == Some(true) {
                    filter.requires_on_fire = true;
                }
            }
            "minecraft:vehicle" if !p.is_null() => {
                filter.requires_vehicle = true;
            }
            "minecraft:effects" if p.as_object().is_some_and(|m| !m.is_empty()) => {
                filter.requires_effects = true;
            }
            "minecraft:equipment" => {
                const SLOTS: [&str; 6] = ["mainhand", "offhand", "head", "chest", "legs", "feet"];
                for (bit, slot) in SLOTS.iter().enumerate() {
                    if !p[*slot].is_null() {
                        filter.requires_equipment_mask |= 1 << bit;
                    }
                }
            }
            "minecraft:location" => {
                if let Some(block) = p["block"]["blocks"].as_str()
                    && !block.starts_with('#')
                {
                    filter.requires_location_block = Some(full(block).into_owned());
                }
            }
            _ => {}
        }
    }
}

fn has_string_reference(v: &Value) -> bool {
    match v {
        Value::String(_) => true,
        Value::Array(list) => list.iter().any(has_string_reference),
        Value::Object(o) => {
            let kind = o
                .get("condition")
                .or_else(|| o.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match &*full(kind) {
                "minecraft:inverted" => has_string_reference(&v["term"]),
                "minecraft:all_of" | "minecraft:any_of" => {
                    terms(v).iter().any(has_string_reference)
                }
                _ => false,
            }
        }
        _ => false,
    }
}

/// Every named predicate `v` reaches is loaded, and none reaches itself.
pub fn references_valid(v: &Value, w: &dyn World) -> bool {
    if !has_string_reference(v) {
        return true;
    }
    predicate_references(v, w, &mut BTreeSet::new()).is_ok()
}

enum InvalidReference {
    Missing,
    Cycle,
}

/// `Validatable.validateHolder`'s active-name rule, as a defensive check on
/// this evaluation context. Check every typed reference before boolean
/// short-circuiting; this does not implement registry/startup admission.
fn predicate_references(
    v: &Value,
    w: &dyn World,
    active: &mut BTreeSet<String>,
) -> Result<(), InvalidReference> {
    match v {
        Value::String(id) => {
            let id = full(id).into_owned();
            if !active.insert(id.clone()) {
                return Err(InvalidReference::Cycle);
            }
            let result = w
                .predicate(&id)
                .ok_or(InvalidReference::Missing)
                .and_then(|v| predicate_references(v, w, active));
            active.remove(&id);
            result
        }
        Value::Array(list) => list
            .iter()
            .try_for_each(|v| predicate_references(v, w, active)),
        Value::Object(o) => {
            let kind = o
                .get("condition")
                .or_else(|| o.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match &*full(kind) {
                "minecraft:inverted" => predicate_references(&v["term"], w, active),
                "minecraft:all_of" | "minecraft:any_of" => terms(v)
                    .iter()
                    .try_for_each(|v| predicate_references(v, w, active)),
                _ => Ok(()),
            }
        }
        _ => Ok(()),
    }
}

/// `terms` as `HolderSetCodec` reads it: a list, or one holder alone; a `#tag` is not expanded.
fn terms(v: &Value) -> &[Value] {
    match &v["terms"] {
        Value::Array(list) => list,
        Value::Null => &[],
        Value::String(tag) if tag.starts_with('#') => &[],
        one => std::slice::from_ref(one),
    }
}

/// The existing condition traversal with a caller-owned leaf context.
/// Leaves run synchronously, in order, with normal boolean short-circuiting.
pub fn conditions_with(
    v: &Value,
    ctx: &Entities,
    test: &mut dyn FnMut(&Value, &Entities) -> bool,
) -> bool {
    match v {
        Value::Null => true,
        Value::Array(list) => list.iter().all(|c| conditions_with(c, ctx, test)),
        Value::Object(o) if o.contains_key("condition") || o.contains_key("type") => {
            let ty = o
                .get("condition")
                .or_else(|| o.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match &*full(ty) {
                "minecraft:inverted" => !conditions_with(&v["term"], ctx, test),
                "minecraft:all_of" => terms(v).iter().all(|t| conditions_with(t, ctx, test)),
                "minecraft:any_of" => terms(v).iter().any(|t| conditions_with(t, ctx, test)),
                _ => test(v, ctx),
            }
        }
        _ => test(v, ctx),
    }
}

/// `LootItemRandomChanceCondition.test`: evaluate a literal float chance,
/// then always draw once, including at zero and one. Other provider forms
/// and additional fields are not supported by this bounded context.
pub fn literal_random_chance(v: &Value, draw: &mut dyn FnMut() -> f32) -> Option<bool> {
    let o = v.as_object()?;
    let ty = o.get("condition").or_else(|| o.get("type"))?.as_str()?;
    if full(ty) != "minecraft:random_chance"
        || o.keys()
            .any(|k| !matches!(k.as_str(), "condition" | "type" | "chance"))
    {
        return None;
    }
    let chance = o.get("chance")?.as_f64()? as f32;
    Some(draw() < chance)
}

fn condition_leaf(v: &Value, ctx: &Entities, w: &dyn World) -> bool {
    match v {
        Value::Object(o) if o.contains_key("condition") || o.contains_key("type") => {
            let ty = o
                .get("condition")
                .or_else(|| o.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match &*full(ty) {
                // EntityHasScoreCondition.test/hasScore: missing objective or
                // score fails; this bounded path supports constant integer ranges.
                "minecraft:entity_scores" if v["entity"].as_str() == Some("this") => {
                    let scores = ctx.this.and_then(|e| e.scores.as_ref());
                    v["scores"].as_object().is_some_and(|tests| {
                        scores.is_some_and(|scores| {
                            tests.iter().all(|(objective, range)| {
                                // Do not treat unsupported number providers as
                                // absent min/max bounds in the shared range helper.
                                let numeric = range.as_i64().is_some()
                                    || range.as_object().is_some_and(|bounds| {
                                        bounds.iter().all(|(key, value)| {
                                            matches!(key.as_str(), "min" | "max")
                                                && value.as_i64().is_some()
                                        })
                                    });
                                numeric
                                    && scores
                                        .get(objective)
                                        .is_some_and(|score| range_i(range, i64::from(*score)))
                            })
                        })
                    })
                }
                "minecraft:entity_properties" => ctx
                    .this
                    .is_some_and(|e| entity(&v["predicate"], e, w, ctx.origin)),
                "minecraft:location_check" => {
                    let base = ctx.block_pos.map_or(ctx.origin, |b| {
                        [
                            f64::from(b[0]) + 0.5,
                            f64::from(b[1]) + 0.5,
                            f64::from(b[2]) + 0.5,
                        ]
                    });
                    let off = [
                        v["offsetX"].as_f64().unwrap_or(0.0),
                        v["offsetY"].as_f64().unwrap_or(0.0),
                        v["offsetZ"].as_f64().unwrap_or(0.0),
                    ];
                    location(
                        &v["predicate"],
                        [base[0] + off[0], base[1] + off[1], base[2] + off[2]],
                        w,
                    )
                }
                "minecraft:match_block" => ctx.block_pos.is_some_and(|b| block(v, b, w)),
                "minecraft:block_state_property" => ctx.block_pos.is_some_and(|b| {
                    let mut pred = serde_json::Map::new();
                    pred.insert("blocks".into(), v["block"].clone());
                    if !v["properties"].is_null() {
                        pred.insert("state".into(), v["properties"].clone());
                    }
                    block(&Value::Object(pred), b, w)
                }),
                "minecraft:match_tool" => ctx.tool.is_some_and(|t| item(&v["predicate"], t, w)),
                "minecraft:weather_check" => {
                    // WeatherCheck.test: absent fields impose no constraint.
                    let (rain, thunder) = w.weather();
                    v["raining"].as_bool().is_none_or(|r| r == rain)
                        && v["thundering"].as_bool().is_none_or(|t| t == thunder)
                }
                _ => false,
            }
        }
        // An inline entity predicate (old-style).
        Value::Object(_) => ctx.this.is_some_and(|e| entity(v, e, w, ctx.origin)),
        // A named predicate reference: its loaded definition, walked like any other.
        Value::String(id) => w
            .predicate(&full(id))
            .is_some_and(|v| conditions_with(v, ctx, &mut |v, ctx| condition_leaf(v, ctx, w))),
        _ => false,
    }
}

/// One node of `TreeNodePosition`, the Walker layout of a display tree.
struct Place {
    adv: usize,
    parent: Option<usize>,
    previous: Option<usize>,
    child_index: i32,
    children: Vec<usize>,
    ancestor: usize,
    thread: Option<usize>,
    x: i32,
    y: f32,
    modifier: f32,
    change: f32,
    shift: f32,
}
struct Layout<'a> {
    tree: &'a Tree,
    kids: &'a [Vec<usize>],
    nodes: Vec<Place>,
}
impl Layout<'_> {
    fn build(
        &mut self,
        adv: usize,
        parent: Option<usize>,
        previous: Option<usize>,
        child_index: i32,
        depth: i32,
    ) -> usize {
        let me = self.nodes.len();
        self.nodes.push(Place {
            adv,
            parent,
            previous,
            child_index,
            children: Vec::new(),
            ancestor: me,
            thread: None,
            x: depth,
            y: -1.0,
            modifier: 0.0,
            change: 0.0,
            shift: 0.0,
        });
        let mut prev = None;
        for &c in &self.kids[adv] {
            prev = self.add_child(me, c, prev);
        }
        me
    }
    fn add_child(&mut self, me: usize, adv: usize, mut prev: Option<usize>) -> Option<usize> {
        if self.tree.list[adv].display.is_some() {
            let index = self.nodes[me].children.len() as i32 + 1;
            let depth = self.nodes[me].x + 1;
            let c = self.build(adv, Some(me), prev, index, depth);
            self.nodes[me].children.push(c);
            Some(c)
        } else {
            for &g in &self.kids[adv] {
                prev = self.add_child(me, g, prev);
            }
            prev
        }
    }
    fn first_walk(&mut self, v: usize) {
        let children = self.nodes[v].children.clone();
        let previous = self.nodes[v].previous;
        if children.is_empty() {
            self.nodes[v].y = previous.map_or(0.0, |p| self.nodes[p].y + 1.0);
            return;
        }
        let mut default_ancestor: Option<usize> = None;
        for &c in &children {
            self.first_walk(c);
            default_ancestor = Some(self.apportion(c, default_ancestor.unwrap_or(c)));
        }
        self.execute_shifts(v);
        let mid = (self.nodes[children[0]].y + self.nodes[children[children.len() - 1]].y) / 2.0;
        if let Some(p) = previous {
            self.nodes[v].y = self.nodes[p].y + 1.0;
            self.nodes[v].modifier = self.nodes[v].y - mid;
        } else {
            self.nodes[v].y = mid;
        }
    }
    fn second_walk(&mut self, v: usize, mod_sum: f32, depth: i32, mut min: f32) -> f32 {
        self.nodes[v].y += mod_sum;
        self.nodes[v].x = depth;
        min = min.min(self.nodes[v].y);
        let m = self.nodes[v].modifier;
        for c in self.nodes[v].children.clone() {
            min = self.second_walk(c, mod_sum + m, depth + 1, min);
        }
        min
    }
    fn third_walk(&mut self, v: usize, offset: f32) {
        self.nodes[v].y += offset;
        for c in self.nodes[v].children.clone() {
            self.third_walk(c, offset);
        }
    }
    fn execute_shifts(&mut self, v: usize) {
        let (mut shift, mut change) = (0.0, 0.0);
        for c in self.nodes[v].children.clone().into_iter().rev() {
            let n = &mut self.nodes[c];
            n.y += shift;
            n.modifier += shift;
            change += n.change;
            shift += n.shift + change;
        }
    }
    fn previous_or_thread(&self, v: usize) -> Option<usize> {
        self.nodes[v]
            .thread
            .or_else(|| self.nodes[v].children.first().copied())
    }
    fn next_or_thread(&self, v: usize) -> Option<usize> {
        self.nodes[v]
            .thread
            .or_else(|| self.nodes[v].children.last().copied())
    }
    fn apportion(&mut self, v: usize, mut default_ancestor: usize) -> usize {
        let Some(previous) = self.nodes[v].previous else {
            return default_ancestor;
        };
        let parent = self.nodes[v].parent.unwrap_or(v);
        let (mut vir, mut vor, mut vil) = (v, v, previous);
        let mut vol = self.nodes[parent].children[0];
        let mut sir = self.nodes[v].modifier;
        let mut sor = sir;
        let mut sil = self.nodes[vil].modifier;
        let mut sol = self.nodes[vol].modifier;
        while let (Some(l), Some(r)) = (self.next_or_thread(vil), self.previous_or_thread(vir)) {
            vil = l;
            vir = r;
            vol = self.previous_or_thread(vol).unwrap_or(vol);
            vor = self.next_or_thread(vor).unwrap_or(vor);
            self.nodes[vor].ancestor = v;
            let shift = self.nodes[vil].y + sil - (self.nodes[vir].y + sir) + 1.0;
            if shift > 0.0 {
                let a = self.ancestor_of(vil, v, default_ancestor);
                self.move_subtree(a, v, shift);
                sir += shift;
                sor += shift;
            }
            sil += self.nodes[vil].modifier;
            sir += self.nodes[vir].modifier;
            sol += self.nodes[vol].modifier;
            sor += self.nodes[vor].modifier;
        }
        if let Some(l) = self.next_or_thread(vil)
            && self.next_or_thread(vor).is_none()
        {
            self.nodes[vor].thread = Some(l);
            self.nodes[vor].modifier += sil - sor;
        } else {
            if let Some(r) = self.previous_or_thread(vir)
                && self.previous_or_thread(vol).is_none()
            {
                self.nodes[vol].thread = Some(r);
                self.nodes[vol].modifier += sir - sol;
            }
            default_ancestor = v;
        }
        default_ancestor
    }
    fn move_subtree(&mut self, me: usize, right: usize, shift: f32) {
        let subtrees = (self.nodes[right].child_index - self.nodes[me].child_index) as f32;
        if subtrees != 0.0 {
            self.nodes[right].change -= shift / subtrees;
            self.nodes[me].change += shift / subtrees;
        }
        let r = &mut self.nodes[right];
        r.shift += shift;
        r.y += shift;
        r.modifier += shift;
    }
    fn ancestor_of(&self, me: usize, other: usize, default_ancestor: usize) -> usize {
        let a = self.nodes[me].ancestor;
        let siblings = self.nodes[other]
            .parent
            .map(|p| &self.nodes[p].children[..])
            .unwrap_or(&[]);
        if siblings.contains(&a) {
            a
        } else {
            default_ancestor
        }
    }
}
impl Tree {
    /// Each advancement's children in `AdvancementTree.addAll` order: the
    /// sorted list, a parent listed after its child inserting it a pass later.
    pub fn children(&self) -> Vec<Vec<usize>> {
        let mut kids = vec![Vec::new(); self.list.len()];
        let mut inserted = vec![false; self.list.len()];
        let mut pending: Vec<usize> = (0..self.list.len()).collect();
        while !pending.is_empty() {
            let before = pending.len();
            pending.retain(|&i| {
                let parent = match &self.list[i].parent {
                    None => None,
                    Some(p) => match self.find_id(p) {
                        Some(p) if inserted[p] => Some(p),
                        _ => return true,
                    },
                };
                if let Some(p) = parent {
                    kids[p].push(i);
                }
                inserted[i] = true;
                false
            });
            if pending.len() == before {
                break;
            }
        }
        kids
    }
    /// `AdvancementVisibilityEvaluator`: done advancements, their
    /// ancestors, and unhidden ones within two levels of a done one.
    pub fn visible(&self, kids: &[Vec<usize>], done: impl Fn(usize) -> bool) -> Vec<bool> {
        #[derive(Clone, Copy, PartialEq)]
        enum Rule {
            Show,
            Hide,
            Same,
        }
        fn walk(
            tree: &Tree,
            kids: &[Vec<usize>],
            done: &dyn Fn(usize) -> bool,
            i: usize,
            stack: &mut Vec<Rule>,
            out: &mut [bool],
        ) -> bool {
            let me = done(i);
            let rule = match &tree.list[i].display {
                None => Rule::Hide,
                Some(_) if me => Rule::Show,
                Some(d) if d.hidden => Rule::Hide,
                Some(_) => Rule::Same,
            };
            let mut any = me;
            stack.push(rule);
            for &c in &kids[i] {
                any |= walk(tree, kids, done, c, stack, out);
            }
            let near = stack
                .iter()
                .rev()
                .take(3)
                .find(|r| **r != Rule::Same)
                .is_some_and(|r| *r == Rule::Show);
            stack.pop();
            out[i] = any || near;
            any
        }
        let mut out = vec![false; self.list.len()];
        for (i, a) in self.list.iter().enumerate() {
            if a.parent.is_none() {
                let mut stack = vec![Rule::Same; 3];
                walk(self, kids, &done, i, &mut stack, &mut out);
            }
        }
        out
    }
    /// `AdvancementTree.repositionNodes`: (column, row) of every displayed
    /// advancement under a displayed root.
    pub fn layout(&self) -> Vec<Option<(i32, f32)>> {
        let kids = self.children();
        let mut out = vec![None; self.list.len()];
        for (i, a) in self.list.iter().enumerate() {
            if a.parent.is_some() || a.display.is_none() {
                continue;
            }
            let mut l = Layout {
                tree: self,
                kids: &kids,
                nodes: Vec::new(),
            };
            let root = l.build(i, None, None, 1, 0);
            l.first_walk(root);
            let y = l.nodes[root].y;
            let min = l.second_walk(root, 0.0, 0, y);
            if min < 0.0 {
                l.third_walk(root, -min);
            }
            for n in &l.nodes {
                out[n.adv] = Some((n.x, n.y));
            }
        }
        out
    }
}
#[cfg(test)]
mod tests;
