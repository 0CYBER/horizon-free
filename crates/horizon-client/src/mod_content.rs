//! Content mods in the resource root (docs/modpacks.md, registries 0.2).
//!
//! Every loader reads one resource root, and most of its block and item
//! tables are exports from vanilla indexed by block-state id or keyed by
//! name. A content mod's block copies a vanilla *template*. So the mods'
//! root is an overlay, like the resource-pack one:
//! - the base root linked, with the per-state and per-name tables
//!   rewritten: each mod block gets its template's rows appended (states
//!   after vanilla's, mods and blocks in id order) with names, translation
//!   keys and in-table state ids moved over, and the declared overrides
//!   applied;
//! - each mod's own `assets/` and `data/` files;
//! - additions to tags merged into the tag files and bundles.
//!
//! The loaders need no mod code, vanilla state ids never move, and with no
//! content mod the root is the base root itself.
use crate::{Result, blocks::MAP_COLORS};
use horizon_core::geometry::{Aabb, Axis, ShapeOp, Vec3, VoxelShape};
use horizon_core::{
    nbt,
    nbt::{Compound, JavaString, Limits, Tag},
};
use horizon_mod_package::content::{
    Block, BlockEntityType, BlockShapes, Content, CreativeTab, EntityType, FluidLook, MenuType,
    MobEffect, Potion, Rarity, StateProperty, StateValues, VanillaBlockShapes, VanillaShape,
    sort_creative_tabs,
};
use horizon_mod_package::manifest::{
    JarInputsError, JarRef, collect_jar_requirements, missing_jars,
};
use horizon_world::worldgen::overrides::{
    DIMENSION_TYPES, DIMENSIONS, MULTI_NOISE_PARAMETER_LISTS, mod_layer_file,
};
use serde::{Deserialize, Serialize, de};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, fs,
    ops::Range,
    path::{Path, PathBuf},
};

/// A content mod to put in the root: its id, its content, and the Java jars
/// it lists in manifest order — each an asset/data layer under the mod's own
/// files, its file found by hash in `jar_store` (modding book's manifest reference).
pub struct ContentMod {
    pub id: String,
    pub content: Content,
    pub jars: Vec<JarRef>,
}

/// Leaves out a mod with an item whose `crafting_remainder` names an item the mod does not have:
/// a file item that named a code-declared one the declaration check then refused. Left in, the
/// overlay would fail on it and no content mod at all would load. Returns what was left out.
pub fn drop_dangling_remainders(mods: &mut Vec<ContentMod>) -> Vec<String> {
    let mut dropped = Vec::new();
    mods.retain(|m| {
        // The mod's items and its blocks that have an item (`Content::read`'s own rule).
        let ids: BTreeSet<&str> = m
            .content
            .items
            .iter()
            .map(|i| i.id.as_str())
            .chain(
                m.content
                    .blocks
                    .iter()
                    .filter(|b| b.item)
                    .map(|b| b.id.as_str()),
            )
            .collect();
        let dangling = m.content.items.iter().find(|i| {
            i.crafting_remainder
                .as_deref()
                .is_some_and(|r| !r.starts_with("minecraft:") && !ids.contains(r))
        });
        if let Some(item) = dangling {
            dropped.push(format!(
                "mod {} content not loaded: {}: crafting_remainder {:?} is not one of its items",
                m.id,
                item.id,
                item.crafting_remainder.as_deref().unwrap_or_default()
            ));
        }
        dangling.is_none()
    });
    dropped
}

/// The mods' mob effects in registry order: by id, as items are. Their
/// network ids follow vanilla's in this order.
pub fn mob_effects(mods: &[ContentMod]) -> Vec<&MobEffect> {
    mob_effects_with_owners(mods)
        .into_iter()
        .map(|(_, effect)| effect)
        .collect()
}

/// The mods' mob effects in registry order alongside each effect's declaring mod id.
pub fn mob_effects_with_owners(mods: &[ContentMod]) -> Vec<(&str, &MobEffect)> {
    let mut effects: Vec<(&str, &MobEffect)> = mods
        .iter()
        .flat_map(|m| m.content.effects.iter().map(move |e| (m.id.as_str(), e)))
        .collect();
    effects.sort_by(|(_, a), (_, b)| a.id.cmp(&b.id));
    effects
}

/// The mods' potions in registry order, by id as effects are.
pub fn potions(mods: &[ContentMod]) -> Vec<&Potion> {
    let mut potions: Vec<&Potion> = mods.iter().flat_map(|m| &m.content.potions).collect();
    potions.sort_by(|a, b| a.id.cmp(&b.id));
    potions
}

/// The mods' fluids in registry order, by id as effects are. Each takes two
/// network ids after vanilla's, its source's then its flowing form's.
pub fn fluids(mods: &[ContentMod]) -> Vec<&FluidLook> {
    let mut fluids: Vec<&FluidLook> = mods.iter().flat_map(|m| &m.content.fluids).collect();
    fluids.sort_by(|a, b| a.id.cmp(&b.id));
    fluids
}

/// the mods' entity types in registry order, by id as effects are.
pub fn entity_types(mods: &[ContentMod]) -> Vec<&EntityType> {
    let mut types: Vec<&EntityType> = mods.iter().flat_map(|m| &m.content.entity_types).collect();
    types.sort_by(|a, b| a.id.cmp(&b.id));
    types
}

/// the mods' menu types in registry order, by id as effects are.
pub fn menu_types(mods: &[ContentMod]) -> Vec<&MenuType> {
    let mut menus: Vec<&MenuType> = mods.iter().flat_map(|m| &m.content.menu_types).collect();
    menus.sort_by(|a, b| a.id.cmp(&b.id));
    menus
}

/// every block a content mod gives a container menu, as `(block, menu)`.
pub fn block_menus(mods: &[ContentMod]) -> Vec<(String, String)> {
    mods.iter()
        .flat_map(|m| &m.content.blocks)
        .filter_map(|b| b.menu.clone().map(|menu| (b.id.clone(), menu)))
        .collect()
}

struct FluidLooks {
    by_id: BTreeMap<String, FluidLook>,
    // Ambiguous declarations cannot safely drain back to either source.
    by_bucket: BTreeMap<String, Option<String>>,
}

static FLUID_LOOKS: std::sync::RwLock<FluidLooks> = std::sync::RwLock::new(FluidLooks {
    by_id: BTreeMap::new(),
    by_bucket: BTreeMap::new(),
});

/// Remembers how the mods' fluids look (`data/<id>/horizon/fluid/`), for what the client draws.
pub fn set_fluid_looks(mods: &[ContentMod]) {
    let looks: BTreeMap<String, FluidLook> = mods
        .iter()
        .flat_map(|m| &m.content.fluids)
        .map(|f| (f.id.clone(), f.clone()))
        .collect();
    crate::fluid_models::set_world_looks(looks.values());
    let mut by_bucket = BTreeMap::new();
    for look in looks.values() {
        if let Some(item) = &look.bucket_item
            && !look.world.as_ref().is_some_and(|world| world.bucket)
        {
            by_bucket
                .entry(item.clone())
                .and_modify(|fluid| *fluid = None)
                .or_insert_with(|| Some(look.id.clone()));
        }
    }
    *FLUID_LOOKS.write().unwrap_or_else(|e| e.into_inner()) = FluidLooks {
        by_id: looks,
        by_bucket,
    };
}

/// Resolve a non-generated filled container to its unique declared source.
pub fn declared_bucket_fluid<T>(item: &str, resolve: impl FnOnce(&str) -> Option<T>) -> Option<T> {
    let looks = FLUID_LOOKS.read().unwrap_or_else(|e| e.into_inner());
    resolve(looks.by_bucket.get(item)?.as_deref()?)
}

/// Registers the world fluids the mods declare and how fluids react, before any block table is
/// read from the root.
/// Returns their registry names, source and flowing, for the fluid keys.
pub fn register_world_fluids(
    mods: &[ContentMod],
) -> std::result::Result<Vec<String>, horizon_world::fluid::ModFluidRegistrationError> {
    let mut names = Vec::new();
    for look in mods.iter().flat_map(|m| &m.content.fluids) {
        let Some(world) = &look.world else { continue };
        let flowing_id = look.flowing_id();
        names.push(look.id.clone());
        names.push(flowing_id.clone());
        horizon_world::fluid::register_mod_fluid(horizon_world::fluid::ModFluidType {
            id: look.id.clone(),
            flowing_id,
            bucket: look.bucket_id(),
            rules: horizon_world::fluid::ModFluidRules {
                tick_delay: world.tick_delay,
                drop_off: world.drop_off,
                slope_find_distance: world.slope_find_distance,
                converts_to_source: world.source_conversion,
            },
        })?;
    }
    fluid_declarations::set_fluid_interactions(mods);
    Ok(names)
}

#[path = "mod_content_fluid_declarations.rs"]
mod fluid_declarations;
pub use fluid_declarations::{accept_world_fluids, native_world_bucket};

/// How the fluid `id` looks, when a mod declares it.
pub fn fluid_look(id: &str) -> Option<FluidLook> {
    FLUID_LOOKS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .by_id
        .get(id)
        .cloned()
}

/// A snapshot of every declared fluid look, for a published resource generation: the
/// geometry built for a pack keeps this copy, so a later reload's staging (which rewrites
/// [`FLUID_LOOKS`] before the new pack is published, and is not rolled back when a reload
/// listener fails) cannot pair staged appearances with the still-active atlas.
pub fn fluid_looks_snapshot() -> BTreeMap<String, FluidLook> {
    FLUID_LOOKS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .by_id
        .clone()
}

/// JSON with its object keys in file order, so a rewritten table differs
/// from the original only by what was added.
#[derive(Clone, Debug, PartialEq)]
enum J {
    Null,
    Bool(bool),
    Num(serde_json::Number),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}
