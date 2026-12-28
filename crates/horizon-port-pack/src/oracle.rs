//! The NeoForge oracle's facts (`tools/neoforge_oracle.py export`, in
//! `<work>/oracle/facts.json`): every block, item, recipe and tag the pack's
//! mods register, read from the running game, and the vanilla blocks beside
//! them. Carry-over uses them in place of guesses: a block's template is the
//! vanilla block of the same class and states whose shapes and sounds match
//! best, and the declared properties are the mod's own numbers.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Debug, Deserialize)]
pub struct Facts {
    /// The namespaces the oracle exported, those with no block or item included.
    #[serde(default)]
    pub namespaces: BTreeSet<String>,
    pub blocks: BTreeMap<String, Block>,
    pub items: BTreeMap<String, Item>,
    #[serde(default)]
    pub tags: Tags,
    /// The mods' recipes NeoForge loaded: those whose `neoforge:conditions` passed. `None` when
    /// the facts file doesn't say.
    #[serde(default)]
    pub recipes: Option<BTreeMap<String, serde::de::IgnoredAny>>,
    /// The game's items' default components (`items.json`), so item ports leave out what their template has.
    #[serde(skip)]
    pub vanilla_items: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Tags {
    #[serde(default)]
    pub block: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub item: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct Block {
    /// The class and its superclasses, most derived first.
    pub class: Vec<String>,
    pub properties: BTreeMap<String, Vec<String>>,
    pub default: String,
    pub item: String,
    pub explosion_resistance: f32,
    pub friction: f32,
    pub speed_factor: f32,
    pub jump_factor: f32,
    #[serde(default)]
    pub block_set_type: Option<SetType>,
    #[serde(default)]
    pub wood_type: Option<String>,
    /// A `DropExperienceBlock`'s `xpRange`, `[min, max]`; None for any other block, or facts
    /// exported before it was.
    #[serde(default)]
    pub xp_range: Option<[i32; 2]>,
    pub states: BTreeMap<String, State>,
}

#[derive(Debug, Deserialize)]
pub struct SetType {
    pub name: String,
    pub can_open_by_hand: bool,
}

#[derive(Debug, Deserialize)]
pub struct State {
    pub hardness: f32,
    pub emission: u8,
    pub requires_tool: bool,
    pub map_color_id: u8,
    pub sound: Value,
    pub outline: Value,
    pub collision: Value,
    /// `BlockBehaviour.canOcclude` (`noOcclusion` clears it); absent in older facts.
    #[serde(default)]
    pub can_occlude: Option<bool>,
    /// What breaking the state drops, per tool (`hand`, `diamond_pickaxe`,
    /// `shears`, `silk_touch_pickaxe`...): item id → count.
    #[serde(default)]
    pub drops: BTreeMap<String, BTreeMap<String, u32>>,
}

#[derive(Debug, Deserialize)]
pub struct Item {
    pub class: String,
    pub max_stack_size: u8,
    pub rarity: String,
    #[serde(default)]
    pub block: Option<String>,
    #[serde(default)]
    pub food: Option<Value>,
    /// The default data components in 1.21.1's form; empty in facts from before they were exported.
    #[serde(default)]
    pub components: Map<String, Value>,
    #[serde(default)]
    pub attribute_modifiers: Option<Value>,
    #[serde(default)]
    pub enchantment_value: Option<u32>,
    #[serde(default)]
    pub repair_items: Option<Vec<String>>,
    #[serde(default)]
    pub armor: Option<Armor>,
}

#[derive(Debug, Deserialize)]
pub struct Armor {
    /// `head`, `chest`, `legs` or `feet`.
    pub slot: String,
    /// The armour material's id: the 26.3 equipment asset it becomes.
    #[serde(default)]
    pub material: String,
    #[serde(default)]
    pub equip_sound: Option<String>,
    #[serde(default)]
    pub layers: Vec<ArmorLayer>,
}

/// A 1.21.1 armour layer's textures: `<ns>:textures/models/armor/<name>_layer_1.png` and `_layer_2`.
#[derive(Debug, Deserialize)]
pub struct ArmorLayer {
    pub texture: String,
    pub texture_legs: String,
    #[serde(default)]
    pub dyeable: bool,
}

impl Armor {
    /// Whether carry writes the material's equipment asset: in the mod's own namespaces, from layers it can place.
    pub fn asset_carried(&self, owned: &[&str]) -> bool {
        self.material
            .split_once(':')
            .is_some_and(|(ns, _)| owned.contains(&ns))
            && self.equipment().is_some()
    }

    /// The 26.3 equipment asset of the material (`layers` by kind), and the 1.21.1 textures to copy, as (from, to) paths in the mod.
    pub fn equipment(&self) -> Option<(Value, Vec<(String, String)>)> {
        self.material.split_once(':')?;
        let mut copies = Vec::new();
        let mut kinds = Map::new();
        for (kind, legs) in [("humanoid", false), ("humanoid_leggings", true)] {
            let mut list = Vec::new();
            for layer in &self.layers {
                let texture = if legs {
                    &layer.texture_legs
                } else {
                    &layer.texture
                };
                let (ns, path) = texture.split_once(':')?;
                let file = path.strip_prefix("textures/models/armor/")?;
                let name = file.strip_suffix(if legs { "_layer_2.png" } else { "_layer_1.png" })?;
                copies.push((
                    format!("assets/{ns}/{path}"),
                    format!("assets/{ns}/textures/entity/equipment/{kind}/{name}.png"),
                ));
                let mut entry = json!({"texture": format!("{ns}:{name}")});
                if layer.dyeable {
                    entry["dyeable"] = json!({});
                }
                list.push(entry);
            }
            kinds.insert(kind.into(), Value::Array(list));
        }
        Some((json!({"layers": kinds}), copies))
    }
}

/// The vanilla item standing in for an item of a vanilla class, for the behaviour the class gives.
fn item_template(item: &Item) -> &'static str {
    let class = item.class.strip_prefix("net.minecraft.world.item.");
    match (class, item.armor.as_ref().map(|a| a.slot.as_str())) {
        (Some("SwordItem"), _) => "minecraft:iron_sword",
        (Some("PickaxeItem"), _) => "minecraft:iron_pickaxe",
        (Some("AxeItem"), _) => "minecraft:iron_axe",
        (Some("ShovelItem"), _) => "minecraft:iron_shovel",
        (Some("HoeItem"), _) => "minecraft:iron_hoe",
        (Some("ArmorItem"), Some("head")) => "minecraft:iron_helmet",
        (Some("ArmorItem"), Some("chest")) => "minecraft:iron_chestplate",
        (Some("ArmorItem"), Some("legs")) => "minecraft:iron_leggings",
        (Some("ArmorItem"), Some("feet")) => "minecraft:iron_boots",
        _ => "minecraft:stick",
    }
}

/// 1.21.1's `minecraft:food` as 26.3's components: `food` keeps the numbers, `consumable` the eating
/// time and effects (one `apply_effects` per 1.21.1 effect, each with its own chance), `use_remainder`
/// what eating leaves. Effects of a mod's own are left out (said in `differences`): the game would
/// refuse the item for an effect it doesn't know.
fn food_26_3(f: &Value, differences: &mut Vec<String>) -> Map<String, Value> {
    let mut food = json!({"nutrition": f["nutrition"], "saturation": f["saturation"]});
    if f["can_always_eat"].as_bool() == Some(true) {
        food["can_always_eat"] = json!(true);
    }
    let mut consumable = json!({});
    // 1.6 s is both versions' default.
    if let Some(s) = f["eat_seconds"].as_f64().filter(|s| (s - 1.6).abs() > 1e-6) {
        consumable["consume_seconds"] = json!(s);
    }
    let mut effects = Vec::new();
    for e in f["effects"].as_array().into_iter().flatten() {
        let mut effect = e["effect"].clone();
        let id = effect["id"].as_str().unwrap_or("");
        if !id.starts_with("minecraft:") {
            differences.push(format!("eating gives {id}, an effect of its own"));
            continue;
        }
        effect.as_object_mut().map(|o| o.remove("neoforge:cures"));
        let mut entry = json!({"type": "minecraft:apply_effects", "effects": [effect]});
        if let Some(p) = e["probability"].as_f64().filter(|p| *p < 1.0) {
            entry["probability"] = json!(p);
        }
        effects.push(entry);
    }
    if !effects.is_empty() {
        consumable["on_consume_effects"] = Value::Array(effects);
    }
    let mut out = Map::new();
    out.insert("minecraft:food".into(), food);
    out.insert("minecraft:consumable".into(), consumable);
    if let Some(r) = f.get("using_converts_to") {
        out.insert("minecraft:use_remainder".into(), r.clone());
    }
    out
}

/// 1.21.1's `{"modifiers": [...]}` as 26.3's list, with attribute ids' `generic.` and `player.` dropped.
fn modifiers_26_3(v: &Value) -> Value {
    let list = v["modifiers"].as_array().cloned().unwrap_or_default();
    Value::Array(
        list.into_iter()
            .map(|mut m| {
                if let Some(t) = m["type"].as_str() {
                    let t = t.replacen(":generic.", ":", 1).replacen(":player.", ":", 1);
                    m["type"] = json!(t);
                }
                m
            })
            .collect(),
    )
}

const VANILLA_PACKAGE: &str = "net.minecraft.";

/// A state key with its properties sorted, so keys compare across blocks.
/// Which states of a block drop the block itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelfDrop {
    /// Every state: `dropSelf`.
    Always,
    /// Only the states where this property has this value.
    When(String, String),
}