impl<'de> Deserialize<'de> for J {
    fn deserialize<D: de::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> de::Visitor<'de> for V {
            type Value = J;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("JSON")
            }
            fn visit_unit<E>(self) -> std::result::Result<J, E> {
                Ok(J::Null)
            }
            fn visit_bool<E>(self, v: bool) -> std::result::Result<J, E> {
                Ok(J::Bool(v))
            }
            fn visit_i64<E>(self, v: i64) -> std::result::Result<J, E> {
                Ok(J::Num(v.into()))
            }
            fn visit_u64<E>(self, v: u64) -> std::result::Result<J, E> {
                Ok(J::Num(v.into()))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> std::result::Result<J, E> {
                serde_json::Number::from_f64(v)
                    .map(J::Num)
                    .ok_or_else(|| E::custom("not a JSON number"))
            }
            fn visit_str<E>(self, v: &str) -> std::result::Result<J, E> {
                Ok(J::Str(v.to_owned()))
            }
            fn visit_string<E>(self, v: String) -> std::result::Result<J, E> {
                Ok(J::Str(v))
            }
            fn visit_seq<A: de::SeqAccess<'de>>(
                self,
                mut a: A,
            ) -> std::result::Result<J, A::Error> {
                let mut out = Vec::new();
                while let Some(v) = a.next_element()? {
                    out.push(v);
                }
                Ok(J::Arr(out))
            }
            fn visit_map<A: de::MapAccess<'de>>(
                self,
                mut a: A,
            ) -> std::result::Result<J, A::Error> {
                let mut out = Vec::new();
                while let Some(kv) = a.next_entry()? {
                    out.push(kv);
                }
                Ok(J::Obj(out))
            }
        }
        d.deserialize_any(V)
    }
}
impl Serialize for J {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::{SerializeMap, SerializeSeq};
        match self {
            J::Null => s.serialize_unit(),
            J::Bool(b) => s.serialize_bool(*b),
            J::Num(n) => n.serialize(s),
            J::Str(t) => s.serialize_str(t),
            J::Arr(a) => {
                let mut seq = s.serialize_seq(Some(a.len()))?;
                for v in a {
                    seq.serialize_element(v)?;
                }
                seq.end()
            }
            J::Obj(o) => {
                let mut map = s.serialize_map(Some(o.len()))?;
                for (k, v) in o {
                    map.serialize_entry(k, v)?;
                }
                map.end()
            }
        }
    }
}
impl J {
    fn get(&self, key: &str) -> Option<&J> {
        match self {
            J::Obj(o) => o.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    fn remove(&mut self, key: &str) {
        if let J::Obj(o) = self {
            o.retain(|(k, _)| k != key);
        }
    }
    fn get_mut(&mut self, key: &str) -> Option<&mut J> {
        match self {
            J::Obj(o) => o.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    /// Sets `key`, in place if present, else at the end.
    fn set(&mut self, key: &str, value: J) {
        if let Some(v) = self.get_mut(key) {
            *v = value;
        } else if let J::Obj(o) = self {
            o.push((key.to_owned(), value));
        }
    }
    /// The value at a `/`-separated path ("" is the document).
    fn at(&mut self, path: &str) -> Option<&mut J> {
        path.split('/')
            .filter(|p| !p.is_empty())
            .try_fold(self, |j, key| j.get_mut(key))
    }
    fn f64(v: f64) -> J {
        serde_json::Number::from_f64(v).map_or(J::Null, J::Num)
    }
    fn as_u32(&self) -> Option<u32> {
        match self {
            J::Num(n) => n.as_u64().and_then(|v| u32::try_from(v).ok()),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            J::Str(s) => Some(s),
            _ => None,
        }
    }
    /// Renames strings and, with `ids`, moves state ids, everywhere inside.
    fn rename(&mut self, r: &Rename, ids: bool) {
        match self {
            J::Str(s) => {
                if let Some(new) = r.string(s) {
                    *s = new;
                }
            }
            J::Num(n) if ids => {
                if let Some(new) = n
                    .as_u64()
                    .and_then(|v| u32::try_from(v).ok())
                    .and_then(|id| r.id(id))
                {
                    *n = new.into();
                }
            }
            J::Arr(a) => a.iter_mut().for_each(|v| v.rename(r, ids)),
            J::Obj(o) => o.iter_mut().for_each(|(_, v)| v.rename(r, ids)),
            _ => {}
        }
    }
}

/// One id moving to another: `minecraft:iron_block` → `ruby:ruby_block`,
/// with its state range for blocks.
#[derive(Clone)]
struct Rename {
    from: String,
    to: String,
    states: Range<u32>,
    first: u32,
    /// States this block gives each of its template's: one per combination
    /// of the state properties it declares (1 when it declares none). A
    /// template state moves to the first of them, which is the one every
    /// declared property is at its default for.
    fanout: u32,
    /// The lookup from a template state and a declared combination to the state's row, as an
    /// offset from `first`: `rows[template offset * fanout + combination]`, laid out as vanilla
    /// does (`state_order`). Empty: the template's states times the combinations, in that order.
    rows: Vec<u32>,
}
impl Rename {
    fn new(from: &str, to: &str) -> Self {
        Rename {
            from: from.to_owned(),
            to: to.to_owned(),
            states: 0..0,
            first: 0,
            fanout: 1,
            rows: Vec::new(),
        }
    }
    /// The id itself, `Block{id}`, and `block.<ns>.<path>` / `item.<ns>.<path>` keys.
    fn string(&self, s: &str) -> Option<String> {
        if s == self.from {
            return Some(self.to.clone());
        }
        if s.strip_prefix("Block{").and_then(|x| x.strip_suffix('}')) == Some(&self.from) {
            return Some(format!("Block{{{}}}", self.to));
        }
        let key = |id: &str| id.replacen(':', ".", 1).replace('/', ".");
        for kind in ["block", "item"] {
            if s.strip_prefix(kind).and_then(|x| x.strip_prefix('.')) == Some(&key(&self.from)) {
                return Some(format!("{kind}.{}", key(&self.to)));
            }
        }
        None
    }
    /// The row of a template state's `combination`, as an offset from `first`.
    fn row(&self, at: u32, combination: u32) -> u32 {
        let index = at * self.fanout + combination;
        self.rows.get(index as usize).copied().unwrap_or(index)
    }
    /// Where a template state moves: its combination with every declared property at its default.
    fn id(&self, id: u32) -> Option<u32> {
        self.states
            .contains(&id)
            .then(|| self.first + self.row(id - self.states.start, 0))
    }
}

/// A template's own state properties, sorted by name, each with how many values it takes across
/// the template's `states`: how `StateTable::new` reads them back, the first name slowest.
fn template_properties<'a>(
    states: &Range<u32>,
    properties: impl Fn(u32) -> Option<&'a J>,
) -> Vec<(String, u32)> {
    let Some(J::Obj(own)) = states.clone().next().and_then(&properties) else {
        return Vec::new();
    };
    let mut names: Vec<&str> = own.iter().map(|(k, _)| k.as_str()).collect();
    names.sort_unstable();
    let mut out = Vec::new();
    for name in names {
        let mut seen: Vec<&J> = Vec::new();
        for id in states.clone() {
            if let Some(v) = properties(id).and_then(|p| p.get(name))
                && !seen.contains(&v)
            {
                seen.push(v);
            }
        }
        out.push((name.to_owned(), (seen.len() as u32).max(1)));
    }
    out
}

/// A block's states: in vanilla's order when the template's own properties multiply out to its
/// states (every vanilla block's do), else the template's states times the combinations.
fn block_order<'a>(
    states: &Range<u32>,
    properties: impl Fn(u32) -> Option<&'a J>,
    declared: &[(String, u32)],
    combinations: u32,
) -> Vec<(u32, u32)> {
    let template = template_properties(states, properties);
    if template.iter().map(|p| p.1).product::<u32>() == states.len() as u32 {
        return state_order(&template, declared);
    }
    (0..states.len() as u32)
        .flat_map(|state| (0..combinations).map(move |combo| (state, combo)))
        .collect()
}

/// The states of a block in vanilla's order (`StateDefinition`): every property, the template's
/// and the declared ones, sorted by name, the first name varying slowest. Each entry is a
/// template state's offset and the index of a declared combination (`combinations`), whose own
/// order is by declared name, the first slowest. With every declared name after the template's
/// this is the template's states times the combinations, as before.
fn state_order(template: &[(String, u32)], declared: &[(String, u32)]) -> Vec<(u32, u32)> {
    // (name, values, its own side's stride, from the template)
    let mut all: Vec<(&str, u32, u32, bool)> = Vec::new();
    for (side, from_template) in [(template, true), (declared, false)] {
        let mut stride = 1;
        let mut strides = Vec::new();
        for (_, len) in side.iter().rev() {
            strides.push(stride);
            stride *= len;
        }
        for ((name, len), stride) in side.iter().zip(strides.into_iter().rev()) {
            all.push((name, *len, stride, from_template));
        }
    }
    all.sort_by(|a, b| a.0.cmp(b.0));
    let total: u32 = all.iter().map(|p| p.1).product();
    (0..total)
        .map(|position| {
            let (mut state, mut combo, mut rest) = (0, 0, total);
            for &(_, len, stride, from_template) in &all {
                rest /= len;
                let value = (position / rest) % len;
                if from_template {
                    state += value * stride;
                } else {
                    combo += value * stride;
                }
            }
            (state, combo)
        })
        .collect()
}

/// The combinations of a block's declared state properties, in a fixed
/// order: by name (a `BTreeMap`'s), each one's declared default first, and
/// the first name varying slowest. So the first combination is every
/// property at its default, which is the one a template state maps to.
fn combinations(
    declared: &BTreeMap<String, StateProperty>,
    default_state: &BTreeMap<String, String>,
) -> Result<Vec<Vec<(String, String)>>> {
    let mut orders: Vec<(&str, Vec<&str>)> = Vec::new();
    for (name, property) in declared {
        let mut values = property.values();
        if let Some(default) = default_state.get(name) {
            let Some(at) = values.iter().position(|v| v == default) else {
                return Err(
                    format!("{name}: default_state {default:?} is not one of its values").into(),
                );
            };
            values.rotate_left(at);
        }
        orders.push((name, values));
    }
    // Every combination is a state of each of the template's, so a block's run
    // is its template's states times this many: refused before it is built.
    let mut product: u64 = 1;
    for (_, values) in &orders {
        product = product.saturating_mul(values.len() as u64);
    }
    if product > MAX_STATES as u64 {
        return Err(format!(
            "{product} state property combinations, more than the {MAX_STATES} a world can hold"
        )
        .into());
    }
    let mut combos: Vec<Vec<(String, String)>> = vec![Vec::new()];
    for (name, values) in orders {
        let mut next = Vec::with_capacity(combos.len().saturating_mul(values.len()));
        for combo in &combos {
            for value in &values {
                let mut c = combo.clone();
                c.push((name.to_owned(), (*value).to_owned()));
                next.push(c);
            }
        }
        combos = next;
    }
    Ok(combos)
}

/// Puts a declared state property's values on one of a block's state rows.
/// Only `facts.json` keeps a state's own row, whose fifth field is
/// `{"id": …, "properties": {…}}`; the other files' rows are per block, so
/// they have no property map to extend.
fn set_state_properties(row: &mut J, combo: &[(String, String)]) {
    let J::Arr(parts) = row else {
        return;
    };
    let Some(J::Obj(state)) = parts.get_mut(4) else {
        return;
    };
    if !state.iter().any(|(k, _)| k == "properties") {
        state.push(("properties".into(), J::Obj(Vec::new())));
    }
    let Some((_, properties)) = state.iter_mut().find(|(k, _)| k == "properties") else {
        return;
    };
    for (name, value) in combo {
        properties.set(name, J::Str(value.clone()));
    }
}

/// The same for an NBT table's state, which spells a state the way
/// `BlockState::to_nbt` does: `{id: "…", properties: {"<name>": "<value>"}}`,
/// with the compound left out when there are no properties.
fn set_nbt_properties(state: &mut Tag, combo: &[(String, String)]) {
    if combo.is_empty() {
        return;
    }
    let Tag::Compound(c) = state else {
        return;
    };
    let properties = c
        .entry(JavaString::from("properties"))
        .or_insert_with(|| Tag::Compound(Compound::new()));
    let Tag::Compound(properties) = properties else {
        return;
    };
    for (name, value) in combo {
        properties.insert(
            JavaString::from(name.as_str()),
            Tag::String(JavaString::from(value.as_str())),
        );
    }
}

// DiscreteVoxelShape.forAllEdges: merge consecutive boundary edges.
fn shape_edges(shape: &VoxelShape) -> Vec<J> {
    shape
        .edges()
        .into_iter()
        .map(|edge| J::Arr(edge.into_iter().map(J::f64).collect()))
        .collect()
}

/// A shape's boxes as bits, the key one table encodes a shape once by.
fn shape_key(shape: &VoxelShape) -> Vec<[u64; 6]> {
    shape
        .boxes()
        .iter()
        .map(|bounds| {
            [
                bounds.min(Axis::X),
                bounds.min(Axis::Y),
                bounds.min(Axis::Z),
                bounds.max(Axis::X),
                bounds.max(Axis::Y),
                bounds.max(Axis::Z),
            ]
            .map(f64::to_bits)
        })
        .collect()
}

fn encode_shape(shape: &VoxelShape) -> Tag {
    let mut c = nbt::Compound::new();
    let (min, max) = shape.discrete_bounds();
    c.insert("canonical".into(), Tag::Byte(0));
    c.insert("cube".into(), Tag::Byte(i8::from(shape.is_cube())));
    let axes = shape.cube_coordinate_axes();
    c.insert(
        "cube_axes".into(),
        Tag::Byte((axes[0] as i8) | ((axes[1] as i8) << 1) | ((axes[2] as i8) << 2)),
    );
    for (name, axis) in ["x", "y", "z"].into_iter().zip(Axis::ALL) {
        c.insert(
            name.into(),
            Tag::LongArray(
                shape
                    .coordinates(axis)
                    .iter()
                    .map(|n| n.to_bits() as i64)
                    .collect(),
            ),
        );
    }
    let [x, y, z] = shape.sizes();
    let mut occupied = Vec::with_capacity(x * y * z);
    for i in 0..x {
        for j in 0..y {
            for k in 0..z {
                occupied.push(u8::from(shape.is_full(i as i32, j as i32, k as i32)));
            }
        }
    }
    c.insert("occupied".into(), Tag::ByteArray(occupied));
    c.insert("discrete_min".into(), Tag::IntArray(min.to_vec()));
    c.insert("discrete_max".into(), Tag::IntArray(max.to_vec()));
    Tag::Compound(c)
}

fn resolve_state_values<'a, 's, T>(
    spec: &'s StateValues<T>,
    block: &str,
    states: &Range<u32>,
    order: &[(u32, u32)],
    combos: &[Vec<(String, String)>],
    properties: impl Fn(u32) -> Option<&'a J>,
) -> Result<Vec<&'s T>> {
    let names = spec.property_names();
    let mut used = BTreeSet::new();
    let mut selected = Vec::with_capacity(order.len());
    for &(state, combo) in order {
        let values = names
            .iter()
            .map(|name| {
                combos[combo as usize]
                    .iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.as_str())
                    .or_else(|| {
                        match properties(states.start + state).and_then(|props| props.get(name)) {
                            Some(J::Str(value)) => Some(value.as_str()),
                            _ => None,
                        }
                    })
                    .ok_or_else(|| format!("{block}: state lacks property {name}"))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let key = values.join(",");
        let value = if let Some(value) = spec.values.get(&key) {
            used.insert(key);
            value
        } else {
            spec.default
                .as_ref()
                .ok_or_else(|| format!("{block}: no state value for {key}"))?
        };
        selected.push(value);
    }
    if used.len() != spec.values.len() {
        return Err(
            format!("{block}: state values include an unknown property value tuple").into(),
        );
    }
    Ok(selected)
}

fn resolve_shapes<'a>(
    spec: &BlockShapes,
    block: &str,
    states: &Range<u32>,
    order: &[(u32, u32)],
    combos: &[Vec<(String, String)>],
    properties: impl Fn(u32) -> Option<&'a J>,
) -> Result<Vec<VoxelShape>> {
    resolve_state_values(spec, block, states, order, combos, properties)?
        .into_iter()
        .map(|boxes| {
            let mut shape = VoxelShape::empty();
            for bounds in boxes {
                let part = VoxelShape::from_box(Aabb::new(
                    Vec3::new(bounds[0], bounds[1], bounds[2]),
                    Vec3::new(bounds[3], bounds[4], bounds[5]),
                ))?;
                shape = shape.join_unoptimized(&part, ShapeOp::OR)?;
            }
            Ok(shape)
        })
        .collect()
}

/// Each vanilla state's entity-context shapes from the mods, by `<channel>_<kind>` key
/// (`collision_player`), as the collision table's context rows name them.
type VanillaContexts = BTreeMap<u32, BTreeMap<String, VoxelShape>>;

/// The entity-context shapes mods give vanilla blocks (`vanilla_block_shapes`), resolved
/// against vanilla's own tables, and a warning for each claim left out. Mods come in id
/// order, as their blocks do: the first to claim a block's class in a channel keeps it, and a
/// later claim of the same block, class and channel is left out. A clip cuts each state's
/// vanilla shape of its channel: the outline `gameplay-facts.json` holds, or the cached
/// collision, which a state whose collision depends on more than the state (powder snow,
/// scaffolding) does not have.
fn vanilla_contexts(
    base: &Path,
    mods: &[&ContentMod],
    facts: &J,
    range: &dyn Fn(&str) -> Option<Range<u32>>,
) -> Result<(VanillaContexts, Vec<String>)> {
    use std::collections::btree_map::Entry;
    let mut contexts = VanillaContexts::new();
    let mut warnings = Vec::new();
    let mut claims: BTreeMap<(&str, String), &str> = BTreeMap::new();
    // (mod, block, its states, channel, context key, shape)
    let mut wanted = Vec::new();
    for m in mods {
        for decl in &m.content.vanilla_shapes {
            for block in &decl.blocks {
                let states = range(block).ok_or_else(|| {
                    format!("mod {}: vanilla block shapes: {block} is not a block", m.id)
                })?;
                for (channel, shapes) in [
                    ("outline", &decl.outline_context_shapes),
                    ("collision", &decl.collision_context_shapes),
                ] {
                    for (kind, shape) in shapes {
                        let key = format!("{channel}_{}", kind.name());
                        match claims.entry((block.as_str(), key.clone())) {
                            Entry::Occupied(held) => warnings.push(format!(
                                "mod {}: the {channel} of {block} for {} is mod {}'s; \
                                 this declaration is left out",
                                m.id,
                                kind.name(),
                                held.get()
                            )),
                            Entry::Vacant(free) => {
                                free.insert(m.id.as_str());
                                wanted.push((
                                    m.id.as_str(),
                                    block.as_str(),
                                    states.clone(),
                                    channel,
                                    key,
                                    shape,
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    if wanted.is_empty() {
        return Ok((contexts, warnings));
    }
    let Some(J::Arr(rows)) = facts.get("states") else {
        return Err("facts.json: no states".into());
    };
    let properties = |id: u32| -> Option<&J> {
        let J::Arr(row) = rows.get(id as usize)? else {
            return None;
        };
        row.get(4)?.get("properties")
    };
    let clipped = |of: &str| -> BTreeSet<u32> {
        wanted
            .iter()
            .filter(|w| w.3 == of && matches!(w.5, VanillaShape::Clip(_)))
            .flat_map(|w| w.2.clone())
            .collect()
    };
    let collisions = vanilla_collisions(base, &clipped("collision"))?;
    let outlines = vanilla_outlines(base, &clipped("outline"))?;
    for (mod_id, block, states, channel, key, shape) in wanted {
        let resolved: Vec<VoxelShape> = match shape {
            VanillaShape::Table(table) => {
                let order: Vec<(u32, u32)> = (0..states.len() as u32).map(|s| (s, 0)).collect();
                resolve_shapes(table, block, &states, &order, &[Vec::new()], properties)
                    .map_err(|e| format!("mod {mod_id}: vanilla block shapes: {e}"))?
            }
            VanillaShape::Clip(b) => {
                let clip = VoxelShape::from_box(Aabb::new(
                    Vec3::new(b[0], b[1], b[2]),
                    Vec3::new(b[3], b[4], b[5]),
                ))?;
                let mut out = Vec::with_capacity(states.len());
                for state in states.clone() {
                    let own = if channel == "collision" {
                        collisions.get(&state).cloned().flatten().ok_or_else(|| {
                            format!(
                                "mod {mod_id}: vanilla block shapes: the collision of {block} \
                                 depends on more than its state, so it cannot be clipped"
                            )
                        })?
                    } else {
                        outlines
                            .get(&state)
                            .cloned()
                            .ok_or_else(|| format!("gameplay-facts.json: no state {state}"))?
                    };
                    out.push(own.join(&clip, ShapeOp::AND)?);
                }
                out
            }
        };
        for (state, shape) in states.zip(resolved) {
            contexts
                .entry(state)
                .or_default()
                .insert(key.clone(), shape);
        }
    }
    Ok((contexts, warnings))
}

/// Vanilla's cached collision of each of `states`; `None` for a state whose collision
/// depends on more than the state.
fn vanilla_collisions(
    base: &Path,
    states: &BTreeSet<u32>,
) -> Result<BTreeMap<u32, Option<VoxelShape>>> {
    use horizon_world::{
        collision::CachedCollisionRegistry,
        registry::{BlockStateId, BlockTableFile},
    };
    if states.is_empty() {
        return Ok(BTreeMap::new());
    }
    let registry = horizon_world::level::data::load_registry(base)?;
    let file = BlockTableFile::open(&base.join("cached-collision.nbt"), &registry)?;
    let cached = CachedCollisionRegistry::from_table(file.table("collision")?)?;
    let mut out = BTreeMap::new();
    for &state in states {
        out.insert(state, cached.cached_shape(BlockStateId(state))?.cloned());
    }
    Ok(out)
}

/// Vanilla's outline (`getShape`) of each of `states`, from `gameplay-facts.json`: a full
/// block where a row leaves it out, as the game reads it.
fn vanilla_outlines(base: &Path, states: &BTreeSet<u32>) -> Result<BTreeMap<u32, VoxelShape>> {
    #[derive(Deserialize)]
    struct Row {
        #[serde(default)]
        outline: Option<Vec<[f64; 6]>>,
    }
    #[derive(Deserialize)]
    struct Facts {
        states: Vec<Row>,
    }
    if states.is_empty() {
        return Ok(BTreeMap::new());
    }
    let facts: Facts = serde_json::from_slice(&fs::read(base.join("gameplay-facts.json"))?)?;
    let mut out = BTreeMap::new();
    for &state in states {
        let row = facts
            .states
            .get(state as usize)
            .ok_or_else(|| format!("gameplay-facts.json: no state {state}"))?;
        let shape = match &row.outline {
            None => VoxelShape::block(),
            Some(boxes) => {
                let mut shape = VoxelShape::empty();
                for b in boxes {
                    let part = VoxelShape::from_box(Aabb::new(
                        Vec3::new(b[0], b[1], b[2]),
                        Vec3::new(b[3], b[4], b[5]),
                    ))?;
                    shape = shape.join_unoptimized(&part, ShapeOp::OR)?;
                }
                shape
            }
        };
        out.insert(state, shape);
    }
    Ok(out)
}

/// A content farmland declaration names a block absent from the loaded registry.
#[derive(Debug)]
pub struct UnknownBaseBlock {
    /// The farmland declaration.
    pub block: String,
    /// The missing base ID.
    pub base: String,
}
impl std::fmt::Display for UnknownBaseBlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: base_block {} is not a block", self.block, self.base)
    }
}
impl std::error::Error for UnknownBaseBlock {}

/// One content mod's declarations refused the content root (an unknown
/// template or sound block, ...): the root can load without that mod.
#[derive(Debug)]
pub struct ContentModRefused {
    /// The mod whose declarations were refused.
    pub id: String,
    /// Why, as the declaration's check said it.
    pub error: Box<dyn std::error::Error>,
}
impl std::fmt::Display for ContentModRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}
impl std::error::Error for ContentModRefused {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&*self.error)
    }
}

/// A native block entity declaration uses vanilla's reserved namespace.
#[derive(Debug)]
pub struct ReservedBlockEntityNamespace {
    /// The refused type's registry ID.
    pub kind: String,
}
impl fmt::Display for ReservedBlockEntityNamespace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "block entity type {} cannot use the minecraft namespace",
            self.kind
        )
    }
}
impl std::error::Error for ReservedBlockEntityNamespace {}

/// A block ID resolved against the complete content and vanilla registry.
struct KnownBlock<'a>(&'a str);

/// The template class's rule for downward skylight through a declared outline.
#[derive(Clone, Copy)]
enum SkylightRule {
    Shape,
    Fluid,
    Template,
}

/// A block being added: its declaration and where its states go.
struct NewBlock<'a> {
    decl: &'a Block,
    base_block: Option<KnownBlock<'a>>,
    rename: Rename,
    /// The template's item, if it has one.
    item: Option<String>,
    shapes: Option<Vec<VoxelShape>>,
    collision_shapes: Option<Vec<VoxelShape>>,
    /// Whether each shaped state contains fluid, including intrinsic template fluids.
    has_fluid: Vec<bool>,
    skylight: SkylightRule,
    custom_dampening: bool,
    context_shapes: BTreeMap<String, Vec<VoxelShape>>,
    state_light: Option<Vec<u8>>,
    default: u32,
    /// The declared state properties' combinations, every property at its
    /// default first (one empty combination when the block declares none):
    /// the block's states are its template's states times these.
    combos: Vec<Vec<(String, String)>>,
    /// Each state's template state offset and combination index, in registry order
    /// (`state_order`).
    order: Vec<(u32, u32)>,
    /// The primary block whose item places this block on a wall, which makes that item
    /// this block's too (`StandingAndWallBlockItem.registerBlocks`).
    wall_of: Option<String>,
    /// Template solidity-forcing flags from `worldgen/blocks/block-properties.nbt`.
    force_solid_on: bool,
    force_solid_off: bool,
    /// Block declared a boolean `waterlogged` property in `state_properties`.
    declared_waterlogged: bool,
}
impl NewBlock<'_> {
    /// Overrides the template's renamed item for `Block.asItem` and default pick-block.
    fn item_row(&self) -> Option<&str> {
        self.wall_of
            .as_deref()
            .or(self.decl.block_item.as_deref())
            .or_else(|| (!self.decl.item).then_some("minecraft:air"))
    }

    /// Template states and declared combinations in registry order.
    fn state_combinations(&self) -> impl Iterator<Item = (u32, &[(String, String)])> {
        let start = self.rename.states.start;
        self.order
            .iter()
            .map(move |&(state, combo)| (start + state, self.combos[combo as usize].as_slice()))
    }
}
/// An item being added (declared, or a block's).
struct NewItem {
    rename: Rename,
    own_item_name: bool,
    max_stack_size: Option<u8>,
    rarity: Option<Rarity>,
    components: Vec<(String, J)>,
    crafting_remainder: Option<String>,
    block: Option<String>,
    arm_pose: Option<horizon_mod_package::content::ArmPose>,
    shrink_after_ticks: Option<std::num::NonZeroU16>,
    /// Explicit standing/wall placement: wall block, attachment direction, hanging sign.
    wall_pair: Option<(String, &'static str, bool)>,
    /// Own mod block id for a generated `BlockItem`, so `block-behaviours.json`
    /// points `fields.block` at the mod block even when cloning a template with
    /// a shared item.
    generated_block: Option<String>,
    template: Option<String>,
}

#[path = "mod_content_lang.rs"]
mod lang_names;

struct Plan<'a> {
    blocks: Vec<NewBlock<'a>>,
    items: Vec<NewItem>,
    /// Every vanilla item id, including items omitted from the search tab.
    vanilla_items: BTreeSet<String>,
    effects: Vec<&'a MobEffect>,
    potions: Vec<&'a Potion>,
    fluids: Vec<&'a FluidLook>,
    entity_types: Vec<&'a EntityType>,
    block_entity_types: Vec<&'a BlockEntityType>,
    block_entity_factories: BTreeMap<&'a str, &'a str>,
    menu_types: Vec<&'a MenuType>,
    /// The mods' entity-context shapes for vanilla states (`vanilla_block_shapes`).
    vanilla_contexts: VanillaContexts,
    /// The mods' vanilla block shapes and creative tab stacks left out, one line each.
    warnings: Vec<String>,
    /// Vanilla's state count (the tables' length before).
    states: usize,
    /// Each vanilla block's default state.
    defaults: BTreeMap<String, u32>,
    /// The gameplay rows' sound objects, by block, for `sounds` overrides.
    sounds: BTreeMap<String, J>,
    /// The mods' creative tabs, in display order, without the stacks that cannot be shown.
    tabs: Vec<CreativeTab>,
    /// The mods' English names of their items and blocks (`item.<ns>.<path>`,
    /// `block.<ns>.<path>`), for the search tab.
    names: BTreeMap<String, String>,
    /// Resolved `suspicious_stew_effects` declared by mod blocks, keyed by block id.
    stew_effects: BTreeMap<String, Vec<(String, i32)>>,
}

/// Freeze the component types native mods register, from network id `first`, for the wire
/// codec and for the item patch decoder alike. Recipes decode component patches as their
/// content loads, so both must know the names before any content is read.
pub fn install_components(
    first: i32,
    names: Vec<String>,
) -> std::result::Result<(), horizon_protocol::item::custom::InstallError> {
    horizon_protocol::item::custom::install(first, names)?;
    horizon_items::item_data::component_values::register_native_component_types(
        horizon_protocol::item::custom::entries().map(|(_, name)| name),
    );
    Ok(())
}

/// Component types present in the vanilla item table.
pub fn known_components(base: &Path) -> Result<BTreeSet<String>> {
    let path = base.join("items.json");
    if !path.exists() {
        return Ok(BTreeSet::new());
    }
    Ok(component_types(&read_json(&path)?))
}

fn component_types(map: &J) -> BTreeSet<String> {
    match map {
        J::Obj(entries) => entries
            .iter()
            .filter_map(|(_, v)| match v {
                J::Obj(c) => Some(c.iter().map(|(k, _)| k.clone())),
                _ => None,
            })
            .flatten()
            .collect(),
        _ => BTreeSet::new(),
    }
}

/// Code declarations, joined to their manifest owner. Each owner's namespaces
/// validate together, independent of namespace order, with all-or-nothing refusal.
/// Unknown namespaces become synthetic content-only mods. Checked as files are
/// ([`horizon_mod_package::Content::declare`], [`accept_mod`]).
pub fn accept_declared(
    mods: &mut Vec<ContentMod>,
    blocks: &[horizon_mod_package::content::Block],
    items: &[horizon_mod_package::content::Item],
    types: &[BlockEntityType],
    known: &BTreeSet<String>,
) -> Vec<String> {
    let owners: BTreeMap<_, _> = mods
        .iter()
        .flat_map(|m| {
            m.content
                .namespaces
                .iter()
                .map(|ns| (ns.clone(), m.id.clone()))
        })
        .collect();
    let owner = |id: &str| {
        let ns = id.split_once(':').map_or("", |(ns, _)| ns);
        owners.get(ns).cloned().unwrap_or_else(|| ns.to_owned())
    };
    let mut by_owner: BTreeMap<String, (Vec<_>, Vec<_>)> = Default::default();
    for block in blocks {
        by_owner
            .entry(owner(&block.id))
            .or_default()
            .0
            .push(block.clone());
    }
    for item in items {
        by_owner
            .entry(owner(&item.id))
            .or_default()
            .1
            .push(item.clone());
    }
    for kind in types {
        by_owner.entry(owner(&kind.id)).or_default();
    }
    let mut errors = Vec::new();
    for (id, (blocks, items)) in by_owner {
        let types = types.iter().filter(|t| owner(&t.id) == id).cloned();
        let result = match mods.iter().position(|m| m.id == id) {
            Some(i) => {
                let mut content = horizon_mod_package::Content::declared(&mods[i].id);
                content.namespaces.clone_from(&mods[i].content.namespaces);
                content.blocks.clone_from(&mods[i].content.blocks);
                content.items.clone_from(&mods[i].content.items);
                content
                    .declare(&blocks, &items)
                    .and_then(|()| {
                        let mut added = horizon_mod_package::Content::declared(&id);
                        added.blocks.clone_from(&blocks);
                        added.items.clone_from(&items);
                        validate_components(&added, known).map_err(|e| e.to_string())
                    })
                    .map(|()| {
                        mods[i].content.blocks.extend(blocks);
                        mods[i].content.items.extend(items);
                        mods[i].content.block_entity_types.extend(types);
                    })
            }
            None => {
                let mut content = horizon_mod_package::Content::declared(&id);
                content.declare(&blocks, &items).and_then(|()| {
                    content.block_entity_types.extend(types);
                    let candidate = ContentMod {
                        id: id.clone(),
                        content,
                        jars: Vec::new(),
                    };
                    accept_mod(mods, candidate, known).map_err(|e| e.to_string())
                })
            }
        };
        if let Err(e) = result {
            errors.push(format!("native blocks and items of {id}: {e}"));
        }
    }
    errors
}

/// Adds the vanilla block shapes mods declare in code (`vanilla_block_shapes`) to each
/// declaring mod's content, checked as files are; a mod with no content yet gets content of
/// its own. Returns the refusals, one per mod: that mod's code declarations are all left out.
pub fn accept_vanilla_shapes(
    mods: &mut Vec<ContentMod>,
    shapes: &[(&str, VanillaBlockShapes)],
) -> Vec<String> {
    let mut by_mod: BTreeMap<&str, Vec<VanillaBlockShapes>> = BTreeMap::new();
    for (id, shape) in shapes {
        by_mod.entry(id).or_default().push(shape.clone());
    }
    let mut errors = Vec::new();
    for (id, shapes) in by_mod {
        let result = match mods.iter_mut().find(|m| m.id == id) {
            Some(m) => m.content.declare_vanilla_shapes(&shapes),
            None => {
                let mut content = horizon_mod_package::Content::declared(id);
                content.declare_vanilla_shapes(&shapes).map(|()| {
                    mods.push(ContentMod {
                        id: id.to_owned(),
                        content,
                        jars: Vec::new(),
                    })
                })
            }
        };
        if let Err(e) = result {
            errors.push(format!("vanilla block shapes of {id}: {e}"));
        }
    }
    errors
}

/// Check and accept one mod without disturbing previously accepted mods.
pub fn accept_mod(
    mods: &mut Vec<ContentMod>,
    candidate: ContentMod,
    known: &BTreeSet<String>,
) -> Result<()> {
    validate_components(&candidate.content, known)?;
    let own = (
        candidate.id.as_str(),
        candidate.content.namespaces.as_slice(),
    );
    if let Some(error) = mods
        .iter()
        .find_map(|c| horizon_mod_package::content::clash((&c.id, &c.content.namespaces), own))
    {
        return Err(error.into());
    }
    for rule in &candidate.content.fluid_interactions {
        for m in mods.iter() {
            let mut declared = m.content.fluid_interactions.iter();
            if let Some(e) = declared.find_map(|other| rule.clash(other)) {
                return Err(format!("{e}, first by {}", m.id).into());
            }
        }
    }
    mods.push(candidate);
    Ok(())
}

fn validate_components(
    content: &horizon_mod_package::Content,
    known: &BTreeSet<String>,
) -> Result<()> {
    for (id, components) in content.items.iter().map(|i| (&i.id, &i.components)).chain(
        content
            .blocks
            .iter()
            .filter(|b| b.item)
            .map(|b| (&b.id, &b.components)),
    ) {
        let patch = component_patch(id, components)?;
        patch_components(&mut J::Obj(Vec::new()), &patch, known)
            .map_err(|e| format!("{id}: {e}"))?;
    }
    Ok(())
}

/// The components `Item.use` starts another use for, which an item with `shrink_after_ticks`
/// cannot also have.
const USE_COMPONENTS: [&str; 4] = [
    "minecraft:consumable",
    "minecraft:equippable",
    "minecraft:blocks_attacks",
    "minecraft:kinetic_weapon",
];

/// Why a creative tab cannot show a stack with `components`; `timed` when its item has
/// `shrink_after_ticks`. A stack may carry any type the game has, more than an item's own entry.
fn tab_stack_error(components: Option<&Tag>, timed: bool) -> Option<String> {
    let Some(Tag::Compound(components)) = components else {
        return None;
    };
    components.iter().find_map(|(key, value)| {
        let key = key.to_string_lossy();
        let kind = key.strip_prefix('!').unwrap_or(&key);
        let custom = horizon_protocol::item::custom::id(kind).is_some();
        if !custom && !horizon_client_core::DATA_COMPONENT_TYPES.contains(&kind) {
            return Some(format!("{kind} is not a known component type"));
        }
        if kind != key {
            return None;
        }
        if custom {
            return horizon_core::nbt::validate_component_value(value)
                .err()
                .map(|e| format!("component {key}: {e}"));
        }
        let worn_only =
            kind == "minecraft:equippable" && value.get("swappable") == Some(&Tag::Byte(0));
        (timed && USE_COMPONENTS.contains(&kind) && !worn_only)
            .then(|| format!("{kind} is a second use beside the item's shrink_after_ticks"))
    })
}

/// An item's component patch on its entry; `known` holds every type a vanilla item has, so typos fail.
/// A type no vanilla item has by default but the engine decodes (`minecraft:unbreakable`,
/// `minecraft:dyed_color`, `minecraft:base_color`...) is a real vanilla type and counts too.
fn patch_components(
    entry: &mut J,
    patch: &[(String, J)],
    known: &BTreeSet<String>,
) -> std::result::Result<(), String> {
    for (key, value) in patch {
        let kind = key.strip_prefix('!').unwrap_or(key);
        if !known.contains(kind)
            && !horizon_command::item::DECODED_COMPONENTS.contains(&kind)
            && horizon_protocol::item::custom::id(kind).is_none()
        {
            return Err(format!("{kind} is not a known component type"));
        }
        if kind == key {
            entry.set(key, value.clone());
        } else {
            entry.remove(kind);
        }
    }
    Ok(())
}

/// A declared component patch, as the overlay's JSON.
fn component_patch(
    id: &str,
    components: &BTreeMap<String, serde_json::Value>,
) -> Result<Vec<(String, J)>> {
    components
        .iter()
        .map(|(key, value)| {
            if !key.starts_with('!') && horizon_protocol::item::custom::id(key).is_some() {
                let tag = horizon_client_core::scoreboard::json_to_tag(value);
                horizon_core::nbt::validate_component_value(&tag)
                    .map_err(|error| format!("{id}: component {key}: {error}"))?;
            }
            Ok((
                key.clone(),
                serde_json::from_value(value.clone()).map_err(|error| format!("{id}: {error}"))?,
            ))
        })
        .collect()
}

fn read_json(path: &Path) -> Result<J> {
    Ok(serde_json::from_slice(&fs::read(path)?).map_err(|e| format!("{}: {e}", path.display()))?)
}

impl Plan<'_> {
    /// `entity-types.json` with a row for each mod type: its template's, so its
    /// category remains the template's (spawners and `reg.entity_types`), and so do
    /// its size and eyes unless it declares a box, with `template`, attachments and
    /// attribute bases (`MobTypes` makes the mob from it). Template values stay raw text: rewriting a float
    /// such as a zombie's `movement_speed` can come back one ulp off.
    fn entity_types_json(&self, bytes: &[u8]) -> std::result::Result<Vec<u8>, String> {
        use serde_json::value::RawValue;
        let rows: BTreeMap<String, Box<RawValue>> =
            serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        let mut out = bytes.trim_ascii_end().to_vec();
        if out.pop() != Some(b'}') {
            return Err("not an object".into());
        }
        let mut empty = rows.is_empty();
        for t in &self.entity_types {
            if rows.contains_key(&t.id) {
                continue;
            }
            let Some(row) = rows.get(&t.template) else {
                continue;
            };
            if !std::mem::take(&mut empty) {
                out.push(b',');
            }
            out.extend(serde_json::to_vec(&t.id).map_err(|e| e.to_string())?);
            out.push(b':');
            out.extend(mod_entity_row(row, t)?);
        }
        out.push(b'}');
        Ok(out)
    }

    /// `attributes.json` with the default attribute supplier of each living
    /// content type (horizon-rust/horizon#32017). The live attribute map reads
    /// this table, not the type's spawn fields in `entity-types.json`.
    fn entity_attribute_rows(&self, doc: &mut J) -> Result<()> {
        let rows = doc.at("entities").ok_or("attributes.json: no entities")?;
        if !matches!(rows, J::Obj(_)) {
            return Err("attributes.json: entities is not an object".into());
        }
        for t in self.entity_types.iter().filter(|t| t.is_living()) {
            if rows.get(&t.id).is_some() {
                continue;
            }
            let mut row = rows
                .get(&t.template)
                .filter(|row| matches!(row, J::Obj(_)))
                .cloned()
                .ok_or_else(|| format!("{}: no attribute supplier for {}", t.id, t.template))?;
            for (id, value) in &t.attributes {
                // The export stores the exact double bits, not JSON numbers.
                let base = row.get_mut(id).ok_or_else(|| {
                    format!("{}: attribute {id} is not one of {}'s", t.id, t.template)
                })?;
                *base = J::Str(format!("{:016x}", value.to_bits()));
            }
            rows.set(&t.id, row);
        }
        Ok(())
    }

    /// Which of the base's generated tables this plan changes. A table left
    /// out keeps the base root's link instead of being parsed and written.
    fn table_mask(&self, base: &Path) -> Result<TableMask> {
        let mut mask = TableMask::default();
        let blocks = !self.blocks.is_empty();
        if blocks {
            for name in [
                "facts.json",
                "gameplay-facts.json",
                "block-behaviours.json",
                "model-states.json",
                "render-definitions.json",
                "landing-definitions.json",
                "registries.json",
                "command-registries.json",
                "mob-data.json",
                "worldgen/block_flags.json",
                "worldgen/blocks/structure-blocks.json",
                "worldgen/blocks/survival-rules.json",
                "worldgen/blocks/survival-extra-definitions.json",
                "worldgen/blocks/placement-definitions.json",
                "occlusion.nbt",
                "cached-collision.nbt",
                "movement-properties.nbt",
                "worldgen/blocks/block-properties.nbt",
                "worldgen/blocks/cached-support.nbt",
                "worldgen/blocks/cached-collision.nbt",
            ] {
                mask.insert(name);
            }
        }
        // Block items generated for blocks are in `items`; a block that only
        // validates an existing `block_item`/`pick_item` still needs the table.
        if blocks
            && self
                .blocks
                .iter()
                .any(|b| b.decl.block_item.is_some() || b.decl.pick_item.is_some())
        {
            mask.insert("items.json");
        }
        if !blocks && !self.items.is_empty() && items_touch_behaviours(base, &self.items) {
            mask.insert("block-behaviours.json");
        }
        if !self.items.is_empty() {
            for name in [
                "items.json",
                "registries.json",
                "creative-inventory.json",
                "command-registries.json",
            ] {
                mask.insert(name);
            }
        }
        if !self.tabs.is_empty() {
            mask.insert("creative-inventory.json");
        }
        if !self.effects.is_empty() || !self.potions.is_empty() || !self.fluids.is_empty() {
            mask.insert("registries.json");
            mask.insert("command-registries.json");
        }
        if !self.block_entity_types.is_empty() || !self.menu_types.is_empty() {
            mask.insert("registries.json");
        }
        if !self.entity_types.is_empty() {
            mask.insert("entity-types.json");
            mask.insert("registries.json");
            mask.insert("command-registries.json");
        }
        if self.entity_types.iter().any(|t| t.is_living()) {
            mask.insert("attributes.json");
        }
        if !self.vanilla_contexts.is_empty() {
            for name in [
                "occlusion.nbt",
                "cached-collision.nbt",
                "worldgen/blocks/block-properties.nbt",
                "worldgen/blocks/cached-support.nbt",
                "worldgen/blocks/cached-collision.nbt",
            ] {
                mask.insert(name);
            }
        }
        Ok(mask)
    }
}

mod block_rules;
mod data_repair;
/// Content entity rows preserve template numbers and carry sound selections.
mod entity_sounds;
mod light_rows;
use entity_sounds::mod_entity_row;

impl<'a> Plan<'a> {
    #[cfg(test)]
    fn new(base: &Path, mods: &'a [ContentMod]) -> Result<Self> {
        Self::new_owned(base, mods, &mut None)
    }

    /// [`Plan::new`], with an error in one mod's declarations wrapped in a
    /// [`ContentModRefused`] naming that mod.
    fn of_mods(base: &Path, mods: &'a [ContentMod]) -> Result<Self> {
        let mut owner = None;
        Self::new_owned(base, mods, &mut owner).map_err(|error| match owner {
            Some(id) => ContentModRefused {
                id: id.to_owned(),
                error,
            }
            .into(),
            None => error,
        })
    }