/// A state key's `property=value` pairs.
fn pairs(key: &str) -> BTreeSet<(String, String)> {
    key.split(',')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

pub fn state_key(key: &str) -> String {
    let mut parts: Vec<&str> = key.split(',').filter(|p| !p.is_empty()).collect();
    parts.sort_unstable();
    parts.join(",")
}

impl Block {
    /// The first vanilla class in the chain.
    pub fn vanilla_class(&self) -> &str {
        self.class
            .iter()
            .find(|c| c.starts_with(VANILLA_PACKAGE))
            .map_or("", String::as_str)
    }
    /// The vanilla class a template must have. No vanilla block is a plain `HorizontalDirectionalBlock`
    /// (it is abstract); glazed terracotta adds the least to it, and faces the player when placed.
    /// Nor a plain `BaseRailBlock` (abstract too): the plain rail is the one that adds nothing to
    /// it but curves, and only a rail with its states (curves included) matches it.
    /// Nor a plain `DirectionalBlock` (abstract): it adds nothing to `Block` but the name of its `facing`,
    /// and every vanilla block on it does something of its own, so a plain block is the template.
    fn template_class(&self) -> String {
        let class = self.vanilla_class();
        match class.strip_prefix(VANILLA_PACKAGE) {
            Some(c) if c.ends_with("HorizontalDirectionalBlock") => {
                class.replace("HorizontalDirectionalBlock", "GlazedTerracottaBlock")
            }
            Some(c) if c.ends_with(".DirectionalBlock") => {
                class.replace("DirectionalBlock", "Block")
            }
            Some(c) if c.ends_with(".BaseRailBlock") => class.replace("BaseRailBlock", "RailBlock"),
            _ => class.to_owned(),
        }
    }
    /// Its own class is a mod class: behaviour code the template may not have.
    pub fn custom_class(&self) -> bool {
        self.class
            .first()
            .is_some_and(|c| !c.starts_with(VANILLA_PACKAGE))
    }
    /// Every state drops one `item` (the block's own) with every tool, except
    /// where the state needs a tool and gets none: vanilla's `dropSelf`. Or
    /// only the states where one property has one value do, and the others
    /// drop nothing with any tool: a door's lower half (`createDoorTable`).
    /// Mods often register these tables in code, so their jar has no file.
    pub fn drops_itself(&self, item: &str) -> Option<SelfDrop> {
        let one = BTreeMap::from([(item.to_owned(), 1)]);
        let (mut dropping, mut nothing) = (Vec::new(), Vec::new());
        for (key, state) in &self.states {
            if state.drops.is_empty() {
                continue;
            }
            let mut drops = false;
            let mut short = false;
            for got in state.drops.values() {
                if *got == one {
                    drops = true;
                } else if got.is_empty() {
                    short = true;
                } else {
                    return None;
                }
            }
            match (drops, short) {
                (true, true) if !state.requires_tool => return None,
                (true, _) => dropping.push(pairs(key)),
                (false, _) => nothing.push(pairs(key)),
            }
        }
        let (first, rest) = dropping.split_first()?;
        if nothing.is_empty() {
            return Some(SelfDrop::Always);
        }
        first
            .iter()
            .filter(|pair| rest.iter().all(|s| s.contains(*pair)))
            .find(|pair| nothing.iter().all(|s| !s.contains(*pair)))
            .map(|(p, v)| SelfDrop::When(p.clone(), v.clone()))
    }
    fn default_state(&self) -> Option<&State> {
        self.states
            .get(&self.default)
            .or_else(|| self.states.values().next())
    }
    fn same_states(&self, other: &Block) -> bool {
        self.properties.len() == other.properties.len()
            && self.properties.iter().all(|(k, v)| {
                other.properties.get(k).is_some_and(|w| {
                    v.iter().collect::<BTreeSet<_>>() == w.iter().collect::<BTreeSet<_>>()
                })
            })
    }
    fn by_key(&self) -> BTreeMap<String, &State> {
        self.states.iter().map(|(k, s)| (state_key(k), s)).collect()
    }
    /// Every property `other` has, this block has with the same values; this
    /// block may have more.
    fn has_states_of(&self, other: &Block) -> bool {
        other.properties.iter().all(|(k, w)| {
            self.properties.get(k).is_some_and(|v| {
                v.iter().collect::<BTreeSet<_>>() == w.iter().collect::<BTreeSet<_>>()
            })
        })
    }
    /// The properties `template` lacks, declared as a content block's
    /// `state_properties`, and their values in this block's default state as
    /// its `default_state`, with any shared property whose default differs
    /// from the template's. `None` when a name or value is one the content
    /// format cannot spell.
    fn own_properties(&self, template: &Block) -> Option<(Map<String, Value>, Map<String, Value>)> {
        let spelled = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        };
        let values_of = |key: &str| -> BTreeMap<String, String> {
            key.split(',')
                .filter_map(|p| p.split_once('='))
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect()
        };
        let default = values_of(&self.default);
        let theirs = values_of(&template.default);
        let (mut declared, mut defaults) = (Map::new(), Map::new());
        for (name, values) in &self.properties {
            if template.properties.contains_key(name) {
                // A shared property whose default differs narrows the template's default.
                if let Some(v) = default.get(name).filter(|v| theirs.get(name) != Some(*v)) {
                    defaults.insert(name.clone(), json!(v));
                }
                continue;
            }
            if !spelled(name) || !values.iter().all(|v| spelled(v)) {
                return None;
            }
            let boolean = values.len() == 2
                && values.iter().any(|v| v == "false")
                && values.iter().any(|v| v == "true");
            declared.insert(
                name.clone(),
                if boolean {
                    json!({"type": "boolean"})
                } else {
                    json!({"type": "enum", "values": values})
                },
            );
            defaults.insert(name.clone(), json!(default.get(name)?));
        }
        Some((declared, defaults))
    }
}

/// A state key (`state_key` order) cut to the properties `keep` names.
fn project(key: &str, keep: &BTreeMap<String, Vec<String>>) -> String {
    key.split(',')
        .filter(|p| p.split_once('=').is_some_and(|(k, _)| keep.contains_key(k)))
        .collect::<Vec<_>>()
        .join(",")
}

/// The template carry-over gives a mod block.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub template: String,
    /// `data/<mod>/horizon/block/<name>.json`'s `properties`.
    pub properties: Map<String, Value>,
    /// The block's own state properties, which the template lacks:
    /// `state_properties`, and their default values: `default_state`.
    pub state_properties: Map<String, Value>,
    pub default_state: Map<String, Value>,
    /// The block's own `shapes` and `collision_shapes`, where the template's are others.
    pub shapes: Map<String, Value>,
    /// What the template does not reproduce, for the report.
    pub differences: Vec<String>,
}

/// A content block's table (`shapes`, `collision_shapes`, `state_light`) giving every state of
/// `block` the value `of` reads: only the properties it depends on, the commonest as the default.
fn state_table<'a, T: Copy + PartialEq + Serialize>(
    block: &'a Block,
    of: fn(&'a State) -> T,
) -> Value {
    let states: Vec<(Vec<(&str, &str)>, T)> = block
        .states
        .iter()
        .map(|(key, s)| {
            (
                key.split(',').filter_map(|p| p.split_once('=')).collect(),
                of(s),
            )
        })
        .collect();
    // Each tuple of the properties' values with its value; `None` when one tuple has two.
    let tuples = |names: &[&str]| {
        let mut out: BTreeMap<String, T> = BTreeMap::new();
        for (state, given) in &states {
            let value = |name: &&str| state.iter().find(|(k, _)| k == name).map(|(_, v)| *v);
            let key = names.iter().filter_map(value).collect::<Vec<_>>().join(",");
            if *out.entry(key).or_insert(*given) != *given {
                return None;
            }
        }
        Some(out)
    };
    let mut names: Vec<&str> = block.properties.keys().map(String::as_str).collect();
    for name in names.clone() {
        let fewer: Vec<&str> = names.iter().copied().filter(|n| *n != name).collect();
        if tuples(&fewer).is_some() {
            names = fewer;
        }
    }
    let mut values = tuples(&names).unwrap_or_default();
    let count = |given: T| values.values().filter(|v| **v == given).count();
    let Some(default) = values.values().copied().max_by_key(|v| count(*v)) else {
        return Value::Null;
    };
    values.retain(|_, v| *v != default);
    if values.is_empty() {
        return json!({"default": default});
    }
    json!({"properties": names, "values": values, "default": default})
}