    /// `owner` is the mod whose declarations are being read when an error returns.
    fn new_owned(base: &Path, mods: &'a [ContentMod], owner: &mut Option<&'a str>) -> Result<Self> {
        let any_blocks = mods.iter().any(|m| !m.content.blocks.is_empty());
        let any_block_entity_types = mods
            .iter()
            .any(|m| !m.content.block_entity_types.is_empty());
        let any_vanilla_shapes = mods.iter().any(|m| !m.content.vanilla_shapes.is_empty());
        let any_tabs = mods.iter().any(|m| !m.content.creative_tabs.is_empty());
        let item_places_block = mods
            .iter()
            .any(|m| m.content.items.iter().any(|i| i.block.is_some()));
        let needs_facts =
            any_blocks || any_block_entity_types || any_vanilla_shapes || item_places_block;
        let vanilla_items = if any_tabs {
            match base.join("items.json").exists() {
                true => match read_json(&base.join("items.json"))? {
                    J::Obj(entries) => entries.into_iter().map(|(id, _)| id).collect(),
                    _ => return Err("items.json is not an object".into()),
                },
                false => BTreeSet::new(),
            }
        } else {
            BTreeSet::new()
        };
        let rules = if any_blocks {
            block_rules::read_template_rules(base)?
        } else {
            block_rules::TemplateRules::default()
        };
        let facts_doc = if needs_facts {
            Some(read_json(&base.join("facts.json"))?)
        } else {
            None
        };
        let empty_facts = J::Obj(Vec::new());
        let facts = facts_doc.as_ref().unwrap_or(&empty_facts);
        let names: Vec<String> = if needs_facts {
            match facts.get("states") {
                Some(J::Arr(states)) => states
                    .iter()
                    .map(|s| match s {
                        J::Arr(row) => match row.first() {
                            Some(J::Str(name)) => Ok(name.clone()),
                            _ => Err("facts.json: a state without a name"),
                        },
                        _ => Err("facts.json: a state that is not a row"),
                    })
                    .collect::<std::result::Result<_, _>>()?,
                _ => return Err("facts.json: no states".into()),
            }
        } else {
            Vec::new()
        };
        let defaults: BTreeMap<String, u32> = if needs_facts {
            match facts.get("defaults") {
                Some(J::Obj(o)) => o
                    .iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_u32()?)))
                    .collect(),
                _ => return Err("facts.json: no defaults".into()),
            }
        } else {
            BTreeMap::new()
        };
        let range = |name: &str| -> Option<Range<u32>> {
            let start = names.iter().position(|n| n == name)?;
            let len = names[start..].iter().take_while(|n| *n == name).count();
            // A block's states are one run in registry order.
            (names[start + len..].iter().all(|n| n != name))
                .then_some(start as u32..(start + len) as u32)
        };
        let declared_ids: BTreeSet<&str> = mods
            .iter()
            .flat_map(|m| m.content.blocks.iter().map(|b| b.id.as_str()))
            .collect();
        let mut block_entity_types: Vec<(&str, &BlockEntityType)> = mods
            .iter()
            .flat_map(|m| {
                m.content
                    .block_entity_types
                    .iter()
                    .map(move |kind| (m.id.as_str(), kind))
            })
            .collect();
        block_entity_types.sort_by(|(_, a), (_, b)| a.id.cmp(&b.id));
        let mut block_entity_factories = BTreeMap::new();
        if !block_entity_types.is_empty() {
            let registry = read_json(&base.join("registries.json"))?;
            let Some(J::Obj(entries)) = registry
                .get("minecraft:block_entity_type")
                .and_then(|r| r.get("entries"))
            else {
                return Err("no minecraft:block_entity_type entries".into());
            };
            let mut ids: BTreeSet<&str> = entries.iter().map(|(id, _)| id.as_str()).collect();
            for (mod_id, kind) in &block_entity_types {
                *owner = Some(mod_id);
                if kind.id.starts_with("minecraft:") {
                    return Err(ReservedBlockEntityNamespace {
                        kind: kind.id.clone(),
                    }
                    .into());
                }
                if !ids.insert(&kind.id) {
                    return Err(format!("block entity type {} is already declared", kind.id).into());
                }
                for block in &kind.blocks {
                    let water_cauldron = block == crate::block_entity_types::WATER_CAULDRON
                        && crate::lan::chunks::block_entity_type(block).is_none();
                    if block.starts_with("minecraft:") && !water_cauldron {
                        return Err(format!(
                            "mod {mod_id}: block entity type {} cannot own vanilla block {block}",
                            kind.id
                        )
                        .into());
                    }
                    if !declared_ids.contains(block.as_str())
                        && !(water_cauldron && defaults.contains_key(block))
                    {
                        return Err(format!(
                            "block entity type {}: {block} is not a block",
                            kind.id
                        )
                        .into());
                    }
                    if let Some(previous) =
                        block_entity_factories.insert(block.as_str(), kind.id.as_str())
                    {
                        return Err(format!(
                            "block {block} belongs to both block entity types {previous} and {}",
                            kind.id
                        )
                        .into());
                    }
                }
            }
            *owner = None;
        }
        let mut blocks = Vec::new();
        let mut next = names.len() as u32;
        let mut sorted: Vec<&ContentMod> = mods.iter().collect();
        sorted.sort_by(|a, b| a.id.cmp(&b.id));
        let mut wanted_sounds = Vec::new();
        for m in &sorted {
            *owner = Some(&m.id);
            let mut declared: Vec<&Block> = m.content.blocks.iter().collect();
            declared.sort_by(|a, b| a.id.cmp(&b.id));
            for decl in declared {
                let base_block = match decl.base_block.as_deref() {
                    Some(base) if defaults.contains_key(base) || declared_ids.contains(base) => {
                        Some(KnownBlock(base))
                    }
                    Some(base) => {
                        return Err(UnknownBaseBlock {
                            block: decl.id.clone(),
                            base: base.to_owned(),
                        }
                        .into());
                    }
                    None => None,
                };
                if defaults.contains_key(&decl.id) {
                    return Err(format!("{}: {} is already a block", m.id, decl.id).into());
                }
                let states = range(&decl.template).ok_or_else(|| {
                    format!("{}: template {} is not a block", decl.id, decl.template)
                })?;
                let pipe_shapes = if let Some(size) = decl.thickness {
                    let Some(J::Arr(rows)) = facts.get("states") else {
                        unreachable!()
                    };
                    let shapes = states.clone().map(|id| {
                        let props = match &rows[id as usize] {
                            J::Arr(row) => row.get(4).and_then(|p| p.get("properties")),
                            _ => None,
                        };
                        let sides = ["down", "up", "north", "south", "west", "east"]
                            .map(|k| matches!(props.and_then(|p| p.get(k)), Some(J::Str(v)) if v == "true"));
                        horizon_world::collision::pipe_shape(size.into(), sides)
                    });
                    Some(shapes.collect::<std::io::Result<_>>()?)
                } else {
                    None
                };
                let mut default = *defaults.get(&decl.template).ok_or_else(|| {
                    format!(
                        "{}: template {} has no default state",
                        decl.id, decl.template
                    )
                })?;
                let Some(J::Arr(rows)) = facts.get("states") else {
                    unreachable!()
                };
                let properties = |id: u32| -> Option<&J> {
                    let J::Arr(row) = rows.get(id as usize)? else {
                        return None;
                    };
                    row.get(4)?.get("properties")
                };
                let decl_label = match m.content.block_file(&decl.id) {
                    Some(file) => format!("{file}: {}", decl.id),
                    None => decl.id.clone(),
                };
                // Its block entity publishes its shapes, so one must stand there: a block entity
                // type's, or the one a block with a menu gets.
                if decl.shapes_from_block_entity
                    && !block_entity_factories.contains_key(decl.id.as_str())
                    && decl.menu.is_none()
                {
                    return Err(format!(
                        "{decl_label}: shapes_from_block_entity needs a block entity type that \
                         owns the block"
                    )
                    .into());
                }
                for key in decl.state_properties.keys() {
                    if properties(default).is_some_and(|p| p.get(key).is_some()) {
                        return Err(format!(
                            "{decl_label}: state property {key} is already on {}",
                            decl.template
                        )
                        .into());
                    }
                }
                let declared_waterlogged =
                    block_rules::validate_waterlogged(decl, &decl_label, &states, &rules)?;
                let combos = combinations(&decl.state_properties, &decl.default_state)
                    .map_err(|e| format!("{decl_label}: {e}"))?;
                // A `default_state` key the block itself declares is its own,
                // and `combinations` already checks that value against the
                // property. Only a key the template already has narrows which
                // of the template's states is the default, and only that needs
                // the template's own properties: a template with none (`stone`
                // has a single state) can still be given a property and have
                // it defaulted.
                let on_template = decl
                    .default_state
                    .keys()
                    .any(|key| !decl.state_properties.contains_key(key));
                if on_template {
                    let mut wanted = properties(default).cloned().ok_or_else(|| {
                        format!("{decl_label}: template default has no state properties")
                    })?;
                    for (key, value) in &decl.default_state {
                        if decl.state_properties.contains_key(key) {
                            continue;
                        }
                        if wanted.get(key).is_none() {
                            return Err(format!(
                                "{decl_label}: unknown state property {key} on {}",
                                decl.template
                            )
                            .into());
                        }
                        wanted.set(key, J::Str(value.clone()));
                    }
                    let matches: Vec<u32> = states
                        .clone()
                        .filter(|id| {
                            properties(*id).is_some_and(|p| {
                                let (J::Obj(a), J::Obj(b)) = (p, &wanted) else {
                                    return false;
                                };
                                a.len() == b.len() && b.iter().all(|(k, v)| p.get(k) == Some(v))
                            })
                        })
                        .collect();
                    if matches.len() != 1 {
                        return Err(format!(
                            "{decl_label}: default_state {:?} matches {} states of {}",
                            decl.default_state,
                            matches.len(),
                            decl.template
                        )
                        .into());
                    }
                    default = matches[0];
                }
                // The game reads a state table as vanilla's `StateDefinition` does: every
                // property, the template's and the declared ones, sorted by name, the first
                // name slowest. A declared name that sorts before the template's has to
                // interleave with them, so the states are laid out in that order.
                let declared: Vec<(String, u32)> = decl
                    .state_properties
                    .iter()
                    .map(|(name, property)| (name.clone(), property.values().len() as u32))
                    .collect();
                let order = block_order(&states, properties, &declared, combos.len() as u32);
                let resolve = |spec: &BlockShapes| {
                    resolve_shapes(spec, &decl.id, &states, &order, &combos, properties)
                };
                let shapes = if let Some(spec) = &decl.shapes {
                    Some(resolve(spec)?)
                } else {
                    pipe_shapes.map(|shapes: Vec<VoxelShape>| {
                        order
                            .iter()
                            .map(|&(state, _)| shapes[state as usize].clone())
                            .collect()
                    })
                };
                let collision_shapes = decl.collision_shapes.as_ref().map(resolve).transpose()?;
                let mut has_fluid = Vec::new();
                if shapes.is_some() {
                    for &(state, combo) in &order {
                        let J::Arr(row) = &rows[(states.start + state) as usize] else {
                            unreachable!()
                        };
                        // facts.json exports !BlockState.getFluidState().isEmpty(),
                        // including water in bubble columns and aquatic plants.
                        let Some(J::Bool(fluid)) = row.get(2) else {
                            return Err("facts.json: a state without a fluid flag".into());
                        };
                        has_fluid.push(
                            *fluid
                                || combos[combo as usize]
                                    .iter()
                                    .any(|(name, value)| name == "waterlogged" && value == "true"),
                        );
                    }
                }
                let mut context_shapes = BTreeMap::new();
                for (channel, specs) in [
                    ("outline", &decl.outline_context_shapes),
                    ("collision", &decl.collision_context_shapes),
                ] {
                    for (kind, spec) in specs {
                        context_shapes.insert(format!("{channel}_{}", kind.name()), resolve(spec)?);
                    }
                }
                // A shulker box's outline follows its lid, but one the mod gives stays as given.
                if let (Some(_), Some(shapes)) = (&decl.shapes, &shapes)
                    && decl.template.ends_with("shulker_box")
                {
                    for kind in ["item", "player", "living", "other"] {
                        context_shapes
                            .entry(format!("outline_{kind}"))
                            .or_insert_with(|| shapes.clone());
                    }
                }
                if let Some(spec) = &decl.interaction_shapes {
                    context_shapes.insert("interaction".into(), resolve(spec)?);
                }
                let state_light = decl
                    .state_light
                    .as_ref()
                    .map(|spec| {
                        resolve_state_values(spec, &decl.id, &states, &order, &combos, properties)
                            .map(|values| values.into_iter().copied().collect())
                    })
                    .transpose()?;
                // The lookup from (template state, combination) to the state's row.
                let mut rows = vec![0; order.len()];
                for (position, &(state, combo)) in order.iter().enumerate() {
                    rows[state as usize * combos.len() + combo as usize] = position as u32;
                }
                let mut rename = Rename::new(&decl.template, &decl.id);
                rename.first = next;
                rename.fanout = combos.len() as u32;
                rename.rows = rows;
                let count =
                    u32::try_from(states.len() as u64 * combos.len() as u64).unwrap_or(u32::MAX);
                next = next.saturating_add(count);
                rename.states = states;
                if let Some(s) = &decl.properties.sounds {
                    if !defaults.contains_key(s) {
                        return Err(format!("{}: sounds {s} is not a block", decl.id).into());
                    }
                    wanted_sounds.push(s.clone());
                }
                let (force_solid_on, force_solid_off) = rules
                    .solid_flags
                    .get(&decl.template)
                    .copied()
                    .unwrap_or((false, false));
                blocks.push(NewBlock {
                    decl,
                    base_block,
                    rename,
                    item: None,
                    shapes,
                    collision_shapes,
                    has_fluid,
                    skylight: rules
                        .skylight_rules
                        .get(&decl.template)
                        .copied()
                        .unwrap_or(SkylightRule::Shape),
                    custom_dampening: rules.custom_dampening.contains(&decl.template),
                    context_shapes,
                    state_light,
                    default,
                    combos,
                    order,
                    wall_of: None,
                    force_solid_on,
                    force_solid_off,
                    declared_waterlogged,
                });
            }
        }
        *owner = None;
        // Wall forms inherit the paired block's item, even when their template has no item.
        // `Content` already checked that the blocks belong to the same mod.
        let pairs: Vec<_> = blocks
            .iter()
            .filter_map(|b| Some((b.decl.wall_block.clone()?, b.decl.id.clone())))
            .collect();
        for (wall, primary) in pairs {
            if let Some(block) = blocks.iter_mut().find(|b| b.decl.id == wall) {
                block.wall_of = Some(primary);
            }
        }
        if next > MAX_STATES {
            let mut by_mod: BTreeMap<&str, u32> = BTreeMap::new();
            for b in &blocks {
                *by_mod
                    .entry(&b.decl.id[..b.decl.id.find(':').unwrap_or(0)])
                    .or_default() += (b.rename.states.len() as u32).saturating_mul(b.rename.fanout);
            }
            let list: Vec<String> = by_mod.iter().map(|(m, n)| format!("{m} {n}")).collect();
            return Err(format!(
                "{next} block states, more than the {MAX_STATES} a world can hold ({} in the game; \
                 the mods: {})",
                names.len(),
                list.join(", ")
            )
            .into());
        }
        // Block items copy the template block's item.
        let gameplay = if blocks.is_empty() {
            None
        } else {
            Some(read_json(&base.join("gameplay-facts.json"))?)
        };
        let rows: &[J] = match &gameplay {
            Some(gameplay) => match gameplay.get("states") {
                Some(J::Arr(rows)) if rows.len() == names.len() => rows,
                _ => return Err("gameplay-facts.json does not match facts.json".into()),
            },
            None => &[],
        };
        let mut sounds = BTreeMap::new();
        for s in wanted_sounds {
            let row = &rows[defaults[&s] as usize];
            sounds.insert(s, row.get("sound").cloned().unwrap_or(J::Null));
        }
        let mut items = Vec::new();
        for b in &mut blocks {
            let row = &rows[b.rename.states.start as usize];
            b.item = match row.get("item") {
                Some(J::Str(i)) if i != "minecraft:air" => Some(i.clone()),
                _ => None,
            };
            if b.decl.item {
                let item = b.item.as_deref().ok_or_else(|| {
                    format!("{}: template {} has no item", b.decl.id, b.decl.template)
                })?;
                items.push(NewItem {
                    rename: Rename::new(item, &b.decl.id),
                    own_item_name: b.decl.own_item_name,
                    max_stack_size: None,
                    rarity: None,
                    components: component_patch(&b.decl.id, &b.decl.components)?,
                    crafting_remainder: None,
                    block: None,
                    arm_pose: None,
                    shrink_after_ticks: None,
                    wall_pair: b.decl.wall_block.as_ref().map(|wall| {
                        let hanging_sign = b.decl.template.ends_with("_hanging_sign");
                        let attachment = if hanging_sign
                            || b.decl.attachment_direction.as_deref() == Some("up")
                        {
                            "UP"
                        } else {
                            "DOWN"
                        };
                        (wall.clone(), attachment, hanging_sign)
                    }),
                    generated_block: Some(b.decl.id.clone()),
                    template: None,
                });
            }
        }
        for m in &sorted {
            *owner = Some(&m.id);
            for i in &m.content.items {
                if let Some(block) = &i.block
                    && !defaults.contains_key(block)
                    && !blocks.iter().any(|b| b.decl.id == *block)
                {
                    return Err(format!("{}: block {block:?} is not a block", i.id).into());
                }
                items.push(NewItem {
                    rename: Rename::new(&i.template, &i.id),
                    own_item_name: false,
                    max_stack_size: i.max_stack_size,
                    rarity: i.rarity,
                    components: component_patch(&i.id, &i.components)?,
                    crafting_remainder: i.crafting_remainder.clone(),
                    block: i.block.clone(),
                    arm_pose: i.arm_pose,
                    shrink_after_ticks: i.shrink_after_ticks,
                    wall_pair: None,
                    generated_block: None,
                    template: i.block.is_none().then(|| i.template.clone()),
                });
            }
        }
        *owner = None;
        // Block items and standalone items share the same registry. Sort
        // them together by mod ID and entry name before assigning IDs.
        items.sort_by(|a, b| a.rename.to.cmp(&b.rename.to));
        let mut tabs: Vec<_> = sorted
            .iter()
            .flat_map(|m| &m.content.creative_tabs)
            .collect();
        sort_creative_tabs(&mut tabs)?;
        let mut tabs: Vec<CreativeTab> = tabs.into_iter().cloned().collect();
        let mut tab_warnings = Vec::new();
        for tab in &mut tabs {
            let owner = (sorted.iter())
                .find(|m| m.content.creative_tabs.iter().any(|t| t.id == tab.id))
                .map_or("", |m| m.id.as_str());
            let error = |id: &str, components: &Option<Tag>| {
                let timed =
                    (items.iter()).any(|i| i.rename.to == id && i.shrink_after_ticks.is_some());
                tab_stack_error(components.as_ref(), timed)
            };
            if let Some(e) = error(&tab.icon, &tab.icon_components) {
                tab_warnings.push(format!(
                    "mod {owner}: creative tab {}: icon {} shown without its components: {e}",
                    tab.id, tab.icon
                ));
                tab.icon_components = None;
            }
            let mut index = 0;
            tab.items.retain(|item| {
                let e = error(&item.id, &item.components);
                if let Some(e) = &e {
                    tab_warnings.push(format!(
                        "mod {owner}: creative tab {}: items[{index}] {} left out: {e}",
                        tab.id, item.id
                    ));
                }
                index += 1;
                e.is_none()
            });
        }
        let effects = mob_effects(mods);
        let mut stew_effects = BTreeMap::new();
        if blocks
            .iter()
            .any(|b| !b.decl.suspicious_stew_effects.is_empty())
        {
            let mut known_effects: BTreeSet<String> =
                effects.iter().map(|e| e.id.clone()).collect();
            if base.join("registries.json").exists() {
                let registry = read_json(&base.join("registries.json"))?;
                if let Some(J::Obj(entries)) = registry
                    .get("minecraft:mob_effect")
                    .and_then(|r| r.get("entries"))
                {
                    known_effects.extend(entries.iter().map(|(id, _)| id.clone()));
                }
            }
            for b in &blocks {
                if b.decl.suspicious_stew_effects.is_empty() {
                    continue;
                }
                let mut resolved = Vec::with_capacity(b.decl.suspicious_stew_effects.len());
                for entry in &b.decl.suspicious_stew_effects {
                    let id = if entry.id.contains(':') {
                        entry.id.clone()
                    } else {
                        format!("minecraft:{}", entry.id)
                    };
                    if !known_effects.contains(&id) {
                        return Err(format!(
                            "{}: suspicious_stew_effects references unknown mob effect {:?}",
                            b.decl.id, entry.id
                        )
                        .into());
                    }
                    resolved.push((id, entry.duration));
                }
                stew_effects.insert(b.decl.id.clone(), resolved);
            }
        }
        let lang = lang_names::for_mods(&sorted);
        let (vanilla_contexts, mut warnings) = if any_vanilla_shapes {
            vanilla_contexts(base, &sorted, facts, &range)?
        } else {
            (VanillaContexts::new(), Vec::new())
        };
        warnings.extend(tab_warnings);
        Ok(Plan {
            blocks,
            items,
            vanilla_items,
            effects,
            potions: potions(mods),
            fluids: fluids(mods),
            entity_types: entity_types(mods),
            block_entity_types: block_entity_types
                .into_iter()
                .map(|(_, kind)| kind)
                .collect(),
            block_entity_factories,
            menu_types: menu_types(mods),
            vanilla_contexts,
            warnings,
            states: names.len(),
            defaults,
            sounds,
            tabs,
            names: lang,
            stew_effects,
        })
    }

    /// What moves in a new block's copies of its template's rows: the
    /// block, and the template's item when it has another name.
    fn renames(&self, b: &NewBlock) -> Vec<Rename> {
        let mut out = vec![b.rename.clone()];
        let own = b.decl.item.then_some(b.decl.id.as_str());
        if let Some(item) = b.item.as_deref().filter(|i| *i != b.decl.template)
            && let Some(to) = own.or(b.wall_of.as_deref())
        {
            out.push(Rename::new(item, to));
        }
        out
    }

    /// Appends each new block's copies of the template's states to `list`;
    /// `gameplay` rows get their index and the declared overrides.
    fn states(&self, list: &mut Vec<J>, ids: bool, gameplay: bool) -> Result<()> {
        if list.len() != self.states {
            return Err(format!("{} states, not {}", list.len(), self.states).into());
        }
        for b in &self.blocks {
            let renames = self.renames(b);
            // One row per template state per combination the block declares,
            // so its states stay one run in registry order.
            for (next, (id, combo)) in (b.rename.first..).zip(b.state_combinations()) {
                let state_index = (next - b.rename.first) as usize;
                let mut row = list[id as usize].clone();
                for r in &renames {
                    row.rename(r, ids);
                }
                if !combo.is_empty() {
                    set_state_properties(&mut row, combo);
                }
                if gameplay {
                    row.set("id", J::Num(next.into()));
                    if let Some(item) = b.item_row() {
                        row.set("item", J::Str(item.into()));
                    }
                    if let Some(item) = &b.decl.pick_item {
                        row.set("pick_item", J::Str(item.clone()));
                    }
                    self.override_gameplay(b, state_index, combo, &mut row);
                    if let Some(shapes) = &b.shapes {
                        let shape = &shapes[state_index];
                        let boxes = shape
                            .boxes()
                            .iter()
                            .map(|b| {
                                J::Arr(
                                    [
                                        b.min(Axis::X),
                                        b.min(Axis::Y),
                                        b.min(Axis::Z),
                                        b.max(Axis::X),
                                        b.max(Axis::Y),
                                        b.max(Axis::Z),
                                    ]
                                    .into_iter()
                                    .map(J::f64)
                                    .collect(),
                                )
                            })
                            .collect();
                        // BlockState.initCache and BlockBehaviour.getLightDampening:
                        // the declared outline is the block's occlusion shape.
                        let full = !shape.join_is_not_empty(&VoxelShape::block(), ShapeOp::XOR)?;
                        let can_occlude = matches!(row.get("can_occlude"), Some(J::Bool(true)));
                        let solid = can_occlude && full;
                        let down = match b.skylight {
                            SkylightRule::Shape => !full && !b.has_fluid[state_index],
                            SkylightRule::Fluid => !b.has_fluid[state_index],
                            SkylightRule::Template => {
                                matches!(row.get("skylight_down"), Some(J::Bool(true)))
                            }
                        };
                        // A partial outline needs directional light occlusion even
                        // when its full-cube template bypasses shape checks. Keep
                        // the template's participation for special full shapes.
                        let shape_occlusion = can_occlude
                            && (!full || matches!(row.get("shape_occlusion"), Some(J::Bool(true))));
                        row.set("shape_occlusion", J::Bool(shape_occlusion));
                        row.set("solid_render", J::Bool(solid));
                        row.set("skylight_down", J::Bool(down));
                        if !b.custom_dampening {
                            row.set(
                                "dampening",
                                J::Num(
                                    (if solid {
                                        15
                                    } else if down {
                                        0
                                    } else {
                                        1
                                    })
                                    .into(),
                                ),
                            );
                        }
                        row.set("outline", J::Arr(boxes));
                        row.set("outline_edges", J::Arr(shape_edges(shape)));
                    }
                    if b.decl.collides_as_scaffolding() {
                        row.set("full_collision", J::Bool(false));
                    } else if let Some(shapes) = b.collision_shapes.as_ref().or(b.shapes.as_ref()) {
                        let shape = &shapes[state_index];
                        row.set(
                            "full_collision",
                            J::Bool(!shape.join_is_not_empty(&VoxelShape::block(), ShapeOp::XOR)?),
                        );
                    }
                }
                list.push(row);
            }
        }
        Ok(())
    }

    /// The declared properties, on a gameplay row.
    fn override_gameplay(
        &self,
        b: &NewBlock,
        state_index: usize,
        combo: &[(String, String)],
        row: &mut J,
    ) {
        let p = &b.decl.properties;
        if let Some(ticks) = &p.random_ticks {
            row.set("random_ticks", J::Bool(ticks.applies(combo)));
        }
        if p.destroy_overlay == Some(false) {
            row.set("no_destroy_overlay", J::Bool(true));
        }
        if let Some(v) = p.ignited_by_lava {
            row.set("ignited_by_lava", J::Bool(v));
        }
        if let Some(v) = p.replaceable {
            row.set("replaceable", J::Bool(v));
        }
        if let Some(shape) = p.render_shape {
            row.set("render_shape", J::Str(shape.name().into()));
        }
        if let Some(reaction) = p.push_reaction {
            row.set("push", J::Str(reaction.name().into()));
        }
        // `noOcclusion`: a block that can't occlude is never a solid render either, and a solid
        // render's full light dampening becomes a non-solid block's (`getLightDampening`: 0 when
        // skylight passes down, else 1, as for leaves and spawners).
        if p.occludes == Some(false) {
            let solid = matches!(row.get("solid_render"), Some(J::Bool(true)));
            if solid {
                let down = matches!(row.get("skylight_down"), Some(J::Bool(true)));
                row.set("dampening", J::Num(i64::from(!down).into()));
            }
            row.set("can_occlude", J::Bool(false));
            row.set("solid_render", J::Bool(false));
        }
        if let Some(v) = p.hardness {
            row.set("hardness", J::f64(v as f64));
        }
        if let Some(v) = p.explosion_resistance {
            row.set("explosion_resistance", J::f64(v as f64));
        }
        light_rows::override_light(b, state_index, row);
        if let Some(v) = p.requires_tool {
            row.set("requires_tool", J::Bool(v));
        }
        if let Some(v) = p.friction {
            row.set("friction", J::f64(v as f64));
        }
        if let Some(v) = p.map_color {
            let col = if v == 0 { 0 } else { MAP_COLORS[v as usize] };
            row.set("map_color", J::Num(col.into()));
        }
        if let Some(s) = &p.sounds {
            row.set("sound", self.sounds[s].clone());
        }
    }

    /// Adds each new block's copy of the template's entry to a map by name.
    fn names(&self, map: &mut J, ids: bool) {
        for b in &self.blocks {
            if let Some(v) = map.get(&b.decl.template) {
                let mut v = v.clone();
                for r in &self.renames(b) {
                    v.rename(r, ids);
                }
                map.set(&b.decl.id, v);
            }
        }
    }

    /// Adds each new item's copy of its template's entry to a map by name;
    /// `components` applies the overrides (items.json).
    fn items(&self, map: &mut J, components: bool) -> Result<()> {
        let known = if components {
            component_types(map)
        } else {
            BTreeSet::new()
        };
        for i in &self.items {
            if !components && let Some(block) = &i.block {
                map.set(
                    &i.rename.to,
                    J::Obj(vec![
                        (
                            "class".into(),
                            J::Arr(vec![J::Str("BlockItem".into()), J::Str("Item".into())]),
                        ),
                        (
                            "fields".into(),
                            J::Obj(vec![("block".into(), J::Str(block.clone()))]),
                        ),
                    ]),
                );
                continue;
            }
            if !components && let Some((wall, attachment, hanging_sign)) = &i.wall_pair {
                let mut classes = vec![
                    J::Str("StandingAndWallBlockItem".into()),
                    J::Str("BlockItem".into()),
                    J::Str("Item".into()),
                ];
                if *hanging_sign {
                    classes.insert(0, J::Str("HangingSignItem".into()));
                }
                if let Some(J::Arr(template_classes)) =
                    map.get(&i.rename.from).and_then(|v| v.get("class"))
                    && template_classes
                        .iter()
                        .any(|v| matches!(v, J::Str(name) if name == "GameMasterBlockItem"))
                {
                    classes.insert(0, J::Str("GameMasterBlockItem".into()));
                }
                map.set(
                    &i.rename.to,
                    J::Obj(vec![
                        ("class".into(), J::Arr(classes)),
                        (
                            "fields".into(),
                            J::Obj(vec![
                                ("block".into(), J::Str(i.rename.to.clone())),
                                ("wallBlock".into(), J::Str(wall.clone())),
                                ("attachmentDirection".into(), J::Str((*attachment).into())),
                            ]),
                        ),
                    ]),
                );
                continue;
            }
            let Some(v) = map.get(&i.rename.from) else {
                continue;
            };
            let mut v = v.clone();
            // A template and its dispense behavior may share an id (e.g. TNT).
            // The holder names a separate registry, so renaming the item must leave it alone.
            let behavior = v.get("minecraft:dispense_behavior").cloned();
            v.rename(&i.rename, false);
            if let Some(mut behavior) = behavior {
                // A mod's ordinary BlockItem does not inherit the special placement
                // of a shulker box. An explicit component patch below still wins.
                if matches!(&behavior, J::Str(id) if id == "minecraft:shulker_box") {
                    behavior = J::Str("minecraft:default".into());
                }
                v.set("minecraft:dispense_behavior", behavior);
            }
            // A generated `BlockItem` points at its own mod block in `block-behaviours.json`,
            // even when its template shares an item whose `fields.block` named another block.
            if !components
                && let Some(block) = &i.generated_block
                && matches!(v.get("class"), Some(J::Arr(classes)) if classes.iter().any(|c| matches!(c, J::Str(name) if name == "BlockItem")))
            {
                let mut fields = v
                    .get("fields")
                    .cloned()
                    .unwrap_or(J::Obj(Default::default()));
                fields.set("block", J::Str(block.clone()));
                v.set("fields", fields);
            }
            if components {
                if i.own_item_name {
                    let key = i.rename.to.replacen(':', ".", 1).replace('/', ".");
                    v.set(
                        "minecraft:item_name",
                        J::Obj(vec![("translate".into(), J::Str(format!("item.{key}")))]),
                    );
                }
                if let Some(n) = i.max_stack_size {
                    v.set("minecraft:max_stack_size", J::Num(n.into()));
                }
                if let Some(r) = i.rarity {
                    let r = match r {
                        Rarity::Common => "common",
                        Rarity::Uncommon => "uncommon",
                        Rarity::Rare => "rare",
                        Rarity::Epic => "epic",
                    };
                    v.set("minecraft:rarity", J::Str(r.into()));
                }
                patch_components(&mut v, &i.components, &known)
                    .map_err(|e| format!("{}: {e}", i.rename.to))?;
            }
            map.set(&i.rename.to, v);
        }
        if components {
            for b in &self.blocks {
                for (key, item) in [
                    ("block_item", &b.decl.block_item),
                    ("pick_item", &b.decl.pick_item),
                ] {
                    if let Some(item) = item
                        && map.get(item).is_none()
                    {
                        return Err(format!("{}: {key} {item:?} is not an item", b.decl.id).into());
                    }
                }
            }
            for i in &self.items {
                if let Some(rest) = &i.crafting_remainder
                    && map.get(rest).is_none()
                {
                    return Err(format!(
                        "{}: crafting_remainder {rest:?} is not an item",
                        i.rename.to
                    )
                    .into());
                }
            }
        }
        Ok(())
    }

    /// One JSON table, rewritten.
    fn json(&self, name: &str, doc: &mut J) -> Result<()> {
        let states = |doc: &mut J, path: &str, ids: bool, gameplay: bool| -> Result<()> {
            match doc.at(path) {
                Some(J::Arr(a)) => self.states(a, ids, gameplay),
                _ => Err(format!("no list at /{path}").into()),
            }
        };
        match name {
            "attributes.json" => self.entity_attribute_rows(doc)?,
            "facts.json" => {
                states(doc, "states", false, false)?;
                block_rules::patch_facts(&self.blocks, doc);
                let defaults = doc.at("defaults").ok_or("no defaults")?;
                for b in &self.blocks {
                    let default = b.default;
                    let id = b.rename.id(default).ok_or("a default outside its block")?;
                    defaults.set(&b.decl.id, J::Num(id.into()));
                }
                let template = |b: &NewBlock| (b.decl.id.clone(), J::Str(b.decl.template.clone()));
                let templates = self.blocks.iter().map(template).collect();
                doc.set("templates", J::Obj(templates));
            }
            "gameplay-facts.json" => states(doc, "states", false, true)?,
            "creative-inventory.json" => self.creative_tabs(doc)?,
            "block-behaviours.json" => {
                // Item-only copies rewrite items without adding blocks; their plan did not load
                // facts (states == 0), so base state rows are neither checked nor rewritten.
                if !self.blocks.is_empty() || self.states != 0 {
                    states(doc, "states", false, false)?;
                }
                block_rules::patch_behaviours_states(&self.blocks, doc)?;
                if let Some(J::Arr(state_rows)) = doc.at("states") {
                    for b in &self.blocks {
                        let Some(instrument) = b.decl.properties.instrument else {
                            continue;
                        };
                        let first = b.rename.first as usize;
                        for row in &mut state_rows[first..first + b.order.len()] {
                            let J::Arr(cols) = row else {
                                return Err("behaviour state row is not an array".into());
                            };
                            if cols.len() <= 8 {
                                cols.resize(9, J::Null);
                            }
                            cols[8] = J::Str(instrument.name().into());
                        }
                    }
                }
                let Some(J::Arr(blocks)) = doc.at("blocks") else {
                    return Err("no blocks".into());
                };
                for b in &self.blocks {
                    let template = blocks.iter().find(
                        |x| matches!(x.get("name"), Some(J::Str(n)) if *n == b.decl.template),
                    );
                    if let Some(mut v) = template.cloned() {
                        for r in &self.renames(b) {
                            v.rename(r, false);
                        }
                        if let Some(item) = b.item_row() {
                            v.set("item", J::Str(item.into()));
                        }
                        // `SignBlock.getWoodType`: the wood's name is what
                        // the editor reads of it.
                        if let Some(wood) = &b.decl.wood_type
                            && let Some(name) = v.at("fields/type/name")
                        {
                            *name = J::Str(wood.clone());
                        }
                        // `new FenceGateBlock(woodType, ..)`: the gate's own sounds replace its wood's.
                        if let Some(fields) = v.at("fields/type") {
                            if let Some(sound) = &b.decl.open_sound {
                                fields.set("fenceGateOpen", J::Str(sound.clone()));
                            }
                            if let Some(sound) = &b.decl.close_sound {
                                fields.set("fenceGateClose", J::Str(sound.clone()));
                            }
                        }
                        // `createDefaultSignText`: the colour and glow a new sign's text starts with.
                        if (b.decl.sign_text_color.is_some() || b.decl.sign_text_glow.is_some())
                            && let Some(fields) = v.at("fields")
                        {
                            let color = b.decl.sign_text_color.as_deref().unwrap_or("black");
                            let id = horizon_mod_package::content::DYE_COLORS
                                .iter()
                                .position(|name| *name == color)
                                .unwrap_or_default();
                            fields.set("sign_text_color", J::Num((id as u64).into()));
                            fields.set(
                                "sign_text_glow",
                                J::Bool(b.decl.sign_text_glow.unwrap_or(false)),
                            );
                        }
                        if let Some(base) = &b.base_block {
                            let field = v
                                .at("fields/baseBlock")
                                .ok_or("farmland template has no base block")?;
                            *field = J::Str(base.0.to_owned());
                        }
                        // A connecting block: the chorus plant's PipeBlock
                        // without its rules, joining the declared tag.
                        if let Some(tag) = &b.decl.connects_to {
                            let classes = ["PipeBlock", "Block"].map(|c| J::Str(c.into()));
                            v.set("class", J::Arr(classes.into()));
                            let mut fields = v
                                .get("fields")
                                .cloned()
                                .unwrap_or(J::Obj(Default::default()));
                            fields.set("connectsTo", J::Str(tag.clone()));
                            v.set("fields", fields);
                        }
                        block_rules::patch_behaviours_block(b, &mut v);
                        blocks.push(v);
                    }
                }
                for head in &self.blocks {
                    let Some(family) = &head.decl.growing_plant else {
                        continue;
                    };
                    for id in [&family.head, &family.body] {
                        let row = blocks
                            .iter_mut()
                            .find(|row| matches!(row.get("name"), Some(J::Str(name)) if name == id))
                            .ok_or("growing-plant family has no block-behaviour row")?;
                        let mut fields = row
                            .get("fields")
                            .cloned()
                            .unwrap_or(J::Obj(Default::default()));
                        fields.set("growingPlantHead", J::Str(family.head.clone()));
                        fields.set("growingPlantBody", J::Str(family.body.clone()));
                        fields.set("growingPlantKelp", J::Bool(family.kelp));
                        fields.set(
                            "growthDirection",
                            J::Str(family.direction_name().to_ascii_uppercase()),
                        );
                        row.set("fields", fields);
                    }
                }
                self.items(doc.at("items").ok_or("no items")?, false)?;
                for odds in ["fire/burnOdds", "fire/igniteOdds"] {
                    if let Some(map) = doc.at(odds) {
                        self.names(map, false);
                    }
                }
            }
            "model-states.json" | "render-definitions.json" => {
                let model = name == "model-states.json";
                self.names(doc, !model);
                for b in &self.blocks {
                    let Some(entry) = doc.get_mut(&b.decl.id) else {
                        continue;
                    };
                    // Faces beside a block that occludes nothing are drawn (`Block.shouldRenderFace`).
                    if !model {
                        if b.decl.properties.occludes == Some(false) {
                            entry.set("can_occlude", J::Bool(false));
                        }
                        if let Some(skip) = b.decl.properties.skip_same_block_faces {
                            entry.set(
                                "rule",
                                J::Str(if skip { "same_block" } else { "never" }.into()),
                            );
                        }
                    }
                    if model && let Some(schema) = entry.get_mut("schema") {
                        for (property_name, property) in &b.decl.state_properties {
                            schema.set(
                                property_name,
                                J::Obj(vec![(
                                    "named".into(),
                                    J::Arr(
                                        property
                                            .values()
                                            .into_iter()
                                            .map(|v| J::Str(v.into()))
                                            .collect(),
                                    ),
                                )]),
                            );
                        }
                    }
                    if let Some(J::Arr(states)) = entry.get_mut("states") {
                        let template = states.clone();
                        let mut expanded = Vec::new();
                        for (index, (id, combo)) in b.state_combinations().enumerate() {
                            if model {
                                let mut state = template
                                    .get((id - b.rename.states.start) as usize)
                                    .ok_or("model states do not match the template")?
                                    .clone();
                                for (name, value) in combo {
                                    state.set(name, J::Str(value.clone()));
                                }
                                expanded.push(state);
                            } else {
                                expanded.push(J::Num((b.rename.first + index as u32).into()));
                            }
                        }
                        *states = expanded;
                    }
                }
            }
            "landing-definitions.json" => {
                self.names(doc, false);
                for b in &self.blocks {
                    if let Some(base) = &b.base_block {
                        let entry = doc
                            .get_mut(&b.decl.id)
                            .ok_or("farmland template has no landing definition")?;
                        entry.set("base", J::Str(base.0.to_owned()));
                    }
                }
            }
            "worldgen/blocks/survival-rules.json" => {
                self.names(doc, false);
                for block in &self.blocks {
                    let Some(family) = &block.decl.growing_plant else {
                        continue;
                    };
                    let rule = J::Obj(vec![
                        ("head".into(), J::Str(family.head.clone())),
                        ("body".into(), J::Str(family.body.clone())),
                        ("direction".into(), J::Str(family.direction_name().into())),
                        ("kelp".into(), J::Bool(family.kelp)),
                    ]);
                    doc.set(&family.head, rule.clone());
                    doc.set(&family.body, rule);
                }
            }
            "worldgen/blocks/placement-definitions.json" => {
                // `SimpleBlockFeature.place` dispatches by block class to
                // `DoublePlantBlock.placeAt` or `MossyCarpetBlock.placeAt`.
                // Content blocks inherit that dispatch from their template.
                for key in ["double_plants", "mossy_carpets"] {
                    if let Some(J::Arr(names)) = doc.get_mut(key) {
                        let vanilla_count = names.len();
                        for b in &self.blocks {
                            if names[..vanilla_count]
                                .iter()
                                .any(|name| name.as_str() == Some(b.decl.template.as_str()))
                            {
                                names.push(J::Str(b.decl.id.clone()));
                            }
                        }
                    }
                }
            }
            "worldgen/blocks/survival-extra-definitions.json" => {
                if let Some(map) = doc.at("ignition_odds") {
                    self.names(map, false);
                }
            }
            "items.json" => self.items(doc, true)?,
            "registries.json" => {
                // Network ids: the game and its server map items, blocks, mob
                // effects and entity types through this report, so new ones get
                // the ids after vanilla's, in plan order. Chunk packets carry
                // the declared block entity type, not its block's id.
                let new_items = self.items.iter().map(|i| i.rename.to.clone());
                let new_blocks = self.blocks.iter().map(|b| b.decl.id.clone());
                let mut registries = vec![
                    ("minecraft:item", new_items.collect::<Vec<_>>()),
                    ("minecraft:block", new_blocks.collect()),
                ];
                if !self.block_entity_types.is_empty() {
                    let new_types = self.block_entity_types.iter().map(|t| t.id.clone());
                    registries.push(("minecraft:block_entity_type", new_types.collect()));
                }
                if !self.effects.is_empty() {
                    let new_effects = self.effects.iter().map(|e| e.id.clone());
                    registries.push(("minecraft:mob_effect", new_effects.collect()));
                }
                if !self.potions.is_empty() {
                    let new_potions = self.potions.iter().map(|p| p.id.clone());
                    registries.push(("minecraft:potion", new_potions.collect()));
                }
                // Fluid tags go by these ids: a mod fluid's source, then its flowing form.
                if !self.fluids.is_empty() {
                    let new_fluids = self
                        .fluids
                        .iter()
                        .flat_map(|f| [f.id.clone(), f.flowing_id()]);
                    registries.push(("minecraft:fluid", new_fluids.collect()));
                }
                if !self.entity_types.is_empty() {
                    let new_types = self.entity_types.iter().map(|t| t.id.clone());
                    registries.push(("minecraft:entity_type", new_types.collect()));
                }
                // `ClientboundOpenScreenPacket` carries a menu type's id.
                if !self.menu_types.is_empty() {
                    let new_menus = self.menu_types.iter().map(|m| m.id.clone());
                    registries.push(("minecraft:menu", new_menus.collect()));
                }
                for (registry, names) in registries {
                    let Some(J::Obj(entries)) =
                        doc.get_mut(registry).and_then(|r| r.get_mut("entries"))
                    else {
                        return Err(format!("no {registry} entries").into());
                    };
                    let next = entries
                        .iter()
                        .filter_map(|(_, e)| match e {
                            J::Obj(o) => o.iter().find(|(k, _)| k == "protocol_id")?.1.as_u32(),
                            _ => None,
                        })
                        .max()
                        .map_or(0, |m| m + 1);
                    for (i, name) in names.into_iter().enumerate() {
                        if entries.iter().any(|(k, _)| *k == name) {
                            continue;
                        }
                        let id = J::Num((next + i as u32).into());
                        entries.push((name, J::Obj(vec![("protocol_id".into(), id)])));
                    }
                }
            }
            "command-registries.json" => {
                self.names(doc.at("blocks").ok_or("no blocks")?, false);
                let new_items = || self.items.iter().map(|i| J::Str(i.rename.to.clone()));
                let new_blocks = || self.blocks.iter().map(|b| J::Str(b.decl.id.clone()));
                let Some(J::Arr(items)) = doc.at("items") else {
                    return Err("no items".into());
                };
                items.extend(new_items());
                // The registries commands check ids against.
                if let Some(J::Arr(ids)) = doc.at("by_registry/minecraft:item/ids") {
                    ids.extend(new_items());
                }
                if let Some(J::Arr(ids)) = doc.at("by_registry/minecraft:block/ids") {
                    ids.extend(new_blocks());
                }
                // `/effect` and the mob_effect resource arguments.
                let new_effects = || self.effects.iter().map(|e| J::Str(e.id.clone()));
                if let Some(J::Arr(ids)) = doc.at("effects") {
                    ids.extend(new_effects());
                }
                if let Some(J::Arr(ids)) = doc.at("by_registry/minecraft:mob_effect/ids") {
                    ids.extend(new_effects());
                }
                // `potion_contents` in commands, and potion tags.
                if let Some(J::Arr(ids)) = doc.at("by_registry/minecraft:potion/ids") {
                    ids.extend(self.potions.iter().map(|p| J::Str(p.id.clone())));
                }
                // Fluid tag files and fluid arguments.
                if let Some(J::Arr(ids)) = doc.at("by_registry/minecraft:fluid/ids") {
                    ids.extend(
                        self.fluids
                            .iter()
                            .flat_map(|f| [J::Str(f.id.clone()), J::Str(f.flowing_id())]),
                    );
                }
                // entity type arguments and `type=` in selectors.
                let new_types = || self.entity_types.iter().map(|t| J::Str(t.id.clone()));
                if let Some(J::Arr(ids)) = doc.at("entity_types") {
                    ids.extend(new_types());
                }
                if let Some(J::Arr(ids)) = doc.at("by_registry/minecraft:entity_type/ids") {
                    ids.extend(new_types());
                }
            }
            "mob-data.json" => {
                states(doc, "states", false, false)?;
                block_rules::patch_mob_data(&self.blocks, doc);
            }
            "worldgen/block_flags.json" => {
                states(doc, "", false, false)?;
                block_rules::patch_block_flags(&self.blocks, doc);
            }
            "worldgen/blocks/structure-blocks.json" => {
                for key in ["rotate", "mirror", "full_block"] {
                    states(doc, key, true, false)?;
                }
                let added: usize = self
                    .blocks
                    .iter()
                    .map(|b| b.rename.states.len() * b.combos.len())
                    .sum();
                doc.set("states", J::Num(((self.states + added) as u64).into()));
            }
            _ => return Err("no rule for this table".into()),
        }
        Ok(())
    }

    fn declared_shapes(&self, tag: &mut Tag, collision: bool) -> Result<()> {
        let Tag::Compound(root) = tag else {
            return Err("collision table is not a compound".into());
        };
        let mut indices = Vec::new();
        let Some(Tag::List(entries)) = root.get_mut(&JavaString::from("shapes")) else {
            return Err("collision table has no shapes".into());
        };
        for block in &self.blocks {
            let shapes = if collision {
                block.collision_shapes.as_ref().or(block.shapes.as_ref())
            } else {
                block.shapes.as_ref()
            };
            if let Some(shapes) = shapes {
                let mut encoded = BTreeMap::new();
                for (offset, shape) in shapes.iter().enumerate() {
                    let id = *encoded.entry(shape_key(shape)).or_insert_with(|| {
                        entries.push(encode_shape(shape));
                        entries.len() as i32 - 1
                    });
                    indices.push((block.rename.first as usize + offset, id));
                }
            }
        }
        // Variant references live in the same checked per-state table as the defaults.
        // No runtime content scan, callback, or world-dependent registration is needed.
        let mut contexts = Vec::new();
        for block in &self.blocks {
            if block.context_shapes.is_empty() {
                continue;
            }
            let mut encoded = BTreeMap::new();
            for offset in 0..block.order.len() {
                let mut row = Compound::new();
                row.insert(
                    "state".into(),
                    Tag::Int((block.rename.first as usize + offset) as i32),
                );
                for (channel, variants) in &block.context_shapes {
                    let shape = &variants[offset];
                    let id = *encoded.entry(shape_key(shape)).or_insert_with(|| {
                        entries.push(encode_shape(shape));
                        entries.len() as i32 - 1
                    });
                    row.insert(channel.as_str().into(), Tag::Int(id));
                }
                contexts.push(Tag::Compound(row));
            }
        }
        // Vanilla states the mods give entity-context shapes (`vanilla_block_shapes`).
        let mut encoded = BTreeMap::new();
        for (state, channels) in &self.vanilla_contexts {
            let mut row = Compound::new();
            row.insert("state".into(), Tag::Int(*state as i32));
            for (channel, shape) in channels {
                let id = *encoded.entry(shape_key(shape)).or_insert_with(|| {
                    entries.push(encode_shape(shape));
                    entries.len() as i32 - 1
                });
                row.insert(channel.as_str().into(), Tag::Int(id));
            }
            contexts.push(Tag::Compound(row));
        }
        if !contexts.is_empty() {
            root.insert("context_shapes".into(), Tag::List(contexts));
        }
        if collision {
            let mut scaffolding = Vec::new();
            for block in &self.blocks {
                if block.decl.collides_as_scaffolding() {
                    for offset in 0..block.order.len() {
                        scaffolding.push((block.rename.first as usize + offset) as i32);
                    }
                }
            }
            if !scaffolding.is_empty() {
                root.insert("scaffolding_collision".into(), Tag::IntArray(scaffolding));
            }
            let mut published = Vec::new();
            for block in &self.blocks {
                if block.decl.shapes_from_block_entity {
                    for offset in 0..block.order.len() {
                        published.push((block.rename.first as usize + offset) as i32);
                    }
                }
            }
            if !published.is_empty() {
                root.insert("block_entity_shapes".into(), Tag::IntArray(published));
            }
        }
        let Some(Tag::IntArray(mapping)) = root.get_mut(&JavaString::from("cached_shapes")) else {
            return Err("collision table has no mapping".into());
        };
        for (state, id) in indices {
            mapping[state] = id;
        }
        Ok(())
    }

    /// The creative inventory (`creative-inventory.json`): each mod tab after
    /// vanilla's, ten to a page (the top row's first
    /// five columns, then the bottom row's), with only the items the game has;
    /// keep the new items in registry order for the search fallback.
    fn creative_tabs(&self, doc: &mut J) -> Result<()> {
        let Some(J::Arr(tabs)) = doc.at("tabs") else {
            return Err("no tabs".into());
        };
        let stack = |id: &str| J::Str(format!("{{count:1,id:\"{id}\"}}"));
        let stack_entry = |id: &str, components: Option<&Tag>| match components {
            None => stack(id),
            Some(components) => J::Str(format!(
                "{{count:1,id:\"{id}\",components:{}}}",
                horizon_world::snbt_text::to_snbt(components)
            )),
        };
        // Blocks' items are among `items` already.
        let new: Vec<&str> = self.items.iter().map(|i| i.rename.to.as_str()).collect();
        let known = |id: &str| new.contains(&id) || self.vanilla_items.contains(id);
        for (i, tab) in self.tabs.iter().enumerate() {
            let slot = i % 10;
            let mut row = J::Obj(Vec::new());
            row.set("id", J::Str(tab.id.clone()));
            row.set("type", J::Str("CATEGORY".into()));
            row.set(
                "row",
                J::Str(if slot < 5 { "TOP" } else { "BOTTOM" }.into()),
            );
            row.set("column", J::Num((slot % 5).into()));
            row.set("page", J::Num((1 + i / 10).into()));
            row.set("title", J::Str(tab.title.clone()));
            row.set("icon", stack_entry(&tab.icon, tab.icon_components.as_ref()));
            row.set("visible", J::Bool(true));
            let items = tab
                .items
                .iter()
                .filter(|item| known(&item.id))
                .map(|item| stack_entry(&item.id, item.components.as_ref()))
                .collect();
            row.set("items", J::Arr(items));
            tabs.push(row);
        }
        if !new.is_empty() {
            let name = |id: &str| {
                let (ns, path) = id.split_once(':').unwrap_or(("", id));
                ["item", "block"]
                    .iter()
                    .find_map(|kind| self.names.get(&format!("{kind}.{ns}.{path}")))
                    .cloned()
                    .unwrap_or_else(|| path.to_owned())
            };
            // Keep these separate from vanilla's permission-indexed Search export.
            // Only the built tabs tell us which items still need a bare stack.
            doc.set(
                "mod_items",
                J::Arr(
                    new.into_iter()
                        .map(|id| J::Arr(vec![J::Str(id.to_owned()), J::Str(name(id))]))
                        .collect(),
                ),
            );
        }
        Ok(())
    }
    /// One NBT table: `states` lists, `cached_shapes` arrays and `blocks`
    /// compounds, wherever they are.
    fn nbt(&self, tag: &mut Tag) {
        let Tag::Compound(c) = tag else {
            return;
        };
        for (key, value) in c.iter_mut() {
            match (key.to_string_lossy().as_str(), value) {
                ("states", Tag::List(list)) if list.len() == self.states => {
                    for b in &self.blocks {
                        // One row per template state per combination, the same
                        // order `states` numbers them in (`Rename::id`): a
                        // template state's combinations are one run, and the
                        // first of the run is where the template state maps.
                        for (id, combo) in b.state_combinations() {
                            let mut state = list[id as usize].clone();
                            if let Some(slot) = state.get_mut("id") {
                                *slot = Tag::String(b.decl.id.as_str().into());
                            }
                            set_nbt_properties(&mut state, combo);
                            list.push(state);
                        }
                    }
                }
                ("cached_shapes", Tag::IntArray(a)) if a.len() == self.states => {
                    for b in &self.blocks {
                        // Parallel to `states`: every combination of a template
                        // state keeps that state's shape.
                        let mut copy = vec![0; b.order.len()];
                        for (at, id) in b.rename.states.clone().enumerate() {
                            for combination in 0..b.rename.fanout {
                                copy[b.rename.row(at as u32, combination) as usize] =
                                    a[id as usize];
                            }
                        }
                        a.extend(copy);
                    }
                }
                ("blocks", Tag::Compound(map)) => {
                    for b in &self.blocks {
                        let Some(mut v) = map
                            .get(&JavaString::from(b.decl.template.as_str()))
                            .cloned()
                        else {
                            continue;
                        };
                        if let Tag::Byte(flags) = &mut v {
                            if b.decl.properties.occludes == Some(false) {
                                *flags &= !16;
                            }
                            if let Some(replaceable) = b.decl.properties.replaceable {
                                if replaceable {
                                    *flags |= 4;
                                } else {
                                    *flags &= !4;
                                }
                            }
                        }
                        if let (Some(f), Some(slot)) =
                            (b.decl.properties.friction, v.get_mut("friction"))
                        {
                            *slot = Tag::Float(f.to_bits());
                        }
                        map.insert(b.decl.id.as_str().into(), v);
                    }
                }
                (_, inner @ Tag::Compound(_)) => self.nbt(inner),
                _ => {}
            }
        }
    }
}

/// The JSON and NBT tables rewritten for new blocks and items.
const JSON_TABLES: [&str; 18] = [
    "facts.json",
    "entity-types.json",
    "attributes.json",
    "creative-inventory.json",
    "registries.json",
    "gameplay-facts.json",
    "block-behaviours.json",
    "model-states.json",
    "render-definitions.json",
    "landing-definitions.json",
    "items.json",
    "command-registries.json",
    "mob-data.json",
    "worldgen/block_flags.json",
    "worldgen/blocks/structure-blocks.json",
    "worldgen/blocks/survival-rules.json",
    "worldgen/blocks/survival-extra-definitions.json",
    "worldgen/blocks/placement-definitions.json",
];
const NBT_TABLES: [&str; 6] = [
    "occlusion.nbt",
    "cached-collision.nbt",
    "movement-properties.nbt",
    "worldgen/blocks/block-properties.nbt",
    "worldgen/blocks/cached-support.nbt",
    "worldgen/blocks/cached-collision.nbt",
];

/// Which of [`JSON_TABLES`] and [`NBT_TABLES`] a plan changes.
///
/// Tables outside the mask keep the base root's link/copy and are never read
/// or serialized.
#[derive(Clone, Copy, Debug, Default)]
struct TableMask(u32);
impl TableMask {
    fn insert(&mut self, name: &str) {
        let index = JSON_TABLES
            .iter()
            .chain(&NBT_TABLES)
            .position(|table| *table == name)
            .unwrap_or_else(|| panic!("unknown generated table {name}"));
        self.0 |= 1 << index;
    }
    fn contains(&self, name: &str) -> bool {
        JSON_TABLES
            .iter()
            .chain(&NBT_TABLES)
            .position(|table| *table == name)
            .is_some_and(|index| self.0 & (1 << index) != 0)
    }
}