/// Equal JSON, numbers compared as f64 (the oracle writes `6.0` where the game's table has `6`).
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

impl State {
    /// The light the state gives. A content block with more than 15, the game's brightest, is refused.
    fn light(&self) -> u8 {
        self.emission.min(15)
    }
}

impl Facts {
    pub fn read(path: &Path) -> Result<Facts, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The vanilla block that best stands in for `id`: the same vanilla
    /// class and states, then the most states with the same outline and
    /// collision, then the same way of opening, then the same sounds, set type,
    /// wood type and hardness.
    /// `None` when no vanilla block has its class and states.
    pub fn template(&self, id: &str, allowed: &dyn Fn(&str) -> bool) -> Option<Choice> {
        let block = self.blocks.get(id)?;
        let class = block.template_class();
        let own = block.by_key();
        let ours = block.default_state()?;
        let mut best: Option<(i64, &str, &Block)> = None;
        let exact = self.blocks.iter().any(|(name, v)| {
            let name = crate::carry::renamed_id(name);
            name.starts_with("minecraft:")
                && v.vanilla_class() == class
                && !v.custom_class()
                && block.same_states(v)
                && allowed(name)
        });
        for (name, v) in &self.blocks {
            // The oracle runs 1.21.1; the template is the block under its 26.3 id.
            let name = crate::carry::renamed_id(name);
            if !name.starts_with("minecraft:")
                || v.vanilla_class() != class
                || v.custom_class()
                || !(block.same_states(v) || !exact && block.has_states_of(v))
                || !allowed(name)
            {
                continue;
            }
            let theirs = v.by_key();
            // Without a block of its exact states, the one sharing the most of
            // them; its own others are declared on top (`state_properties`).
            let shared = v.properties.len() as i64 * 100_000;
            let shapes = own
                .iter()
                .filter(|(k, s)| {
                    theirs
                        .get(&project(k, &v.properties))
                        .is_some_and(|t| t.outline == s.outline && t.collision == s.collision)
                })
                .count() as i64;
            let Some(td) = v.default_state() else {
                continue;
            };
            let same_set = match (&block.block_set_type, &v.block_set_type) {
                (Some(a), Some(b)) => {
                    (a.name == b.name) as i64 * 2
                        // Worth more than the same sound (100): it is what the block does.
                        + (a.can_open_by_hand == b.can_open_by_hand) as i64 * 20
                }
                _ => 0,
            };
            // A template's experience comes with it (`BreakExperience`): the same range, or, with
            // the block's own unknown, none at all, rather than an ore's it may not drop.
            let xp = match block.xp_range {
                Some(range) => v.xp_range == Some(range),
                None => v.xp_range.is_none_or(|[_, max]| max == 0),
            };
            let score = shared
                + shapes * 1000
                + xp as i64 * 500
                + (td.sound == ours.sound) as i64 * 100
                + same_set * 10
                + (block.wood_type.is_some() && block.wood_type == v.wood_type) as i64 * 20
                + (td.hardness == ours.hardness) as i64 * 5
                + (td.requires_tool == ours.requires_tool) as i64 * 3
                + (td.map_color_id == ours.map_color_id) as i64;
            if best.is_none_or(|(s, n, _)| score > s || (score == s && name < n)) {
                best = Some((score, name, v));
            }
        }
        let (_, template, t) = best?;
        let (state_properties, default_state) = if exact {
            Default::default()
        } else {
            block.own_properties(t)?
        };
        let mut choice = self.choice(block, template, t, allowed);
        if class != block.vanilla_class() {
            // Glazed terracotta can't be pulled by a piston; a plain horizontal block can.
            let reaction = json!("PUSH_PULL");
            choice.properties.insert("push_reaction".into(), reaction);
        }
        Some(Choice {
            state_properties,
            default_state,
            ..choice
        })
    }

    fn choice(
        &self,
        block: &Block,
        template: &str,
        t: &Block,
        allowed: &dyn Fn(&str) -> bool,
    ) -> Choice {
        let (ours, theirs) = (block.default_state(), t.default_state());
        let mut properties = Map::new();
        let mut differences = Vec::new();
        if let Some(s) = ours {
            properties.insert("hardness".into(), json!(s.hardness));
            properties.insert(
                "explosion_resistance".into(),
                json!(block.explosion_resistance),
            );
            properties.insert("light".into(), json!(s.light()));
            properties.insert("requires_tool".into(), json!(s.requires_tool));
            properties.insert("friction".into(), json!(block.friction));
            // 26.3's MapColor ids end at 61; the game refuses the whole mod for one past them.
            if s.map_color_id <= 61 {
                properties.insert("map_color".into(), json!(s.map_color_id));
            } else {
                differences.push(format!("map colour {} (not vanilla's)", s.map_color_id));
            }
            // `noOcclusion` (a block its block entity draws): neighbours' faces stay drawn.
            if s.can_occlude == Some(false) && theirs.is_none_or(|t| t.can_occlude != Some(false)) {
                properties.insert("occludes".into(), json!(false));
            }
            if theirs.is_none_or(|t| t.sound != s.sound) {
                match self.sound_block(&s.sound, allowed) {
                    Some(b) => {
                        properties.insert("sounds".into(), json!(b));
                    }
                    None => differences.push("sounds: no vanilla block has them".into()),
                }
            }
        }
        if block.xp_range.is_none()
            && block
                .class
                .iter()
                .any(|c| c.ends_with(".DropExperienceBlock"))
        {
            differences.push(
                "experience unknown (facts exported before xp_range: re-export the oracle)".into(),
            );
        } else if let Some([min, max]) = block.xp_range
            && t.xp_range != block.xp_range
        {
            let [a, b] = t.xp_range.unwrap_or([0, 0]);
            differences.push(format!("experience {min}-{max} (template {a}-{b})"));
        }
        if (block.speed_factor, block.jump_factor) != (t.speed_factor, t.jump_factor) {
            differences.push(format!(
                "speed and jump factors {} {} (template {} {})",
                block.speed_factor, block.jump_factor, t.speed_factor, t.jump_factor
            ));
        }
        let theirs = t.by_key();
        let (mut outlines, mut collisions) = (false, false);
        let mut varying = BTreeSet::new();
        let first = ours.map(|s| (s.hardness, s.requires_tool, s.map_color_id));
        for (k, s) in block.by_key() {
            let Some(v) = theirs.get(&project(&k, &t.properties)) else {
                continue;
            };
            outlines |= v.outline != s.outline;
            collisions |= v.collision != s.collision;
            if Some((s.hardness, s.requires_tool, s.map_color_id)) != first {
                varying.insert("per-state hardness or map colour");
            }
        }
        let mut shapes = Map::new();
        if outlines {
            shapes.insert("shapes".into(), state_table(block, |s| &s.outline));
            // A declared outline is the collision too, unless that is declared.
            collisions = block.states.values().any(|s| s.collision != s.outline);
        }
        if collisions {
            let table = state_table(block, |s| &s.collision);
            shapes.insert("collision_shapes".into(), table);
        }
        // `light` is one number for the whole block: a lamp's default state would leave it dark.
        if block
            .states
            .values()
            .any(|s| ours.is_some_and(|o| o.light() != s.light()))
        {
            shapes.insert("state_light".into(), state_table(block, State::light));
        }
        differences.extend(varying.into_iter().map(str::to_owned));
        if block.custom_class() {
            differences.push(format!(
                "class {} (behaviour beyond {})",
                block.class[0],
                block.vanilla_class()
            ));
        }
        Choice {
            template: template.to_owned(),
            properties,
            state_properties: Map::new(),
            default_state: Map::new(),
            shapes,
            differences,
        }
    }

    /// A vanilla block whose default state has these sounds. Only a block with an item counts:
    /// air and the other technical blocks keep `BlockBehaviour`'s default stone sound, and a
    /// declaration naming `minecraft:air` for its sounds is no block a player would know.
    fn sound_block(&self, sound: &Value, allowed: &dyn Fn(&str) -> bool) -> Option<&str> {
        self.blocks
            .iter()
            .filter(|(n, b)| n.starts_with("minecraft:") && b.item != "minecraft:air" && allowed(n))
            .find(|(_, b)| b.default_state().is_some_and(|s| &s.sound == sound))
            .map(|(n, _)| n.as_str())
    }