/// Whether an item-only plan can change `block-behaviours.json`: an item that
/// places a block writes its own row, and an item copying a block item's
/// template renames that template's row.
fn items_touch_behaviours(base: &Path, items: &[NewItem]) -> bool {
    if items
        .iter()
        .any(|item| item.block.is_some() || item.wall_pair.is_some())
    {
        return true;
    }
    let templates: BTreeSet<&str> = items
        .iter()
        .filter(|item| item.generated_block.is_none())
        .map(|item| item.rename.from.as_str())
        .collect();
    if templates.is_empty() {
        return false;
    }
    let Ok(bytes) = fs::read(base.join("block-behaviours.json")) else {
        return false;
    };
    use serde::de::IgnoredAny;
    use serde_json::value::RawValue;
    // Only the keys of the `items` object matter; skip building the rest of the table.
    let Ok(table) = serde_json::from_slice::<BTreeMap<String, Box<RawValue>>>(&bytes) else {
        return false;
    };
    let Some(raw) = table.get("items") else {
        return false;
    };
    let Ok(bindings) = serde_json::from_str::<BTreeMap<String, IgnoredAny>>(raw.get()) else {
        return false;
    };
    templates
        .iter()
        .any(|template| bindings.contains_key(*template))
}

use horizon_items::content_namespaces::MARKER;
pub use horizon_items::content_namespaces::{namespaces, tag_namespaces};
/// Block states a world can hold. Chunk sections widen their global palette
/// past vanilla's 16 bits to fit the registry (crate::chunk::set_block_states);
/// this caps it at 20 bits, about 29 times vanilla's 35,723 states. Mods past
/// it are refused, not wrapped onto other blocks.
pub const MAX_STATES: u32 = 1 << 20;

/// Bundles of block tag files (tag id → the tag file's text).
const TAG_BUNDLES: [&str; 2] = ["block-tags.json", "worldgen/block_tags.json"];
/// The worldgen loader's bundle of biome tags.
const BIOME_TAGS: &str = "worldgen/biome_tags.json";
/// Worldgen registries a content mod may add to, and the bundle the
/// worldgen loader reads each from (id → the file's text): what structure
/// mods hold, a mod's own biomes and the carvers they name, and its own
/// terrain (`TERRAIN_KINDS`). A mod's files sit over vanilla's and below a
/// world's data packs. Vanilla's biomes and terrain are never read from mods
/// (`worldgen_entry`): they would change ordinary worlds.
const WORLDGEN_BUNDLES: [(&str, &str); 12] = [
    ("biome", BIOMES),
    ("carver", CARVERS),
    ("structure", "worldgen/structures.json"),
    ("structure_set", "worldgen/structure_sets.json"),
    ("template_pool", "worldgen/template_pools.json"),
    ("processor_list", "worldgen/processor_lists.json"),
    ("feature", "worldgen/features.json"),
    ("placed_feature", "worldgen/placed_features.json"),
    ("noise", NOISES),
    ("density_function", DENSITIES),
    ("noise_settings", "worldgen/settings.json"),
    ("world_preset", "worldgen/world_presets.json"),
];
/// The kinds that shape terrain: read from a mod's own namespaces only.
const TERRAIN_KINDS: [&str; 4] = [
    "noise",
    "density_function",
    "noise_settings",
    "world_preset",
];
const NOISES: &str = "worldgen/noises.json";
const DENSITIES: &str = "worldgen/densities.json";

/// The registry of `command-registries.json` that each bundle's ids join,
/// for the commands that suggest them (`/locate`, `/place`).
const COMMAND_REGISTRIES: [(&str, &str); 7] = [
    (BIOMES, "minecraft:worldgen/biome"),
    ("worldgen/structures.json", "minecraft:worldgen/structure"),
    (
        "worldgen/structure_sets.json",
        "minecraft:worldgen/structure_set",
    ),
    (
        "worldgen/template_pools.json",
        "minecraft:worldgen/template_pool",
    ),
    (
        "worldgen/processor_lists.json",
        "minecraft:worldgen/processor_list",
    ),
    ("worldgen/features.json", "minecraft:worldgen/feature"),
    (
        "worldgen/placed_features.json",
        "minecraft:worldgen/placed_feature",
    ),
];

/// A mod file that adds to a worldgen bundle: (bundle, id).
fn worldgen_entry(file: &str) -> Option<(&'static str, String)> {
    // `data/<ns>/worldgen/...` only: NeoForge's data maps sit deeper
    // (`data/<ns>/data_maps/worldgen/biome/`) and are no worldgen of their own.
    let (ns, rest) = file.strip_prefix("data/")?.split_once('/')?;
    let rest = rest.strip_prefix("worldgen/")?;
    let (kind, path) = rest.split_once('/')?;
    if ns == "minecraft" && (kind == "biome" || TERRAIN_KINDS.contains(&kind)) {
        return None;
    }
    let (_, bundle) = WORLDGEN_BUNDLES.iter().find(|(k, _)| *k == kind)?;
    Some((bundle, format!("{ns}:{}", path.strip_suffix(".json")?)))
}

/// A mod's own level stem, dimension type or multi-noise parameter list:
/// (registry, id). No prepared bundle holds these, so the content root keeps
/// them in `mod_layer_file`, which `worldgen_overrides_in` reads.
fn mod_layer_entry(file: &str) -> Option<(&'static str, String)> {
    let (ns, rest) = file.strip_prefix("data/")?.split_once('/')?;
    if ns == "minecraft" {
        return None;
    }
    let (bundle, path) = [
        ("dimension/", DIMENSIONS),
        ("dimension_type/", DIMENSION_TYPES),
        (
            "worldgen/multi_noise_biome_source_parameter_list/",
            MULTI_NOISE_PARAMETER_LISTS,
        ),
    ]
    .into_iter()
    .find_map(|(folder, bundle)| Some((bundle, rest.strip_prefix(folder)?)))?;
    let id = format!("{ns}:{}", path.strip_suffix(".json")?);
    // A level's id is a folder of the world.
    horizon_core::level_id::valid_level_id(&id).then_some((bundle, id))
}

/// Why a mod's worldgen file that neither `worldgen_entry` nor
/// `mod_layer_entry` takes is not read; None for any other file.
fn ignored_worldgen(file: &str) -> Option<&'static str> {
    let (ns, rest) = file.strip_prefix("data/")?.split_once('/')?;
    let worldgen = ["worldgen/", "dimension/", "dimension_type/"];
    if !rest.ends_with(".json") || !worldgen.iter().any(|folder| rest.starts_with(folder)) {
        return None;
    }
    Some(if ns == "minecraft" {
        "a mod may not change vanilla's terrain; a world's data pack may"
    } else {
        "the world generator does not read this file from mods"
    })
}

/// The text of a mod's terrain file, or why it can't be used. The world reads
/// these registries whole, so one bad file would stop every world.
fn readable_terrain(bundle: &str, bytes: Vec<u8>) -> std::result::Result<String, String> {
    let text = String::from_utf8(bytes).map_err(|e| e.to_string())?;
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let preset = value["preset"].as_str().unwrap_or_default();
    let preset = horizon_core::identifier::parse_or_keep(preset);
    let known = ["minecraft:overworld", "minecraft:nether"].contains(&preset.as_str());
    if bundle == MULTI_NOISE_PARAMETER_LISTS && !known {
        return Err(format!("unknown preset {preset:?}"));
    }
    Ok(text)
}

/// A mod's noises and density functions: (bundle, id, text).
type Terrain = Vec<(&'static str, String, String)>;

/// The other mod that owns the namespace of `m`'s terrain `file`. A package's own files are held
/// to its namespaces, but a jar it carries may hold any.
fn terrain_owner<'a>(mods: &'a [ContentMod], m: &ContentMod, file: &str) -> Option<&'a str> {
    let namespace = file.split('/').nth(1)?;
    let owns = |m: &ContentMod| m.content.namespaces.iter().any(|n| n == namespace);
    if owns(m) {
        return None;
    }
    mods.iter().find(|other| owns(other)).map(|m| m.id.as_str())
}

/// The noises and density functions of each mod (`mods`, lowest first) that
/// decode over vanilla's. The world decodes all of them when it starts, so a
/// mod with one it can't read is left out of both. One mod may name another's.
/// Of a mod's entries with the same id, the last is its own (`load_layers`).
fn decodable_densities(
    base: &Path,
    mods: Vec<(String, Terrain)>,
    warnings: &mut Vec<String>,
) -> Result<Terrain> {
    if !base.join(NOISES).exists() || !base.join(DENSITIES).exists() {
        return Ok(Vec::new());
    }
    let bundle = |name: &str| -> Result<BTreeMap<String, String>> {
        Ok(serde_json::from_slice(&fs::read(base.join(name))?)?)
    };
    let vanilla = (bundle(NOISES)?, bundle(DENSITIES)?);
    let mods: Vec<(String, Terrain)> = mods
        .into_iter()
        .map(|(id, entries)| {
            let last: BTreeMap<_, _> = entries.into_iter().map(|(b, i, t)| ((b, i), t)).collect();
            (id, last.into_iter().map(|((b, i), t)| (b, i, t)).collect())
        })
        .collect();
    // What vanilla's and the mods `taken` marks fail to decode with.
    let refusal = |taken: &[bool]| {
        let (mut noises, mut densities) = vanilla.clone();
        for ((_, entries), _) in mods.iter().zip(taken).filter(|(_, taken)| **taken) {
            for (bundle, id, text) in entries {
                // Another mod's entry of the same id must not hide it.
                if text.is_empty() {
                    return Some(format!("{id} can't be read"));
                }
                let into = if *bundle == NOISES {
                    &mut noises
                } else {
                    &mut densities
                };
                into.insert(id.clone(), text.clone());
            }
        }
        horizon_world::worldgen::density::DensityRegistry::from_json(&noises, &densities)
            .err()
            .map(|e| e.to_string())
    };
    let mut taken = vec![true; mods.len()];
    if refusal(&taken).is_some() {
        taken.fill(false);
        // `taken` with mod `i` and the mods whose files the decoder asks for by name, and what
        // that still fails to decode with. Only the decoder knows which strings are references.
        let joined = |taken: &[bool], i: usize| {
            let mut with = taken.to_vec();
            with[i] = true;
            loop {
                let Some(error) = refusal(&with) else {
                    return (with, None);
                };
                let mut grew = false;
                if let Some((kind, missing)) = error.rsplit_once(" reference: ") {
                    // A noise and a density function may share an id.
                    let wanted = if kind.ends_with("noise") {
                        NOISES
                    } else {
                        DENSITIES
                    };
                    for (with, (_, entries)) in with.iter_mut().zip(&mods) {
                        let has =
                            |(b, id, _): &(&str, String, String)| *b == wanted && id == missing;
                        if !*with && entries.iter().any(has) {
                            (*with, grew) = (true, true);
                        }
                    }
                }
                if !grew {
                    return (with, Some(error));
                }
            }
        };
        loop {
            let before = taken.clone();
            for i in 0..mods.len() {
                if let (with, None) = joined(&taken, i) {
                    taken = with;
                }
            }
            if taken == before {
                break;
            }
        }
        for i in 0..mods.len() {
            if !taken[i] {
                warnings.push(format!(
                    "mod {}: its noises and density functions are left out: {}",
                    mods[i].0,
                    joined(&taken, i).1.unwrap_or_default()
                ));
            }
        }
    }
    Ok(mods
        .into_iter()
        .zip(taken)
        .filter(|(_, taken)| *taken)
        .flat_map(|((_, entries), _)| entries)
        .collect())
}

/// The key of a mod's structure set, template pool or processor list file
/// that adds its entries to other sets, pools or lists (vanilla's, another
/// mod's) instead of being one of its own. Vanilla data never has it.
const ADD_TO: &str = "horizon:add_to";
/// An addition's place among the others (lower first; 1000 by default), as
/// Lithostitched's modifiers' `priority`.
const PRIORITY: &str = "horizon:priority";
/// The bundles a mod may add to, and the list each entry goes into.
const ADDABLE: [(&str, &str); 3] = [
    ("worldgen/structure_sets.json", "structures"),
    ("worldgen/template_pools.json", "elements"),
    ("worldgen/processor_lists.json", "processors"),
];

/// A mod file's additions (`horizon:add_to`): its entries appended to the
/// list of each set, pool or processor list it names, as Lithostitched's
/// `add_structure_set_entries`, `add_template_pool_elements` and
/// `add_processor_list_processors` do for NeoForge and Fabric packs.
struct Addition {
    targets: Vec<String>,
    list: &'static str,
    entries: Vec<J>,
    priority: i64,
}
impl Addition {
    /// What a mod file of `bundle` adds, if it is an addition file.
    fn read(bundle: &str, text: &str) -> Result<Option<Self>> {
        let Some((_, list)) = ADDABLE.iter().find(|(b, _)| *b == bundle) else {
            return Ok(None);
        };
        if !text.contains(ADD_TO) {
            return Ok(None);
        }
        let doc: J = serde_json::from_str(text)?;
        let Some(targets) = doc.get(ADD_TO) else {
            return Ok(None);
        };
        let targets = match targets {
            J::Str(s) => vec![s.clone()],
            J::Arr(a) => a
                .iter()
                .map(|v| match v {
                    J::Str(s) => Some(s.clone()),
                    _ => None,
                })
                .collect::<Option<_>>()
                .ok_or(format!("{ADD_TO}: not a list of ids"))?,
            _ => return Err(format!("{ADD_TO}: not an id or a list of ids").into()),
        };
        let Some(J::Arr(entries)) = doc.get(list) else {
            return Err(format!("{ADD_TO} without a {list} list").into());
        };
        let priority = match doc.get(PRIORITY) {
            None => 1000,
            Some(J::Num(n)) => n.as_i64().ok_or(format!("{PRIORITY}: not an integer"))?,
            Some(_) => return Err(format!("{PRIORITY}: not an integer").into()),
        };
        Ok(Some(Self {
            targets,
            list,
            entries: entries.clone(),
            priority,
        }))
    }
    /// Appends the entries to each target in the bundle `doc` (id → the
    /// file's text). A target nobody defines is skipped, as a tag entry
    /// naming an unknown id is.
    fn apply(&self, doc: &mut J) -> Result<()> {
        for target in &self.targets {
            let Some(J::Str(text)) = doc.get(target) else {
                continue;
            };
            let mut v: J = serde_json::from_str(text).map_err(|e| format!("{target}: {e}"))?;
            let Some(J::Arr(list)) = v.get_mut(self.list) else {
                continue;
            };
            list.extend(self.entries.iter().cloned());
            doc.set(target, J::Str(serde_json::to_string(&v)?));
        }
        Ok(())
    }
}

/// Applies `additions` to the bundle `doc` by priority (lower first); equal priorities keep the
/// order given, which is mod order, then file order.
fn apply_additions(doc: &mut J, additions: &mut [Addition]) -> Result<()> {
    additions.sort_by_key(|a| a.priority);
    additions.iter().try_for_each(|a| a.apply(doc))
}

/// The worldgen loader's bundles of biomes and of placed feature tags.
const BIOMES: &str = "worldgen/biomes.json";
const FEATURE_TAGS: &str = "worldgen/feature_tags.json";
const PLACED_FEATURES: &str = "worldgen/placed_features.json";
const CARVERS: &str = "worldgen/carvers.json";

/// Rewrites the biome bundle with the mods' biome modifiers. `biome_doc`,
/// `biome_tags` and `placed` are the bundles as the mods left them (`None`: the base's).
fn place_in_biomes(
    base: &Path,
    overlay: &Overlay<'_>,
    modifiers: &[biomes::Modifier],
    enabled_mods: Vec<String>,
    biome_doc: Option<J>,
    biome_tags: Option<J>,
    placed: Option<J>,
    tags: &BTreeMap<String, TagMerge>,
    warnings: &mut Vec<String>,
) -> Result<()> {
    let bundle = |doc: Option<J>, name: &str| -> Result<BTreeMap<String, String>> {
        let doc = match doc {
            Some(doc) => doc,
            None if base.join(name).exists() => read_json(&base.join(name))?,
            None => return Ok(BTreeMap::new()),
        };
        let J::Obj(entries) = doc else {
            return Err(format!("{name}: not an object").into());
        };
        Ok(entries
            .into_iter()
            .filter_map(|(k, v)| match v {
                J::Str(text) => Some((k, text)),
                _ => None,
            })
            .collect())
    };
    if !base.join(BIOMES).exists() {
        return Err(format!("biome modifiers need {BIOMES}").into());
    }
    let mut doc = match biome_doc {
        Some(doc) => doc,
        None => read_json(&base.join(BIOMES))?,
    };
    let biome_tags = bundle(biome_tags, BIOME_TAGS)?;
    let placed: BTreeSet<String> = bundle(placed, PLACED_FEATURES)?.into_keys().collect();
    let feature_tags = bundle(None, FEATURE_TAGS)?;
    let (entity_categories, entity_tags) = modifier_entities(base, overlay, tags)?;
    // The carvers bundle with the mods' own carvers, written before this
    // (`WORLDGEN_BUNDLES`), so a modifier may add one of them.
    let mut carvers = out_path(overlay, CARVERS);
    if !carvers.exists() {
        carvers = base.join(CARVERS);
    }
    let carver_ids = biomes::carver_ids(&carvers)?;
    let mut saved = SavedModifiers {
        carver_ids,
        carver_tags: modifier_tags(base, overlay, tags, "worldgen/carver")?,
        enabled_mods,
        modifiers: modifiers.iter().map(|m| m.source.clone()).collect(),
        unmodified: BTreeMap::new(),
        feature_tags,
        entity_categories,
        entity_tags,
    };
    let before = doc.clone();
    for (id, text) in saved.apply(&mut doc, modifiers, &biome_tags, &placed, warnings)? {
        if let Some(J::Str(old)) = before.get(&id) {
            saved.unmodified.insert(id.clone(), old.clone());
        }
        if let Some((ns, path)) = id.split_once(':') {
            let file = format!("data/{ns}/worldgen/biome/{path}.json");
            overlay.write(&file, text.as_bytes())?;
        }
    }
    biomes::write_state(overlay, &saved, &doc, modifiers)
}

fn modifier_entities(
    base: &Path,
    overlay: &Overlay<'_>,
    tags: &BTreeMap<String, TagMerge>,
) -> Result<(BTreeMap<String, String>, BTreeMap<String, String>)> {
    let entities_path = out_path(overlay, "entity-types.json");
    let entity_categories: BTreeMap<String, String> = match entities_path.exists() {
        true => match read_json(&entities_path)? {
            J::Obj(entries) => entries
                .into_iter()
                .map(|(k, v)| {
                    let cat = v
                        .get("category")
                        .and_then(J::as_str)
                        .unwrap_or("misc")
                        .to_owned();
                    (k, cat)
                })
                .collect(),
            _ => return Err("entity-types.json: not an object".into()),
        },
        false => BTreeMap::new(),
    };
    let entity_tags = modifier_tags(base, overlay, tags, "entity_type")?;
    Ok((entity_categories, entity_tags))
}

fn modifier_tags(
    base: &Path,
    overlay: &Overlay<'_>,
    tags: &BTreeMap<String, TagMerge>,
    registry: &str,
) -> Result<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    for ns in fs::read_dir(base.join("data"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let dir = ns.path().join("tags").join(registry);
        if !dir.is_dir() {
            continue;
        }
        for file in &crate::json_folder::read(&dir)?.files {
            result.insert(
                format!("{}:{}", ns.file_name().to_string_lossy(), file.name),
                std::str::from_utf8(file.bytes()?)?.to_owned(),
            );
        }
    }
    let prefix = format!("/tags/{registry}/");
    for file in tags.keys() {
        if let Some((ns, path)) = file
            .strip_prefix("data/")
            .and_then(|s| s.split_once(&prefix))
            .and_then(|(ns, p)| Some((ns, p.strip_suffix(".json")?)))
        {
            result.insert(
                format!("{ns}:{path}"),
                fs::read_to_string(out_path(overlay, file))?,
            );
        }
    }
    Ok(result)
}

#[path = "mod_content_structures.rs"]
mod structures;

/// In a content root with biome modifiers: what applying them again over a
/// world's data packs takes (`biome_modifiers_over_packs`).
const MODIFIERS: &str = "biome-modifiers.json";

#[derive(Serialize, Deserialize)]
struct SavedModifiers {
    enabled_mods: Vec<String>,
    /// Each modifier's mod, file and text, in the order they apply.
    modifiers: Vec<[String; 3]>,
    /// The biomes the modifiers changed, as they were before.
    unmodified: BTreeMap<String, String>,
    feature_tags: BTreeMap<String, String>,
    entity_categories: BTreeMap<String, String>,
    entity_tags: BTreeMap<String, String>,
    #[serde(default)]
    carver_ids: BTreeSet<String>,
    #[serde(default)]
    carver_tags: BTreeMap<String, String>,
}

impl SavedModifiers {
    fn apply(
        &self,
        doc: &mut J,
        modifiers: &[biomes::Modifier],
        biome_tags: &BTreeMap<String, String>,
        placed: &BTreeSet<String>,
        warnings: &mut Vec<String>,
    ) -> Result<Vec<(String, String)>> {
        let biome_ids: BTreeSet<String> = match &*doc {
            J::Obj(o) => o.iter().map(|(k, _)| k.clone()).collect(),
            _ => return Err(format!("{BIOMES}: not an object").into()),
        };
        let entity_ids: BTreeSet<String> = self.entity_categories.keys().cloned().collect();
        let registries = biomes::Registries::of(
            &biome_ids,
            biome_tags,
            placed,
            &self.feature_tags,
            (&entity_ids, &self.entity_tags),
            (&self.carver_ids, &self.carver_tags),
        );
        biomes::apply(
            doc,
            modifiers,
            &registries,
            &self.entity_categories,
            warnings,
        )
    }
}

/// A world's data packs (`packs`) with the content root `root`'s biome
/// modifiers applied over them. Modifiers apply once every data
/// pack is in, to the final biomes and tags: a pack's file for a biome
/// (Terralith's `minecraft:plains`) keeps the mods' features and spawns, and
/// a pack's biome its tags put under a modifier's selector gets them too.
/// `None` when the root's biomes stand: no modifiers, or nothing declared and packs that bring
/// no biome and no tag. `declared` are mods' code modifiers (mod, file, text), applied last.
pub fn biome_modifiers_over_packs(
    root: &Path,
    packs: &horizon_world::worldgen::overrides::WorldgenOverrides,
    declared: &[[String; 3]],
) -> Result<Option<horizon_world::worldgen::overrides::WorldgenOverrides>> {
    let Some(bytes) = biomes::saved_bytes(root, packs, declared) else {
        return Ok(None);
    };
    let mut saved: SavedModifiers =
        serde_json::from_slice(&bytes).map_err(|e| format!("{MODIFIERS}: {e}"))?;
    let read = |name: &str| -> Result<BTreeMap<String, String>> {
        match fs::read(root.join(name)) {
            Ok(b) => Ok(serde_json::from_slice(&b).map_err(|e| format!("{name}: {e}"))?),
            Err(_) => Ok(BTreeMap::new()),
        }
    };
    let mut warnings = Vec::new();
    let mut modifiers = Vec::new();
    for [m, file, text] in &saved.modifiers {
        modifiers.extend(biomes::Modifier::read(m, file, text, &mut warnings)?);
    }
    for [m, file, text] in declared {
        modifiers.extend(biomes::Modifier::read_declared(
            m,
            file,
            text,
            &mut warnings,
        )?);
    }
    // What the generator reads without the modifiers over the packs.
    let packed = packs.apply("biomes", read(BIOMES)?);
    let mut start = packed.clone();
    for (id, text) in &saved.unmodified {
        if packs.entries("biomes").all(|(p, _)| p != id) {
            start.insert(id.clone(), text.clone());
        }
    }
    let mut doc = J::Obj(start.into_iter().map(|(id, t)| (id, J::Str(t))).collect());
    // Pack tag files after the root's, as the worldgen loader merges them.
    let mut biome_tags = read(BIOME_TAGS)?;
    for (id, pack, json) in packs.tags("biome_tags") {
        let tag: J = match serde_json::from_str(json) {
            Ok(tag) => tag,
            Err(e) => {
                warnings.push(format!("{pack}: tag {id}: {e}"));
                continue;
            }
        };
        let (values, remove) = (tag_list(&tag, "values"), tag_list(&tag, "remove"));
        let replaced = matches!(tag.get("replace"), Some(J::Bool(true)));
        let old = if replaced {
            None
        } else {
            biome_tags.get(id).map(String::as_str)
        };
        let layers = [load_conditions::TagLayers { values, remove }];
        let merged = merge_tag(
            old,
            &layers,
            replaced,
            id,
            &horizon_world::conditions::LoadConditions::new(
                saved.enabled_mods.iter().map(String::as_str),
            ),
        )?;
        biome_tags.insert(id.to_owned(), merged);
    }
    let placed = packs
        .apply("placed_features", read(PLACED_FEATURES)?)
        .into_keys()
        .collect();
    carver_registry::refresh(&mut saved, packs)?;
    saved.apply(&mut doc, &modifiers, &biome_tags, &placed, &mut warnings)?;
    for warning in warnings {
        log::warn!("Horizon: biome modifiers over data packs: {warning}");
    }
    let mut out = packs.clone();
    if let J::Obj(entries) = doc {
        for (id, text) in entries {
            if let J::Str(text) = text
                && packed.get(&id) != Some(&text)
            {
                out.set("biomes", &id, text);
            }
        }
    }
    Ok(Some(out))
}

#[path = "mod_content_carvers.rs"]
mod carver_registry;

#[path = "mod_content_biomes.rs"]
pub mod biomes;

/// The overlay being written: `out` mirrors `base` through links, and a
/// directory becomes real only when something inside it is written.
struct Overlay<'a> {
    written: std::sync::Mutex<std::collections::BTreeSet<String>>,
    base: &'a Path,
    out: &'a Path,
}
impl Overlay<'_> {
    fn new<'a>(base: &'a Path, out: &'a Path) -> Result<Overlay<'a>> {
        if fs::symlink_metadata(out).is_ok() {
            fs::remove_dir_all(out)?;
        }
        fs::create_dir_all(out)?;
        let overlay = Overlay {
            base,
            out,
            written: Default::default(),
        };
        overlay.link_children(Path::new(""))?;
        Ok(overlay)
    }
    fn link_children(&self, rel: &Path) -> Result<()> {
        let dir = self.base.join(rel);
        let read = match fs::read_dir(&dir) {
            Ok(read) => read,
            #[cfg(windows)]
            Err(e) if e.raw_os_error() == Some(448) => {
                return Err(format!("{}: {e}", dir.display()).into());
            }
            Err(_) => return Ok(()),
        };
        for entry in read.flatten() {
            let rel = rel.join(entry.file_name());
            // The base's files in one file: it describes the base, not this root (and
            // would be copied where links are not made).
            if rel == Path::new(horizon_core::prepared_files::FILE_NAME) {
                continue;
            }
            let target = self.base.join(&rel);
            link(target.as_path(), self.out.join(rel).as_path())?;
        }
        Ok(())
    }
    /// Makes `rel`'s directories real, each holding links to the base's.
    fn dir(&self, rel: &Path) -> Result<()> {
        let mut at = PathBuf::new();
        for part in rel.iter() {
            at.push(part);
            let path = self.out.join(&at);
            let meta = fs::symlink_metadata(&path);
            if meta
                .as_ref()
                .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
            {
                continue;
            }
            if meta.is_ok() {
                // A junction (Windows) is removed as a directory, its target untouched.
                #[cfg(windows)]
                horizon_mod_package::junction::remove_link(&path)?;
                #[cfg(not(windows))]
                fs::remove_file(&path)?;
            }
            fs::create_dir(&path)?;
            self.link_children(&at)?;
        }
        Ok(())
    }
    fn write(&self, rel: &str, bytes: &[u8]) -> Result<()> {
        let name = rel;
        let rel = Path::new(rel);
        if let Some(parent) = rel.parent() {
            self.dir(parent)?;
        }
        let path = self.out.join(rel);
        if fs::symlink_metadata(&path).is_ok() {
            fs::remove_file(&path)?;
        }
        // Synced once the whole root is built (`root_check::publish`).
        fs::write(path, bytes)?;
        self.written
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(name.to_owned());
        Ok(())
    }
}

fn out_path(overlay: &Overlay<'_>, rel: &str) -> PathBuf {
    overlay.out.join(rel)
}
#[cfg(unix)]
use std::os::unix::fs::symlink as link;
#[cfg(not(unix))]
fn link(target: &Path, at: &Path) -> std::io::Result<()> {
    let context = |e: std::io::Error| {
        std::io::Error::new(
            e.kind(),
            format!("{} → {}: {e}", target.display(), at.display()),
        )
    };
    if fs::metadata(target).map_err(context)?.is_dir() {
        #[cfg(windows)]
        if horizon_mod_package::junction::try_overlay_link(target, at)? {
            return Ok(());
        }
        fs::create_dir_all(at).map_err(context)?;
        for entry in fs::read_dir(target).map_err(context)? {
            let entry = entry.map_err(context)?;
            link(&entry.path(), &at.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        link_file(target, at, |target, at| fs::hard_link(target, at)).map_err(context)
    }
}
/// A file of the overlay where symlinks need a privilege: a hard link to the base's file, which costs a name where
/// a copy costs the file's bytes (the base is ~28,000 files, 0.6 GiB), or a copy when no link can be made (another
/// volume, a filesystem without links, the NTFS limit on links to one file). A link shares the base file's data,
/// which is safe because the overlay is only ever replaced name by name (`Overlay::write` removes the name before it
/// writes), never written in place. A symlink is copied through, as before: linked, it would stay a symlink.
#[cfg(any(not(unix), test))]
fn link_file(
    target: &Path,
    at: &Path,
    hard_link: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let symlink = fs::symlink_metadata(target).is_ok_and(|m| m.file_type().is_symlink());
    if !symlink && hard_link(target, at).is_ok() {
        return Ok(());
    }
    // The root's own bytes, not the base's: they too reach the disk before the root counts.
    // Flushed through the writing handle, before a read-only file's permissions are copied.
    let mut from = fs::File::open(target)?;
    // Never through an existing name, which may be a link to the base's own file.
    let mut copy = fs::File::create_new(at)?;
    std::io::copy(&mut from, &mut copy)?;
    copy.sync_all()?;
    copy.set_permissions(from.metadata()?.permissions())
}

mod root_check;
mod root_lifetime;
pub use root_check::discard_if_named;
use root_lifetime::prune_roots;

pub use root_lifetime::{RootHold, retain_root};
mod load_conditions;
mod old_names;
use load_conditions::{TagLayers, TagMerge, merge_tag, tag_list};
pub use load_conditions::{VANILLA_ENTRIES, build_with_conditions, resource_root_with_conditions};
pub use old_names::with_new_names;

/// The block and item ids and tags a content root has, for tag entries.
struct Known {
    blocks: std::collections::BTreeSet<String>,
    items: std::collections::BTreeSet<String>,
    /// The worldgen loader's biomes and biome tags.
    biomes: std::collections::BTreeSet<String>,
    biome_tags: std::collections::BTreeSet<String>,
    /// The mods' tag paths and the virtual files in the convention layer.
    tag_files: std::collections::BTreeSet<String>,
    /// Vanilla's block and item tags, by kind (their paths in the base's
    /// `data/minecraft/tags/<kind>/`); a kind whose folder the base lacks is
    /// absent.
    vanilla_tags: BTreeMap<&'static str, std::collections::BTreeSet<String>>,
}
impl Known {
    fn new(base: &Path, plan: &Plan, tags: &BTreeMap<String, TagMerge>) -> Result<Self> {
        let has = |kind: &str| tags.keys().any(|file| file.contains(kind));
        let (has_block, has_item, has_biome) = (
            has("/tags/block/"),
            has("/tags/item/"),
            has("/tags/worldgen/biome/"),
        );
        let mut blocks: std::collections::BTreeSet<String> =
            plan.defaults.keys().cloned().collect();
        blocks.extend(plan.blocks.iter().map(|b| b.decl.id.clone()));
        if has_block && blocks.is_empty() {
            // The plan skipped the facts table for a mod without blocks; the
            // base block registry still names the vanilla blocks a tag may keep.
            let registry = base.join("registries.json");
            if registry.exists()
                && let Some(J::Obj(entries)) = read_json(&registry)?
                    .get("minecraft:block")
                    .and_then(|r| r.get("entries"))
            {
                blocks.extend(entries.iter().map(|(id, _)| id.clone()));
            }
            if blocks.is_empty() {
                let facts = base.join("facts.json");
                if facts.exists()
                    && let Some(J::Obj(defaults)) = read_json(&facts)?.get("defaults")
                {
                    blocks.extend(defaults.iter().map(|(id, _)| id.clone()));
                }
            }
        }
        let mut items = std::collections::BTreeSet::new();
        if has_item {
            if let J::Obj(o) = read_json(&base.join("items.json"))? {
                items.extend(o.into_iter().map(|(k, _)| k));
            }
            items.extend(plan.items.iter().map(|i| i.rename.to.clone()));
        }
        let keys = |name: &str| -> Result<std::collections::BTreeSet<String>> {
            Ok(match base.join(name).exists() {
                true => match read_json(&base.join(name))? {
                    J::Obj(o) => o.into_iter().map(|(k, _)| k).collect(),
                    _ => Default::default(),
                },
                false => Default::default(),
            })
        };
        let mut vanilla_tags = BTreeMap::new();
        let mut tag_files: std::collections::BTreeSet<_> = tags.keys().cloned().collect();
        for (kind, present) in [("block", has_block), ("item", has_item)] {
            if !present {
                continue;
            }
            for (id, _) in horizon_core::convention_tags::defaults(kind) {
                let (ns, path) = id.split_once(':').unwrap();
                tag_files.insert(format!("data/{ns}/tags/{kind}/{path}.json"));
            }
            let dir = base.join("data/minecraft/tags").join(kind);
            if dir.is_dir() {
                let mut paths = std::collections::BTreeSet::new();
                tag_paths(&dir, "", &mut paths)?;
                vanilla_tags.insert(kind, paths);
            }
        }
        Ok(Known {
            blocks,
            items,
            biomes: if has_biome {
                keys("worldgen/biomes.json")?
            } else {
                Default::default()
            },
            biome_tags: if has_biome {
                keys(BIOME_TAGS)?
            } else {
                Default::default()
            },
            tag_files,
            vanilla_tags,
        })
    }
    /// Whether tag `file` keeps entry `v`: a known id or an existing tag,
    /// for block, item and biome tags (other registries are kept as they
    /// are). The worldgen loader refuses a biome tag naming what it lacks
    /// (another mod's biomes, a loader's tags), so those entries go.
    fn keeps(&self, file: &str, v: &J) -> bool {
        let id = match v {
            J::Str(s) => s.as_str(),
            J::Obj(_) => match v.get("id") {
                Some(J::Str(s)) => s.as_str(),
                _ => return true,
            },
            _ => return true,
        };
        let Some(rest) = file
            .strip_prefix("data/")
            .and_then(|r| r.split_once("/tags/"))
            .map(|(_, rest)| rest)
        else {
            return true;
        };
        let kind = match rest.strip_prefix("worldgen/biome/") {
            Some(_) => "worldgen/biome",
            None => rest.split_once('/').map_or("", |(k, _)| k),
        };
        let ids = match kind {
            "block" => &self.blocks,
            "item" => &self.items,
            "worldgen/biome" => &self.biomes,
            _ => return true,
        };
        match id.strip_prefix('#') {
            Some(tag) => {
                let (tns, path) = tag.split_once(':').unwrap_or(("minecraft", tag));
                let rel = format!("data/{tns}/tags/{kind}/{path}.json");
                self.tag_files.contains(&rel)
                    || match kind {
                        "worldgen/biome" => self.biome_tags.contains(&format!("{tns}:{path}")),
                        // 1.21.1's tags 26.3 dropped or renamed (`concrete_powder`)
                        // are unknown too: one would leave the block tags unresolved.
                        _ => {
                            tns == "minecraft"
                                && self.vanilla_tags.get(kind).is_none_or(|t| t.contains(path))
                        }
                    }
            }
            None => ids.contains(id),
        }
    }
}

/// The tag paths under `dir` (`mineable/pickaxe` for `mineable/pickaxe.json`).
fn tag_paths(dir: &Path, prefix: &str, out: &mut std::collections::BTreeSet<String>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_dir() {
            tag_paths(&entry.path(), &format!("{prefix}{name}/"), out)?;
        } else if let Some(stem) = name.strip_suffix(".json") {
            out.insert(format!("{prefix}{stem}"));
        }
    }
    Ok(())
}

/// Threads rewriting the tables at once. Each holds a whole table as a tree
/// (gameplay-facts.json's is over a gigabyte with ATM10's mods), so more
/// would mostly add memory.
const TABLE_THREADS: usize = 3;

/// The base's per-state tables, the largest first, with their directories
/// made real in the overlay: [`tables`]' threads then only write files.
fn table_jobs(
    base: &Path,
    overlay: &Overlay<'_>,
    mask: TableMask,
) -> Result<Vec<(&'static str, u64)>> {
    let mut jobs: Vec<(&str, u64)> = JSON_TABLES
        .iter()
        .chain(&NBT_TABLES)
        .filter(|name| mask.contains(name))
        .filter_map(|name| Some((*name, fs::metadata(base.join(name)).ok()?.len())))
        .collect();
    jobs.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
    for (name, _) in &jobs {
        if let Some(parent) = Path::new(name).parent() {
            overlay.dir(parent)?;
        }
    }
    Ok(jobs)
}

/// Rewrites the base's per-state tables (`jobs`, from [`table_jobs`]) for
/// the mods' states into the overlay. They are independent:
/// [`TABLE_THREADS`] threads take them, the largest first.
fn tables(base: &Path, plan: &Plan, overlay: &Overlay<'_>, jobs: &[(&str, u64)]) -> Result<()> {
    if jobs.is_empty() {
        return Ok(());
    }
    let table = |name: &str| -> Result<()> {
        let path = base.join(name);
        let bytes = if name == "entity-types.json" {
            plan.entity_types_json(&fs::read(&path)?)
                .map_err(|e| format!("{name}: {e}"))?
        } else if JSON_TABLES.contains(&name) {
            let mut doc = read_json(&path)?;
            plan.json(name, &mut doc)
                .map_err(|e| format!("{name}: {e}"))?;
            serde_json::to_vec(&doc)?
        } else {
            let (mut named, _) = nbt::read_named(&fs::read(&path)?, Limits::tables())
                .map_err(|e| format!("{name}: {e}"))?;
            plan.nbt(&mut named.tag);
            if matches!(
                name,
                "cached-collision.nbt"
                    | "worldgen/blocks/cached-collision.nbt"
                    | "worldgen/blocks/cached-support.nbt"
            ) {
                plan.declared_shapes(&mut named.tag, true)?;
            } else if name == "occlusion.nbt" {
                plan.declared_shapes(&mut named.tag, false)?;
            } else if name == "worldgen/blocks/block-properties.nbt" {
                let occlusion = named
                    .tag
                    .get_mut("occlusion")
                    .ok_or("block properties have no occlusion")?;
                plan.declared_shapes(occlusion, false)?;
            }
            nbt::write_named(&named, Limits::tables()).map_err(|e| format!("{name}: {e}"))?
        };
        overlay.write(name, &bytes)
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = horizon_threads::worker_count();
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads.min(TABLE_THREADS))
            .map(|_| {
                scope.spawn(|| -> std::result::Result<(), String> {
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some((name, _)) = jobs.get(i) else {
                            return Ok(());
                        };
                        table(name).map_err(|e| e.to_string())?;
                    }
                })
            })
            .collect();
        workers.into_iter().try_for_each(|w| {
            w.join()
                .unwrap_or_else(|_| Err("a table thread panicked".into()))
        })
    })?;
    Ok(())
}