    /// An item declaration for a mod item that is not a declared block's:
    /// the vanilla item of its class with its stack size, rarity and numbers,
    /// and what it does not reproduce.
    pub fn item(&self, id: &str, owned: &[&str]) -> Result<(Value, Vec<String>), String> {
        let item = self.items.get(id).ok_or("not in the oracle")?;
        let mut differences = Vec::new();
        if !item.class.starts_with(VANILLA_PACKAGE) {
            differences.push(format!("class {} (behaviour beyond Item)", item.class));
        }
        let template = item_template(item);
        let mut decl = json!({"template": template});
        // A block item whose block has another name (seeds): its `BlockItem.getBlock`.
        if let Some(block) = &item.block {
            decl["block"] = json!(block);
        }
        if item.max_stack_size != 64 {
            decl["max_stack_size"] = json!(item.max_stack_size);
        }
        match item.rarity.as_str() {
            "common" => {}
            "uncommon" | "rare" | "epic" => decl["rarity"] = json!(item.rarity),
            // NeoForge lets mods add rarities; the game refuses the whole mod for one.
            other => differences.push(format!("rarity {other} (not vanilla's)")),
        }
        if let Some(armor) = item.armor.as_ref().filter(|a| !a.material.is_empty())
            && !self.armor_asset_exists(armor, owned)
        {
            differences.push(format!(
                "armour material {} has no equipment asset: it draws the template's",
                armor.material
            ));
        }
        let mut components = self.item_components(item, template, owned);
        if let Some(food) = item.components.get("minecraft:food").or(item.food.as_ref()) {
            components.extend(food_26_3(food, &mut differences));
        }
        if !components.is_empty() {
            decl["components"] = Value::Object(components);
        }
        Ok((decl, differences))
    }

    /// The item's numbers as a 26.3 component patch over `template`'s, leaving out what already matches.
    fn armor_asset_exists(&self, armor: &Armor, owned: &[&str]) -> bool {
        armor.asset_carried(owned)
            || self.vanilla_items.values().any(|i| {
                i["minecraft:equippable"]["asset_id"].as_str() == Some(armor.material.as_str())
            })
    }