struct ModLayer<'a> {
    assets: crate::packs::Pack,
    data: crate::datapack::DataPack,
    jar: Option<&'a JarRef>,
}

impl<'a> ModLayer<'a> {
    fn new(id: String, source: crate::packs::Source, jar: Option<&'a JarRef>) -> Result<Self> {
        let mut source = source.open()?;
        if let Some(jar) = jar.filter(|jar| jar.take().is_some()) {
            source = taken(&id, source, jar);
        }
        let data = crate::datapack::DataPack::from_source(id.clone(), source.clone());
        Ok(Self {
            assets: crate::packs::Pack::mod_layer(id, crate::packs::Source::Opened(source)),
            data,
            jar,
        })
    }
}

/// A jar's view holding only the files its `take` keeps, so its asset pack and its data
/// pack never see the rest. An entry that keeps nothing is logged, not refused: the
/// jar's hash pins its files, and `cargo horizon-mod use-jar --take` already checked them.
fn taken(
    layer: &str,
    source: horizon_assets::resource_source::ResourceSource,
    jar: &JarRef,
) -> horizon_assets::resource_source::ResourceSource {
    use horizon_assets::resource_source::{Resource, ResourceSource};
    let names = source.list("");
    for entry in jar.take().unwrap_or_default() {
        let within = |name: &String| {
            name.strip_prefix(entry.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        if !names.iter().any(within) {
            log::warn!("Horizon: mod layer {layer}: take entry {entry} matches no file in the jar");
        }
    }
    ResourceSource::indexed(
        names
            .into_iter()
            .filter(|name| jar.takes(name))
            .map(|name| (name.clone(), Resource::file(source.clone(), name)))
            .collect(),
    )
}

struct ModLayers<'a> {
    source: &'a ContentMod,
    layers: Vec<ModLayer<'a>>,
}

/// Open every input before writing any decoded output.
fn load_layers<'a>(jar_store: &Path, mods: &'a [ContentMod]) -> Result<Vec<ModLayers<'a>>> {
    let requirements =
        collect_jar_requirements(mods.iter().map(|m| (m.id.as_str(), m.jars.as_slice())))?;
    if let Some(missing) = missing_jars(jar_store, &requirements)?.into_iter().next() {
        return Err(missing.into());
    }
    let mut loaded = Vec::new();
    for m in mods {
        let mut layers = Vec::new();
        for jar in &m.jars {
            layers.push(ModLayer::new(
                format!("{}/{}", m.id, jar.id()),
                crate::packs::Source::Zip(jar.cache_path(jar_store)),
                Some(jar),
            )?);
        }
        if !m.content.files.is_empty() {
            let source = m.content.source().to_owned();
            layers.push(ModLayer::new(
                m.id.clone(),
                if source.is_dir() {
                    crate::packs::Source::Dir(source)
                } else {
                    // Exactly the entries the package's checks read.
                    crate::packs::Source::Opened(
                        horizon_assets::resource_source::ResourceSource::opened_archive(
                            horizon_assets::zip::Zip::open_exact(&source)?,
                        ),
                    )
                },
                None,
            )?);
        }
        loaded.push(ModLayers { source: m, layers });
    }
    Ok(loaded)
}

/// Builds generated content tables for `mods` over `base` in `out`.
/// Asset layers remain in their sources and are resolved by `resolved_resources`.
/// Each jar's file is `<sha512>.jar` in `jar_store` (staged there by
/// `cargo horizon-mod use-jar` / `run`). A missing file refuses the load before decoded output is written.
/// Returns warnings for shared tag replacements and duplicate asset paths.
pub fn build(
    base: &Path,
    jar_store: &Path,
    mods: &[ContentMod],
    out: &Path,
    inventory: &horizon_mod_package::enabled::EnabledMods,
) -> Result<Vec<String>> {
    build_with_conditions(
        base,
        jar_store,
        mods,
        out,
        inventory,
        &horizon_world::conditions::LoadConditions::new(inventory.server_ids()),
    )
}

const GENERATED_FILES: &str = "horizon-generated-content-files.json";

/// Open the passive layers for one load. Assets and data retain the same jar
/// readers; only files the table builder generated override the raw data.
pub fn resolved_resources(
    base: &Path,
    prepared: PathBuf,
    jar_store: &Path,
    mods: &[ContentMod],
    cache: PathBuf,
) -> Result<horizon_assets::resource_source::ResourceRoot> {
    use horizon_assets::resource_source::{Resource, ResourceRoot, ResourceSource};
    let base_source = ResourceSource::directory(base.to_path_buf());
    let loaded = load_layers(jar_store, mods)?;
    let mut data = base_source
        .list("data/")
        .into_iter()
        .map(|name| {
            let resource = Resource::file(base_source.clone(), name.clone());
            (name, resource)
        })
        .collect::<BTreeMap<_, _>>();
    let mut changes = BTreeMap::new();
    for group in &loaded {
        let declarations = format!("data/{}/horizon/", group.source.id);
        let owner: std::sync::Arc<str> = group.source.id.as_str().into();
        for layer in &group.layers {
            for name in layer.data.list("data/") {
                if !name.starts_with(&declarations) {
                    // The mods' files of a tag become one.
                    let owner = match changes.get(&name).and_then(Resource::owner) {
                        Some(others) if name.contains("/tags/") && others != &*owner => {
                            format!("{others}, {owner}").into()
                        }
                        _ => owner.clone(),
                    };
                    changes.insert(
                        name.clone(),
                        Resource::file(layer.data.source().clone(), name).owned_by(owner),
                    );
                }
            }
        }
    }
    horizon_mod_package::skipped_data::clear();
    data_repair::drop_invalid(&mut changes);
    old_names::update(&mut changes);
    data_repair::drop_refused(&mut changes);
    let mut assets_base = base_source.clone();
    if prepared != base {
        // Held before the first read: a prune in another game can't retire it meanwhile.
        let generated_source = root_lifetime::retained_source(&prepared);
        let generated: Vec<String> =
            serde_json::from_slice(&fs::read(prepared.join(GENERATED_FILES))?)?;
        let mut generated_assets = BTreeMap::new();
        for name in generated {
            if !horizon_assets::resource_source::stays_inside(&name) {
                return Err(format!("invalid generated resource name: {name}").into());
            }
            let resource = Resource::file(generated_source.clone(), name.clone());
            if name.starts_with("data/") {
                let resource = match changes.get(&name).and_then(Resource::owner) {
                    Some(owner) => resource.owned_by(owner.into()),
                    None => resource,
                };
                changes.insert(name, resource);
            } else if name.starts_with("assets/") {
                generated_assets.insert(name, resource);
            }
        }
        if !generated_assets.is_empty() {
            let mut files = base_source
                .list("")
                .into_iter()
                .map(|name| {
                    let resource = Resource::file(base_source.clone(), name.clone());
                    (name, resource)
                })
                .collect::<BTreeMap<_, _>>();
            files.extend(generated_assets);
            assets_base = ResourceSource::indexed(files);
        }
    }
    let layers = loaded
        .into_iter()
        .flat_map(|group| group.layers.into_iter().map(|layer| layer.assets))
        .collect::<Vec<_>>();
    // Client resource readers also consume passive registry data (for
    // example trim materials and dimension effects). Selected asset packs
    // remain above the asset names without changing the server data source.
    if !changes.is_empty() {
        let mut files = assets_base
            .list("")
            .into_iter()
            .map(|name| {
                let resource = Resource::file(assets_base.clone(), name.clone());
                (name, resource)
            })
            .collect::<BTreeMap<_, _>>();
        files.extend(changes.clone());
        assets_base = ResourceSource::indexed(files);
    }
    let assets = crate::packs::resources(assets_base, &layers)?;
    data.extend(changes.clone());
    Ok(ResourceRoot::new(prepared, cache, assets).with_data(
        ResourceSource::indexed(data),
        ResourceSource::indexed(changes),
    ))
}

/// The root to load: `base` itself with no content, else the mods' overlay
/// over it, built in `cache/mod-content/<stamp>`: one folder per mod set, so
/// a running game keeps reading the root it was given while a switch builds
/// another (docs/design/mod-hotload.md). Roots of other sets unused for a day
/// are removed.
///
/// The root is built once and kept: later starts with the same build, base
/// and mod files reuse it. With ATM10's carried mods a build takes about
/// 25 s and peaks above 3 GB, more than everything the game keeps.
pub fn resource_root(
    base: &Path,
    jar_store: &Path,
    mods: &[ContentMod],
    cache: &Path,
    inventory: &horizon_mod_package::enabled::EnabledMods,
) -> Result<PathBuf> {
    resource_root_with_conditions(
        base,
        jar_store,
        mods,
        cache,
        inventory,
        &horizon_world::conditions::LoadConditions::new(inventory.server_ids()),
    )
}

/// Declared native factory assignments, sorted by block id. Validity is extended
/// after content resolution in the canonical `block_entity_types` table.
pub const BLOCK_ENTITY_TYPES: &str = "horizon-block-entity-types.json";

/// The length of a root's folder name: the start of its stamp.
const ROOT_NAME: usize = 16;
/// How long a root no start or switch used is kept.
const KEEP_ROOTS: std::time::Duration = std::time::Duration::from_secs(24 * 3600);
/// The file beside `root` whose time is its last reuse (`<root>.used`).
fn used_path(root: &Path) -> PathBuf {
    root.with_extension("used")
}

/// Whether turning a content mod on or off can apply in a running game
/// (docs/design/mod-hotload.md): its assets and data can, through the
/// resource reload and the server's data reload. What a world numbers or
/// generates from cannot yet: then the translation key of why.
pub fn live_switch(content: &Content) -> std::result::Result<(), &'static str> {
    if !content.blocks.is_empty()
        || !content.items.is_empty()
        || !content.effects.is_empty()
        || !content.potions.is_empty()
        || !content.fluids.is_empty()
        || !content.fluid_interactions.is_empty()
        || !content.entity_types.is_empty()
        || !content.menu_types.is_empty()
        || !content.creative_tabs.is_empty()
        || !content.block_entity_types.is_empty()
        || !content.vanilla_shapes.is_empty()
    {
        return Err("horizon.mods.switch.registries");
    }
    let worldgen = |file: &&String| {
        let mut parts = file.split('/');
        parts.next() == Some("data")
            && parts.nth(1).is_some_and(|folder| {
                matches!(folder, "worldgen" | "dimension" | "dimension_type")
                    || folder == "tags" && file.contains("/tags/worldgen/")
                    || matches!(folder, "neoforge" | "forge")
                        && (file.contains("/biome_modifier/")
                            || file.contains("/structure_modifier/"))
            })
    };
    if content.files.iter().any(|f| worldgen(&f)) {
        return Err("horizon.mods.switch.worldgen");
    }
    Ok(())
}

/// In a root built by [`build`]: its warnings, one per line.
const WARNINGS: &str = "horizon-mod-content-warnings.txt";

/// In a root built by [`resource_root`]: what it was built from.
const STAMP: &str = "horizon-mod-content.stamp";
const JAR_INPUTS: &str = "horizon-mod-jar-inputs.json";

/// Check the accepted inputs of a composed resource root before server reload.
/// This reads no candidate packages and never reopens or rehashes an archive.
/// A run of `side` checks only the jars it needs: a server's never names a client-only jar.
pub fn check_jars(
    root: &Path,
    jar_store: &Path,
    side: horizon_mod_package::manifest::Side,
) -> std::result::Result<(), JarInputsError> {
    let marker = root.join(MARKER);
    if !marker.try_exists().map_err(|source| JarInputsError::Io {
        path: marker,
        source,
    })? {
        return Ok(());
    }
    let path = root.join(JAR_INPUTS);
    let bytes = fs::read(&path).map_err(|source| JarInputsError::Io {
        path: path.clone(),
        source,
    })?;
    let mut requirements: Vec<horizon_mod_package::manifest::JarRequirement> =
        serde_json::from_slice(&bytes)
            .map_err(|source| JarInputsError::Invalid { path, source })?;
    requirements.retain(|requirement| requirement.needed_on(side));
    let missing = missing_jars(jar_store, &requirements).map_err(|source| JarInputsError::Io {
        path: jar_store.to_owned(),
        source,
    })?;
    if let Some(missing) = missing.into_iter().next() {
        return Err(JarInputsError::Missing(Box::new(missing)));
    }
    Ok(())
}

/// What a content root is built from: this build of the game, the base's
/// manifest and the tables [`build`] rewrites, and every file of every mod
/// in order. Files count by size and modification time, as build tools do.
fn stamp(
    base: &Path,
    jar_store: &Path,
    mods: &[ContentMod],
    inventory: &horizon_mod_package::enabled::EnabledMods,
) -> Result<String> {
    use sha2::{Digest, Sha256};
    let meta = |path: &Path| -> Result<String> {
        let m = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let modified = m
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        Ok(format!(
            "{} {} {}",
            path.display(),
            m.len(),
            modified.as_nanos()
        ))
    };
    let mut parts = vec![
        "horizon mod content 10".to_owned(),
        serde_json::to_string(inventory)?,
    ];
    // Separate roots use the usual locks and pruning. A policy change isn't cache damage:
    // another game can still be reading the root whose junctions this process can't open.
    #[cfg(windows)]
    if horizon_mod_package::junction::redirection_guard() {
        parts.push("RedirectionGuard".into());
    }
    // The path is not part of the build: the same game binary moved to another
    // path keeps the roots it built.
    let exe = std::env::current_exe()?;
    let exe_meta = fs::metadata(&exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    let exe_modified = exe_meta
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    parts.push(format!(
        "exe {} {}",
        exe_meta.len(),
        exe_modified.as_nanos()
    ));
    // Which mods' density functions decode depends on the registered types.
    let types = mod_api::__private::density_function_type_declarations();
    parts.extend(
        types
            .into_iter()
            .map(|(id, ..)| format!("density type {id}")),
    );
    // As which creative tab stacks are shown does on the mods' component types.
    parts.extend(
        horizon_protocol::item::custom::entries().map(|(_, name)| format!("component {name}")),
    );
    let base = std::path::absolute(base)?;
    let manifest = base.join("horizon-resources.json");
    let bytes = fs::read(&manifest);
    #[cfg(windows)]
    let bytes = bytes.map_err(|e| format!("{}: {e}", manifest.display()));
    let bytes = bytes?;
    parts.push(String::from_utf8_lossy(&bytes).into_owned());
    for name in JSON_TABLES.iter().chain(&NBT_TABLES).chain(&TAG_BUNDLES) {
        if base.join(name).exists() {
            parts.push(meta(&base.join(name))?);
        }
    }
    for m in mods {
        parts.push(m.id.clone());
        parts.push(format!("jars {}", serde_json::to_string(&m.jars)?));
        for jar in &m.jars {
            parts.push(meta(&jar.cache_path(jar_store)).unwrap_or_else(|_| "not cached".into()));
        }
        // What it declares, so blocks and items from code count too.
        parts.push(format!(
            "{:?} {:?} {:?} {:?}",
            m.content.blocks,
            m.content.items,
            m.content.block_entity_types,
            m.content.vanilla_shapes
        ));
        let source = m.content.source();
        if m.content.files.is_empty() {
            // Declared in code only: nothing to read.
        } else if source.is_dir() {
            for file in &m.content.files {
                parts.push(meta(&source.join(file))?);
            }
        } else {
            parts.push(meta(source)?);
        }
    }
    let mut hasher = Sha256::new();
    for part in &parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
#[path = "mod_content_tests.rs"]
mod tests;