    fn item_components(&self, item: &Item, template: &str, owned: &[&str]) -> Map<String, Value> {
        if item.components.is_empty() {
            return Map::new();
        }
        let base = self.vanilla_items.get(template);
        let mut want = Map::new();
        want.insert(
            "minecraft:max_damage".into(),
            item.components
                .get("minecraft:max_damage")
                .cloned()
                .unwrap_or(Value::Null),
        );
        if let Some(m) = &item.attribute_modifiers {
            want.insert("minecraft:attribute_modifiers".into(), modifiers_26_3(m));
        }
        // The mod's rules as they are; what 1.21.1 kept in the class (can_destroy_blocks_in_creative) stays the template's.
        let tool = item.components.get("minecraft:tool").map(|t| {
            let mut tool = base
                .and_then(|b| b.get("minecraft:tool"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            for key in ["rules", "default_mining_speed", "damage_per_block"] {
                match t.get(key) {
                    Some(v) => tool[key] = v.clone(),
                    None => _ = tool.as_object_mut().map(|o| o.remove(key)),
                }
            }
            tool
        });
        want.insert("minecraft:tool".into(), tool.unwrap_or(Value::Null));
        if let Some(value) = item.enchantment_value {
            let enchantable = (value > 0).then(|| json!({"value": value}));
            want.insert(
                "minecraft:enchantable".into(),
                enchantable.unwrap_or(Value::Null),
            );
        }
        if let Some(repair) = &item.repair_items {
            let items = match repair.as_slice() {
                [] => Value::Null,
                [one] => json!({"items": one}),
                many => json!({"items": many}),
            };
            want.insert("minecraft:repairable".into(), items);
        }
        if let Some(armor) = item.armor.as_ref().filter(|a| !a.material.is_empty()) {
            let mut equippable = base.and_then(|b| b.get("minecraft:equippable")).cloned();
            if self.armor_asset_exists(armor, owned) {
                equippable.get_or_insert_with(|| json!({"slot": armor.slot}))["asset_id"] =
                    json!(armor.material);
            }
            if let Some(mut equippable) = equippable {
                if let Some(sound) = &armor.equip_sound {
                    equippable["equip_sound"] = json!(sound);
                }
                want.insert("minecraft:equippable".into(), equippable);
            }
        }
        let mut patch = Map::new();
        for (key, value) in want {
            let had = base.and_then(|b| b.get(&key));
            match (value, had) {
                (Value::Null, None) => {}
                (Value::Null, Some(_)) => _ = patch.insert(format!("!{key}"), json!({})),
                (v, Some(h)) if same(&v, h) => {}
                (v, _) => _ = patch.insert(key, v),
            }
        }
        patch
    }

    /// A tag's members the content mod may name: vanilla's and its own.
    pub fn tag_members(&self, kind: &str, tag: &str, own: &str) -> Option<Vec<String>> {
        let map = if kind == "block" {
            &self.tags.block
        } else {
            &self.tags.item
        };
        let members = map.get(tag)?;
        Some(
            members
                .iter()
                .filter(|m| {
                    m.split_once(':')
                        .is_some_and(|(ns, _)| ns == "minecraft" || ns == own)
                })
                .cloned()
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(hardness: f32, sound: &str, outline: Value) -> Value {
        json!({"hardness": hardness, "emission": 0, "requires_tool": false, "map_color_id": 13,
            "sound": {"break": sound}, "outline": outline, "collision": outline})
    }
    fn block(class: &[&str], props: Value, states: Value) -> Value {
        let default = states
            .as_object()
            .unwrap()
            .keys()
            .next()
            .unwrap()
            .to_owned();
        json!({"class": class, "properties": props, "default": default, "item": "x",
            "explosion_resistance": 3.0, "friction": 0.6, "speed_factor": 1.0,
            "jump_factor": 1.0, "states": states})
    }

    #[test]
    fn templates_follow_class_shapes_and_sounds() {
        let cube = json!([[0, 0, 0, 1, 1, 1]]);
        let low = json!([[0, 0, 0, 1, 0.9375, 1]]);
        let block_class = ["net.minecraft.world.level.block.Block"];
        let path = ["net.minecraft.world.level.block.DirtPathBlock"];
        let facts: Facts = serde_json::from_value(json!({
            "blocks": {
                "minecraft:stone": block(&block_class, json!({}), json!({"": state(1.5, "stone", cube.clone())})),
                "minecraft:oak_planks": block(&block_class, json!({}), json!({"": state(2.0, "wood", cube.clone())})),
                "minecraft:dirt_path": block(&path, json!({}), json!({"": state(0.65, "grass", low.clone())})),
                "m:wood_tile": block(&["m.Tile", block_class[0]], json!({}), json!({"": state(2.5, "wood", cube.clone())})),
                "m:path": block(&["m.Path", block_class[0]], json!({}), json!({"": state(1.0, "stone", low.clone())})),
                "m:gadget": block(&["m.Gadget", block_class[0]], json!({"mode": ["a", "b"]}),
                    json!({"mode=a": state(1.0, "stone", cube.clone()), "mode=b": state(1.0, "stone", cube)})),
            },
            "items": {}
        }))
        .unwrap();
        let any = |_: &str| true;
        let tile = facts.template("m:wood_tile", &any).unwrap();
        assert_eq!(tile.template, "minecraft:oak_planks");
        assert_eq!(tile.properties["hardness"], json!(2.5));
        assert!(!tile.properties.contains_key("sounds"));
        assert_eq!(
            tile.differences,
            ["class m.Tile (behaviour beyond net.minecraft.world.level.block.Block)"]
        );
        // A plain Block is never templated on a DirtPathBlock: it keeps its own shape on a cube.
        let path = facts.template("m:path", &any).unwrap();
        assert_eq!(path.template, "minecraft:stone");
        assert_eq!(
            Value::Object(path.shapes),
            json!({"shapes": {"default": low}})
        );
        // No vanilla Block has `mode`: the plain Block it best matches, with `mode` declared.
        let gadget = facts.template("m:gadget", &any).unwrap();
        assert_eq!(gadget.template, "minecraft:stone");
        assert_eq!(
            Value::Object(gadget.state_properties),
            json!({"mode": {"type": "enum", "values": ["a", "b"]}})
        );
        assert_eq!(Value::Object(gadget.default_state), json!({"mode": "a"}));
        let tile = facts
            .template("m:wood_tile", &|n: &str| n != "minecraft:oak_planks")
            .unwrap();
        assert_eq!(tile.template, "minecraft:stone");
        assert_eq!(tile.differences[0], "sounds: no vanilla block has them");
    }

    /// A metal door that opens by hand sounds like the iron one, which does not: what a hand can do
    /// comes before the sound, and the sound is then said to differ. A wooden one, which needs no
    /// pickaxe, is further off than copper.
    #[test]
    fn a_door_that_opens_by_hand_is_no_iron_door() {
        let class = ["net.minecraft.world.level.block.DoorBlock"];
        let door = |sound: &str, set: &str, by_hand: bool| {
            let shape = json!([[0, 0, 0, 1, 1, 0.1875]]);
            let mut b = block(&class, json!({}), json!({"": state(5.0, sound, shape)}));
            b["block_set_type"] = json!({"name": set, "can_open_by_hand": by_hand});
            b["states"][""]["requires_tool"] = json!(sound != "wood");
            b
        };
        let facts: Facts = serde_json::from_value(json!({
            "blocks": {
                "minecraft:iron_door": door("metal", "iron", false),
                "minecraft:acacia_door": door("wood", "acacia", true),
                "minecraft:copper_door": door("copper", "copper", true),
                "m:door": door("metal", "metal", true),
                "m:locked_door": door("metal", "gold", false),
            },
            "items": {}
        }))
        .unwrap();
        let template = |id: &str| facts.template(id, &|_: &str| true).unwrap().template;
        assert_eq!(template("m:door"), "minecraft:copper_door");
        assert_eq!(template("m:locked_door"), "minecraft:iron_door");
    }

    /// The oracle runs 1.21.1, whose chain 26.3 renamed: a chain-like block
    /// still gets the chain as its template, under the id the game knows.
    #[test]
    fn templates_take_the_26_3_id_of_a_renamed_block() {
        let rod = json!([[0.4, 0, 0.4, 0.6, 1, 0.6]]);
        let chain_class = ["net.minecraft.world.level.block.ChainBlock"];
        let props = json!({"axis": ["x", "y", "z"]});
        let states = json!({"axis=x": state(5.0, "chain", rod.clone()),
            "axis=y": state(5.0, "chain", rod.clone()), "axis=z": state(5.0, "chain", rod)});
        let facts: Facts = serde_json::from_value(json!({
            "blocks": {
                "minecraft:chain": block(&chain_class, props.clone(), states.clone()),
                "m:track": block(&chain_class, props, states),
            },
            "items": {}
        }))
        .unwrap();
        let game_has = |b: &str| b != "minecraft:chain";
        let track = facts.template("m:track", &game_has).unwrap();
        assert_eq!(track.template, "minecraft:iron_chain");
    }

    #[test]
    fn drops_itself_is_vanillas_drop_self() {
        let cube = json!([[0, 0, 0, 1, 1, 1]]);
        let with = |requires_tool: bool, drops: Value| {
            let mut s = state(1.5, "stone", cube.clone());
            s["requires_tool"] = json!(requires_tool);
            s["drops"] = drops;
            let b: Block = serde_json::from_value(block(&[], json!({}), json!({"": s}))).unwrap();
            b.drops_itself("m:tile")
        };
        let me = json!({"m:tile": 1});
        let always = Some(SelfDrop::Always);
        assert_eq!(with(false, json!({"hand": me, "shears": me})), always);
        // A state that needs a tool drops nothing by hand, as dropSelf does.
        assert_eq!(
            with(true, json!({"hand": {}, "diamond_pickaxe": me})),
            always
        );
        assert_eq!(
            with(false, json!({"hand": {}, "diamond_pickaxe": me})),
            None
        );
        // Two of itself (a double slab), or something else, is not dropSelf.
        assert_eq!(with(false, json!({"hand": {"m:tile": 2}})), None);
        assert_eq!(with(false, json!({"hand": {"m:other": 1}})), None);
        assert_eq!(with(false, json!({})), None);
    }

    #[test]
    fn a_door_drops_from_its_lower_half() {
        let cube = json!([[0, 0, 0, 1, 1, 1]]);
        let me = json!({"hand": {"m:door": 1}, "shears": {"m:door": 1}});
        let none = json!({"hand": {}, "shears": {}});
        let door = |upper: &Value| {
            let mut states = serde_json::Map::new();
            for (key, drops) in [
                ("half=lower,open=false", &me),
                ("half=lower,open=true", &me),
                ("half=upper,open=false", upper),
                ("half=upper,open=true", upper),
            ] {
                let mut s = state(3.0, "wood", cube.clone());
                s["drops"] = drops.clone();
                states.insert(key.to_owned(), s);
            }
            let props = json!({"half": ["upper", "lower"], "open": ["true", "false"]});
            let b: Block =
                serde_json::from_value(block(&[], props, Value::Object(states))).unwrap();
            b.drops_itself("m:door")
        };
        assert_eq!(
            door(&none),
            Some(SelfDrop::When("half".to_owned(), "lower".to_owned()))
        );
        assert_eq!(door(&me), Some(SelfDrop::Always));
        // Something else from the upper half: not a door table.
        assert_eq!(door(&json!({"hand": {"m:other": 1}})), None);
    }

    /// `noOcclusion` on a full-cube block (a cannon its block entity draws): the oracle's
    /// `can_occlude: false` carries, so the neighbours' faces behind it are drawn.
    #[test]
    fn a_block_that_cannot_occlude_hides_no_neighbour_faces() {
        let cube = json!([[0, 0, 0, 1, 1, 1]]);
        let plain = ["net.minecraft.world.level.block.Block"];
        let mut open = state(5.0, "anvil", cube.clone());
        open["can_occlude"] = json!(false);
        let mut solid = state(5.0, "metal", cube.clone());
        solid["can_occlude"] = json!(true);
        let facts: Facts = serde_json::from_value(json!({
            "blocks": {
                "minecraft:iron_block": block(&plain, json!({}), json!({"": solid.clone()})),
                "m:cannon": block(&["m.Cannon", plain[0]], json!({}), json!({"": open})),
                "m:plate": block(&["m.Plate", plain[0]], json!({}), json!({"": solid})),
            },
            "items": {}
        }))
        .unwrap();
        let cannon = facts.template("m:cannon", &|_| true).unwrap();
        assert_eq!(cannon.template, "minecraft:iron_block");
        assert_eq!(cannon.properties.get("occludes"), Some(&json!(false)));
        let plate = facts.template("m:plate", &|_| true).unwrap();
        assert_eq!(plate.properties.get("occludes"), None);
    }

    /// A rarity or map colour a mod adds past vanilla's would make the game refuse the whole mod:
    /// the template's stands in, and the report says so.
    #[test]
    fn values_past_vanillas_keep_the_templates() {
        let cube = json!([[0, 0, 0, 1, 1, 1]]);
        let plain = ["net.minecraft.world.level.block.Block"];
        let mut gas = state(0.0, "stone", cube.clone());
        gas["map_color_id"] = json!(63);
        let facts: Facts = serde_json::from_value(json!({
            "blocks": {
                "minecraft:stone": block(&plain, json!({}), json!({"": state(1.5, "stone", cube)})),
                "m:gas": block(&["m.Gas", plain[0]], json!({}), json!({"": gas})),
            },
            "items": {"m:relic": {"class": "net.minecraft.world.item.Item", "max_stack_size": 1,
                "rarity": "m:masterwork"}}
        }))
        .unwrap();
        let gas = facts.template("m:gas", &|_| true).unwrap();
        assert!(!gas.properties.contains_key("map_color"));
        assert!(
            gas.differences.iter().any(|d| d.contains("map colour 63")),
            "{:?}",
            gas.differences
        );
        let (relic, differences) = facts.item("m:relic", &[]).unwrap();
        assert_eq!(relic.get("rarity"), None);
        assert!(
            differences.iter().any(|d| d.contains("m:masterwork")),
            "{differences:?}"
        );
    }

    /// 1.21.1's `minecraft:food` held what 26.3 splits into `food`, `consumable` and `use_remainder`
    /// (as 26.3's golden apple and mushroom stew have them).
    #[test]
    fn food_becomes_26_3s_food_and_consumable() {
        let food = |f: Value| {
            json!({"class": "net.minecraft.world.item.Item", "max_stack_size": 16,
            "rarity": "common", "food": {"nutrition": f["nutrition"], "saturation": f["saturation"]},
            "components": {"minecraft:food": f}})
        };
        let facts: Facts = serde_json::from_value(json!({"blocks": {}, "items": {
            "m:bread": food(json!({"nutrition": 2, "saturation": 1.6})),
            "m:stew": food(json!({"nutrition": 6, "saturation": 7.2, "can_always_eat": true, "eat_seconds": 0.8,
                "using_converts_to": {"id": "minecraft:bowl", "count": 1},
                "effects": [
                    {"effect": {"id": "minecraft:hunger", "duration": 600, "show_icon": true,
                        "neoforge:cures": ["milk"]}, "probability": 0.3},
                    {"effect": {"id": "minecraft:regeneration", "amplifier": 1, "duration": 100}, "probability": 1.0},
                    {"effect": {"id": "m:cozy", "duration": 100}, "probability": 1.0}]})),
        }}))
        .unwrap();
        let (bread, _) = facts.item("m:bread", &[]).unwrap();
        assert_eq!(
            bread["components"]["minecraft:food"],
            json!({"nutrition": 2, "saturation": 1.6})
        );
        assert_eq!(bread["components"]["minecraft:consumable"], json!({}));
        assert_eq!(bread["components"].get("minecraft:use_remainder"), None);
        let (stew, differences) = facts.item("m:stew", &[]).unwrap();
        let c = &stew["components"];
        assert_eq!(
            c["minecraft:food"],
            json!({"nutrition": 6, "saturation": 7.2, "can_always_eat": true})
        );
        assert_eq!(
            c["minecraft:consumable"],
            json!({"consume_seconds": 0.8, "on_consume_effects": [
                {"type": "minecraft:apply_effects", "probability": 0.3,
                    "effects": [{"id": "minecraft:hunger", "duration": 600, "show_icon": true}]},
                {"type": "minecraft:apply_effects",
                    "effects": [{"id": "minecraft:regeneration", "amplifier": 1, "duration": 100}]}]})
        );
        assert_eq!(
            c["minecraft:use_remainder"],
            json!({"id": "minecraft:bowl", "count": 1})
        );
        assert!(
            differences.iter().any(|d| d.contains("m:cozy")),
            "{differences:?}"
        );
    }

    #[test]
    fn items_of_vanilla_classes_take_their_template_and_numbers() {
        let mut facts: Facts = serde_json::from_value(json!({
            "blocks": {},
            "items": {
                "m:sword": {"class": "net.minecraft.world.item.SwordItem", "max_stack_size": 1, "rarity": "common",
                    "components": {"minecraft:max_damage": 905, "minecraft:tool": {"rules": [
                        {"blocks": "minecraft:cobweb", "speed": 15.0, "correct_for_drops": true}], "damage_per_block": 2}},
                    "attribute_modifiers": {"modifiers": [{"type": "minecraft:generic.attack_damage",
                        "id": "minecraft:base_attack_damage", "amount": 5.5, "operation": "add_value", "slot": "mainhand"}]},
                    "enchantment_value": 14, "repair_items": ["minecraft:emerald"]},
                "m:boots": {"class": "net.minecraft.world.item.ArmorItem", "max_stack_size": 1, "rarity": "common",
                    "components": {"minecraft:max_damage": 1}, "enchantment_value": 0, "repair_items": [],
                    "armor": {"slot": "feet"}},
                "m:gem": {"class": "net.minecraft.world.item.Item", "max_stack_size": 64, "rarity": "common"},
            }
        }))
        .unwrap();
        facts.vanilla_items = serde_json::from_value(json!({
            "minecraft:iron_sword": {"minecraft:max_damage": 250, "minecraft:enchantable": {"value": 14},
                "minecraft:repairable": {"items": "#minecraft:iron_tool_materials"},
                "minecraft:tool": {"can_destroy_blocks_in_creative": false, "damage_per_block": 2,
                    "rules": [{"blocks": "#minecraft:sword_efficient", "speed": 1.5}]}},
            "minecraft:iron_boots": {"minecraft:max_damage": 195, "minecraft:enchantable": {"value": 9},
                "minecraft:repairable": {"items": "#minecraft:repairs_iron_armor"}},
        }))
        .unwrap();
        let (sword, _) = facts.item("m:sword", &["m"]).unwrap();
        assert_eq!(sword["template"], "minecraft:iron_sword");
        let c = &sword["components"];
        assert_eq!(c["minecraft:max_damage"], 905);
        assert_eq!(
            c["minecraft:attribute_modifiers"][0]["type"],
            "minecraft:attack_damage"
        );
        assert_eq!(
            c["minecraft:repairable"],
            json!({"items": "minecraft:emerald"})
        );
        // The mod's rules replace the template's; the creative flag the class gave stays.
        assert_eq!(
            c["minecraft:tool"],
            json!({"can_destroy_blocks_in_creative": false, "damage_per_block": 2,
                "rules": [{"blocks": "minecraft:cobweb", "speed": 15.0, "correct_for_drops": true}]})
        );
        // Equal to the template's: left out.
        assert!(c.get("minecraft:enchantable").is_none());
        let (boots, _) = facts.item("m:boots", &["m"]).unwrap();
        assert_eq!(boots["template"], "minecraft:iron_boots");
        assert_eq!(boots["components"]["!minecraft:enchantable"], json!({}));
        assert_eq!(boots["components"]["!minecraft:repairable"], json!({}));
        // Facts without components (exported before they were) keep the plain template.
        let (gem, _) = facts.item("m:gem", &["m"]).unwrap();
        assert_eq!(gem, json!({"template": "minecraft:stick"}));
    }

    #[test]
    fn armour_materials_become_equipment_assets() {
        let armor: Armor = serde_json::from_value(json!({"slot": "legs", "material": "m:ruby",
            "equip_sound": "minecraft:item.armor.equip_diamond", "layers": [
                {"texture": "m:textures/models/armor/ruby_layer_1.png",
                 "texture_legs": "m:textures/models/armor/ruby_layer_2.png", "dyeable": false},
                {"texture": "m:textures/models/armor/ruby_overlay_layer_1.png",
                 "texture_legs": "m:textures/models/armor/ruby_overlay_layer_2.png", "dyeable": true}]}))
        .unwrap();
        let (asset, copies) = armor.equipment().unwrap();
        assert_eq!(
            asset["layers"]["humanoid_leggings"],
            json!([{"texture": "m:ruby"}, {"texture": "m:ruby_overlay", "dyeable": {}}])
        );
        assert_eq!(
            copies[2],
            (
                "assets/m/textures/models/armor/ruby_layer_2.png".to_owned(),
                "assets/m/textures/entity/equipment/humanoid_leggings/ruby.png".to_owned()
            )
        );
        let mut facts: Facts =
            serde_json::from_value(json!({"blocks": {}, "items": {"m:ruby_leggings": {
            "class": "net.minecraft.world.item.ArmorItem", "max_stack_size": 1, "rarity": "common",
            "components": {"minecraft:max_damage": 300}, "armor": armor_json()}}}))
            .unwrap();
        facts.vanilla_items = serde_json::from_value(json!({"minecraft:iron_leggings": {
            "minecraft:equippable": {"asset_id": "minecraft:iron", "equip_sound": "minecraft:item.armor.equip_iron", "slot": "legs"}}}))
        .unwrap();
        let (decl, _) = facts.item("m:ruby_leggings", &["m"]).unwrap();
        assert_eq!(
            decl["components"]["minecraft:equippable"],
            json!({"asset_id": "m:ruby", "equip_sound": "minecraft:item.armor.equip_diamond", "slot": "legs"})
        );
        // Layers outside models/armor/ have no 26.3 place to go.
        let odd: Armor =
            serde_json::from_value(json!({"slot": "head", "material": "m:odd", "layers": [
            {"texture": "m:textures/odd.png", "texture_legs": "m:textures/odd.png"}]}))
            .unwrap();
        assert!(odd.equipment().is_none());
    }

    #[test]
    fn armour_only_names_an_equipment_asset_that_exists() {
        let leggings = |material: &str, layers: Value| {
            json!({"class": "net.minecraft.world.item.ArmorItem", "max_stack_size": 1, "rarity": "common",
                "components": {"minecraft:max_damage": 300},
                "armor": {"slot": "legs", "material": material,
                    "equip_sound": "minecraft:item.armor.equip_diamond", "layers": layers}})
        };
        let odd = json!([{"texture": "m:textures/odd.png", "texture_legs": "m:textures/odd.png"}]);
        let mut facts: Facts = serde_json::from_value(json!({"blocks": {}, "items": {
            "m:ruby": leggings("m:ruby", json!([])),
            "m:odd": leggings("m:odd", odd),
            "m:other": leggings("other:steel", json!([])),
            "m:unknown": leggings("minecraft:steel", json!([])),
            "m:diamond": leggings("minecraft:diamond", json!([]))}}))
        .unwrap();
        facts.vanilla_items = serde_json::from_value(json!({
            "minecraft:iron_leggings": {"minecraft:equippable": {"asset_id": "minecraft:iron", "slot": "legs"}},
            "minecraft:diamond_leggings": {"minecraft:equippable": {"asset_id": "minecraft:diamond", "slot": "legs"}}}))
        .unwrap();
        let asset = |id: &str| {
            let (decl, differences) = facts.item(id, &["m"]).unwrap();
            let asset = decl["components"]["minecraft:equippable"]["asset_id"].clone();
            (asset, !differences.is_empty())
        };
        assert_eq!(asset("m:ruby"), (json!("m:ruby"), false));
        assert_eq!(asset("m:diamond"), (json!("minecraft:diamond"), false));
        for id in ["m:odd", "m:other", "m:unknown"] {
            assert_eq!(asset(id), (json!("minecraft:iron"), true), "{id}");
        }
        // Without the game's tables the template's own component stays whole.
        facts.vanilla_items.clear();
        let (decl, _) = facts.item("m:odd", &["m"]).unwrap();
        assert!(decl["components"].get("minecraft:equippable").is_none());
    }

    fn armor_json() -> Value {
        json!({"slot": "legs", "material": "m:ruby", "equip_sound": "minecraft:item.armor.equip_diamond"})
    }

    /// Shapes are declared per state by the properties they depend on, and the collision only where
    /// it isn't the outline (a declared outline is both).
    #[test]
    fn shapes_the_template_lacks_are_declared_per_state() {
        let class = "net.minecraft.world.level.block.Block";
        let cube = json!([[0, 0, 0, 1, 1, 1]]);
        let (low, high) = (json!([[0, 0, 0, 1, 0.5, 1]]), json!([[0, 0.5, 0, 1, 1, 1]]));
        let s = |shape: &Value| state(2.0, "wood", shape.clone());
        let soft = |outline: &Value| {
            let mut state = s(outline);
            state["collision"] = json!([]);
            state
        };
        let props = json!({"half": ["top", "bottom"], "lit": ["true", "false"]});
        let facts: Facts = serde_json::from_value(json!({
            "blocks": {
                "minecraft:oak_planks": block(&[class], json!({}), json!({"": s(&cube)})),
                "m:roof": block(&["m.Roof", class], props, json!({
                    "half=bottom,lit=false": s(&low), "half=bottom,lit=true": s(&low),
                    "half=top,lit=false": s(&high), "half=top,lit=true": s(&low)})),
                "m:slab": block(&["m.Slab", class], json!({"half": ["top", "bottom"], "lit": ["true", "false"]}), json!({
                    "half=bottom,lit=false": s(&low), "half=bottom,lit=true": s(&low),
                    "half=top,lit=false": s(&high), "half=top,lit=true": s(&high)})),
                "m:curtain": block(&["m.Curtain", class], json!({}), json!({"": soft(&low)})),
                "m:ghost": block(&["m.Ghost", class], json!({}), json!({"": soft(&cube)})),
                "m:cube": block(&["m.Cube", class], json!({}), json!({"": s(&cube)})),
            },
            "items": {}
        }))
        .unwrap();
        let shapes = |id: &str| Value::Object(facts.template(id, &|_| true).unwrap().shapes);
        assert_eq!(
            shapes("m:roof"),
            json!({"shapes": {"properties": ["half", "lit"], "values": {"top,false": high}, "default": low}})
        );
        let slab = shapes("m:slab");
        assert_eq!(slab["shapes"]["properties"], json!(["half"]));
        assert!(slab.get("collision_shapes").is_none());
        let (values, default) = (&slab["shapes"]["values"], &slab["shapes"]["default"]);
        for (half, boxes) in [("top", &high), ("bottom", &low)] {
            assert_eq!(values.get(half).unwrap_or(default), boxes);
        }
        assert_eq!(
            shapes("m:curtain"),
            json!({"shapes": {"default": low}, "collision_shapes": {"default": []}})
        );
        assert_eq!(
            shapes("m:ghost"),
            json!({"collision_shapes": {"default": []}})
        );
        assert_eq!(shapes("m:cube"), json!({}));
    }

    /// A block that is lit in some of its states declares the light of each, by the properties it
    /// depends on; one that shines alike in all of them needs no table.
    #[test]
    fn light_that_depends_on_the_state_is_declared_per_state() {
        let class = "net.minecraft.world.level.block.Block";
        let s = |light: u8| {
            let mut state = state(2.0, "wood", json!([[0, 0, 0, 1, 1, 1]]));
            state["emission"] = json!(light);
            state
        };
        let props = json!({"lit": ["true", "false"], "waterlogged": ["true", "false"]});
        let lamp = |wet: u8| {
            json!({"lit=false,waterlogged=false": s(0), "lit=false,waterlogged=true": s(0),
                "lit=true,waterlogged=false": s(15), "lit=true,waterlogged=true": s(wet)})
        };
        let facts: Facts = serde_json::from_value(json!({
            "blocks": {
                "minecraft:oak_planks": block(&[class], json!({}), json!({"": s(0)})),
                "m:hearth": block(&["m.Hearth", class], props.clone(), lamp(15)),
                "m:torch": block(&["m.Torch", class], props, lamp(0)),
                "m:glow": block(&["m.Glow", class], json!({}), json!({"": s(9)})),
                "m:glare": block(&["m.Glare", class], json!({"lit": ["true", "false"]}),
                    json!({"lit=false": s(16), "lit=true": s(200)})),
                "m:flash": block(&["m.Flash", class], json!({"lit": ["true", "false"]}),
                    json!({"lit=false": s(0), "lit=true": s(16)})),
            },
            "items": {}
        }))
        .unwrap();
        let choice = |id: &str| facts.template(id, &|_| true).unwrap();
        let light = |id: &str, key: &str| {
            let table = &choice(id).shapes["state_light"];
            table["values"]
                .get(key)
                .unwrap_or(&table["default"])
                .clone()
        };
        assert_eq!(
            choice("m:hearth").shapes["state_light"]["properties"],
            json!(["lit"])
        );
        assert_eq!(
            (light("m:hearth", "true"), light("m:hearth", "false")),
            (json!(15), json!(0))
        );
        assert_eq!(
            choice("m:torch").shapes["state_light"],
            json!({"properties": ["lit", "waterlogged"], "values": {"true,false": 15}, "default": 0})
        );
        let glow = choice("m:glow");
        assert!(!glow.shapes.contains_key("state_light"));
        assert_eq!(glow.properties["light"], json!(9));
        // Nothing is brighter than 15, and the game refuses a block that says so.
        let glare = choice("m:glare");
        assert!(!glare.shapes.contains_key("state_light"));
        assert_eq!(glare.properties["light"], json!(15));
        assert_eq!(light("m:flash", "true"), json!(15));
    }

    /// A block whose own properties no vanilla block of its class has takes the
    /// vanilla block of that class sharing the most of its properties, and
    /// declares the rest (#21831): an ore with a `lit` flag, a pillar with a
    /// `stage` beside its `axis` that defaults to `z`.
    #[test]
    fn own_properties_are_declared_on_the_closest_template() {
        let cube = json!([[0, 0, 0, 1, 1, 1]]);
        let ore = ["net.minecraft.world.level.block.DropExperienceBlock"];
        let pillar = ["net.minecraft.world.level.block.RotatedPillarBlock"];
        let horizontal = "net.minecraft.world.level.block.HorizontalDirectionalBlock";
        let s = |h| state(h, "stone", cube.clone());
        let mut column = block(
            &["m.Column", pillar[0]],
            json!({"axis": ["x", "y", "z"], "stage": ["0", "1"]}),
            json!({"axis=z,stage=1": s(1.25), "axis=x,stage=0": s(1.25)}),
        );
        column["default"] = json!("axis=z,stage=1");
        let facts: Facts = serde_json::from_value(json!({
            "blocks": {
                "minecraft:diamond_ore": block(&ore, json!({}), json!({"": s(3.0)})),
                "minecraft:stone": block(&["net.minecraft.world.level.block.Block"], json!({}), json!({"": s(3.0)})),
                "minecraft:basalt": block(&pillar, json!({"axis": ["x", "y", "z"]}),
                    json!({"axis=y": s(1.25), "axis=x": s(1.25), "axis=z": s(1.25)})),
                "m:glow_ore": block(&["m.GlowOre", ore[0]], json!({"lit": ["false", "true"]}),
                    json!({"lit=false": s(3.0), "lit=true": s(3.0)})),
                "m:column": column,
                "minecraft:white_glazed_terracotta": block(
                    &["net.minecraft.world.level.block.GlazedTerracottaBlock", horizontal],
                    json!({"facing": ["north", "south"]}),
                    json!({"facing=north": s(1.4), "facing=south": s(1.4)})),
                "m:bridge": block(&["m.Bridge", horizontal],
                    json!({"facing": ["north", "south"], "joined": ["false", "true"]}),
                    json!({"facing=north,joined=false": s(1.0), "facing=south,joined=true": s(1.0)})),
                "m:post": block(&["m.Post", "net.minecraft.world.level.block.DirectionalBlock"],
                    json!({"facing": ["north", "up"], "waterlogged": ["false", "true"]}),
                    json!({"facing=north,waterlogged=false": s(3.0), "facing=up,waterlogged=true": s(3.0)})),
                "m:bad": block(&["m.Bad", ore[0]], json!({"Mode": ["A"]}), json!({"Mode=A": s(3.0)})),
            },
            "items": {}
        }))
        .unwrap();
        let any = |_: &str| true;
        let glow = facts.template("m:glow_ore", &any).unwrap();
        assert_eq!(glow.template, "minecraft:diamond_ore");
        assert!(!glow.properties.contains_key("push_reaction"));
        assert_eq!(
            Value::Object(glow.state_properties),
            json!({"lit": {"type": "boolean"}})
        );
        assert_eq!(Value::Object(glow.default_state), json!({"lit": "false"}));
        let column = facts.template("m:column", &any).unwrap();
        assert_eq!(column.template, "minecraft:basalt");
        assert_eq!(
            Value::Object(column.state_properties),
            json!({"stage": {"type": "enum", "values": ["0", "1"]}})
        );
        assert_eq!(
            Value::Object(column.default_state),
            json!({"axis": "z", "stage": "1"})
        );
        // No vanilla block is a plain horizontal block: the class is abstract.
        let bridge = facts.template("m:bridge", &any).unwrap();
        assert_eq!(bridge.template, "minecraft:white_glazed_terracotta");
        assert_eq!(
            Value::Object(bridge.state_properties),
            json!({"joined": {"type": "boolean"}})
        );
        assert_eq!(bridge.properties["push_reaction"], "PUSH_PULL");
        // Nor a plain directional one, which faces up and down too.
        let post = facts.template("m:post", &any).unwrap();
        assert_eq!(post.template, "minecraft:stone");
        assert_eq!(
            Value::Object(post.state_properties),
            json!({"facing": {"type": "enum", "values": ["north", "up"]}, "waterlogged": {"type": "boolean"}})
        );
        assert_eq!(
            Value::Object(post.default_state),
            json!({"facing": "north", "waterlogged": "false"})
        );
        // A name the content format cannot spell is still left out.
        assert_eq!(facts.template("m:bad", &any), None);
    }

    /// A mod rail whose own class extends vanilla's abstract `BaseRailBlock` with the plain rail's
    /// states is carried on the plain rail; one with only straight shapes still has no template.
    #[test]
    fn a_rail_on_the_abstract_rail_class_is_carried_on_the_plain_rail() {
        let flat = json!([[0, 0, 0, 1, 0.125, 1]]);
        let s = |h| state(h, "metal", flat.clone());
        let base = "net.minecraft.world.level.block.BaseRailBlock";
        let all: Vec<&str> = "north_south east_west ascending_east ascending_west ascending_north \
            ascending_south south_east south_west north_west north_east"
            .split_whitespace()
            .collect();
        let states = |shapes: &[&str]| {
            let mut m = serde_json::Map::new();
            for shape in shapes {
                for w in ["false", "true"] {
                    m.insert(format!("shape={shape},waterlogged={w}"), s(0.7));
                }
            }
            Value::Object(m)
        };
        let facts: Facts = serde_json::from_value(json!({
            "blocks": {
                "minecraft:rail": block(&["net.minecraft.world.level.block.RailBlock", base],
                    json!({"shape": all, "waterlogged": ["false", "true"]}), states(&all)),
                "m:track": block(&["m.Track", base],
                    json!({"shape": all, "waterlogged": ["false", "true"]}), states(&all)),
                "m:crossing": block(&["m.Crossing", base],
                    json!({"shape": ["north_south", "east_west"], "waterlogged": ["false", "true"]}),
                    states(&["north_south", "east_west"])),
            },
            "items": {}
        }))
        .unwrap();
        let any = |_: &str| true;
        let track = facts.template("m:track", &any).map(|t| t.template);
        assert_eq!(track.as_deref(), Some("minecraft:rail"));
        assert_eq!(facts.template("m:crossing", &any), None);
    }

    /// A template's experience now comes with it, so an ore's template matches its `xpRange`
    /// (coal 0-2, iron 0, diamond 3-7), whatever else scores; with the range unknown (facts
    /// exported before it was), a template dropping none.
    #[test]
    fn an_ores_template_matches_its_experience() {
        let cube = json!([[0, 0, 0, 1, 1, 1]]);
        let ore = ["net.minecraft.world.level.block.DropExperienceBlock"];
        let ore_block = |xp: Option<[i32; 2]>, hardness: f32, own: bool| {
            let class: Vec<&str> = if own {
                vec!["m.Ore", ore[0]]
            } else {
                vec![ore[0]]
            };
            let mut b = block(
                &class,
                json!({}),
                json!({"": state(hardness, "stone", cube.clone())}),
            );
            if let Some(xp) = xp {
                b["xp_range"] = json!(xp);
            }
            b
        };
        let facts: Facts = serde_json::from_value(json!({
            "blocks": {
                // Coal shares every other fact with the mod ores; only the experience differs.
                "minecraft:coal_ore": ore_block(Some([0, 2]), 3.0, false),
                "minecraft:iron_ore": ore_block(Some([0, 0]), 2.0, false),
                "minecraft:diamond_ore": ore_block(Some([3, 7]), 2.0, false),
                "m:plain_ore": ore_block(Some([0, 0]), 3.0, true),
                "m:gem_ore": ore_block(Some([3, 7]), 3.0, true),
                "m:old_facts_ore": ore_block(None, 3.0, true),
            },
            "items": {}
        }))
        .unwrap();
        let any = |_: &str| true;
        let pick = |id: &str| facts.template(id, &any).unwrap().template;
        assert_eq!(pick("m:plain_ore"), "minecraft:iron_ore");
        assert_eq!(pick("m:gem_ore"), "minecraft:diamond_ore");
        assert_eq!(pick("m:old_facts_ore"), "minecraft:iron_ore");
        // Facts with no range say so, rather than trust a template's experience.
        assert!(
            facts
                .template("m:old_facts_ore", &any)
                .unwrap()
                .differences
                .iter()
                .any(|d| d.starts_with("experience unknown")),
        );
        // Only a block with nothing of its range to pick from says so.
        let facts_without_diamond: Facts = serde_json::from_value(json!({
            "blocks": {
                "minecraft:coal_ore": ore_block(Some([0, 2]), 3.0, false),
                "m:gem_ore": ore_block(Some([3, 7]), 3.0, true),
            },
            "items": {}
        }))
        .unwrap();
        // A stone-sounding ore whose range only a nether ore has: the template's sounds differ,
        // and the declaration takes stone's, not air's (air keeps the default stone sound, and
        // sorts first).
        let mut air = block(
            &["net.minecraft.world.level.block.AirBlock"],
            json!({}),
            json!({"": state(0.0, "stone", json!([]))}),
        );
        air["item"] = json!("minecraft:air");
        let mut nether = ore_block(Some([0, 1]), 3.0, false);
        nether["states"][""]["sound"] = json!({"break": "nether_ore"});
        let sounds: Facts = serde_json::from_value(json!({
            "blocks": {
                "minecraft:air": air,
                "minecraft:nether_gold_ore": nether,
                "minecraft:stone": block(&["net.minecraft.world.level.block.Block"], json!({}),
                    json!({"": state(1.5, "stone", cube.clone())})),
                "m:low_ore": ore_block(Some([0, 1]), 3.0, true),
            },
            "items": {}
        }))
        .unwrap();
        let low = sounds.template("m:low_ore", &any).unwrap();
        assert_eq!(low.template, "minecraft:nether_gold_ore");
        assert_eq!(low.properties["sounds"], json!("minecraft:stone"));
        let gem = facts_without_diamond.template("m:gem_ore", &any).unwrap();
        assert!(
            gem.differences
                .contains(&"experience 3-7 (template 0-2)".to_owned()),
            "{:?}",
            gem.differences
        );
    }

    #[test]
    fn state_keys_sort() {
        assert_eq!(
            state_key("half=lower,facing=north"),
            "facing=north,half=lower"
        );
        assert_eq!(state_key(""), "");
    }
}
