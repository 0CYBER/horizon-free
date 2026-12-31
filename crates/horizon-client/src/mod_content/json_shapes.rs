//! Order-preserving JSON (`J`), block-id renaming (`Rename`), state combinations,
//! and vanilla/declared voxel-shape resolution.

use super::{ContentMod, MAX_STATES};
use crate::Result;
use horizon_core::{
    geometry::{Aabb, Axis, ShapeOp, Vec3, VoxelShape},
    nbt::{self, Compound, JavaString, Tag},
};
use horizon_mod_package::content::{BlockShapes, StateProperty, StateValues, VanillaShape};
use serde::{Deserialize, Serialize, de};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, fs,
    ops::Range,
    path::Path,
};

/// JSON with its object keys in file order, so a rewritten table differs
/// from the original only by what was added.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum J {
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
    pub(super) fn get(&self, key: &str) -> Option<&J> {
        match self {
            J::Obj(o) => o.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub(super) fn remove(&mut self, key: &str) {
        if let J::Obj(o) = self {
            o.retain(|(k, _)| k != key);
        }
    }
    pub(super) fn get_mut(&mut self, key: &str) -> Option<&mut J> {
        match self {
            J::Obj(o) => o.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    /// Sets `key`, in place if present, else at the end.
    pub(super) fn set(&mut self, key: &str, value: J) {
        if let Some(v) = self.get_mut(key) {
            *v = value;
        } else if let J::Obj(o) = self {
            o.push((key.to_owned(), value));
        }
    }
    /// The value at a `/`-separated path ("" is the document).
    pub(super) fn at(&mut self, path: &str) -> Option<&mut J> {
        path.split('/')
            .filter(|p| !p.is_empty())
            .try_fold(self, |j, key| j.get_mut(key))
    }
    pub(super) fn f64(v: f64) -> J {
        serde_json::Number::from_f64(v).map_or(J::Null, J::Num)
    }
    pub(super) fn as_u32(&self) -> Option<u32> {
        match self {
            J::Num(n) => n.as_u64().and_then(|v| u32::try_from(v).ok()),
            _ => None,
        }
    }
    pub(super) fn as_str(&self) -> Option<&str> {
        match self {
            J::Str(s) => Some(s),
            _ => None,
        }
    }
    /// Renames strings and, with `ids`, moves state ids, everywhere inside.
    pub(super) fn rename(&mut self, r: &Rename, ids: bool) {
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
pub(super) struct Rename {
    pub(super) from: String,
    pub(super) to: String,
    pub(super) states: Range<u32>,
    pub(super) first: u32,
    /// States this block gives each of its template's: one per combination
    /// of the state properties it declares (1 when it declares none). A
    /// template state moves to the first of them, which is the one every
    /// declared property is at its default for.
    pub(super) fanout: u32,
    /// The lookup from a template state and a declared combination to the state's row, as an
    /// offset from `first`: `rows[template offset * fanout + combination]`, laid out as vanilla
    /// does (`state_order`). Empty: the template's states times the combinations, in that order.
    pub(super) rows: Vec<u32>,
}
impl Rename {
    pub(super) fn new(from: &str, to: &str) -> Self {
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
    pub(super) fn string(&self, s: &str) -> Option<String> {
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
    pub(super) fn row(&self, at: u32, combination: u32) -> u32 {
        let index = at * self.fanout + combination;
        self.rows.get(index as usize).copied().unwrap_or(index)
    }
    /// Where a template state moves: its combination with every declared property at its default.
    pub(super) fn id(&self, id: u32) -> Option<u32> {
        self.states
            .contains(&id)
            .then(|| self.first + self.row(id - self.states.start, 0))
    }
}

/// A template's own state properties, sorted by name, each with how many values it takes across
/// the template's `states`: how `StateTable::new` reads them back, the first name slowest.
pub(super) fn template_properties<'a>(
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
pub(super) fn block_order<'a>(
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
pub(super) fn state_order(
    template: &[(String, u32)],
    declared: &[(String, u32)],
) -> Vec<(u32, u32)> {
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
pub(super) fn combinations(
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
pub(super) fn set_state_properties(row: &mut J, combo: &[(String, String)]) {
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
pub(super) fn set_nbt_properties(state: &mut Tag, combo: &[(String, String)]) {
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
pub(super) fn shape_edges(shape: &VoxelShape) -> Vec<J> {
    shape
        .edges()
        .into_iter()
        .map(|edge| J::Arr(edge.into_iter().map(J::f64).collect()))
        .collect()
}

/// A shape's boxes as bits, the key one table encodes a shape once by.
pub(super) fn shape_key(shape: &VoxelShape) -> Vec<[u64; 6]> {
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

pub(super) fn encode_shape(shape: &VoxelShape) -> Tag {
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

pub(super) fn resolve_state_values<'a, 's, T>(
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

pub(super) fn resolve_shapes<'a>(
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
pub(super) type VanillaContexts = BTreeMap<u32, BTreeMap<String, VoxelShape>>;

/// The entity-context shapes mods give vanilla blocks (`vanilla_block_shapes`), resolved
/// against vanilla's own tables, and a warning for each claim left out. Mods come in id
/// order, as their blocks do: the first to claim a block's class in a channel keeps it, and a
/// later claim of the same block, class and channel is left out. A clip cuts each state's
/// vanilla shape of its channel: the outline `gameplay-facts.json` holds, or the cached
/// collision, which a state whose collision depends on more than the state (powder snow,
/// scaffolding) does not have.
pub(super) fn vanilla_contexts(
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
pub(super) fn vanilla_collisions(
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
pub(super) fn vanilla_outlines(
    base: &Path,
    states: &BTreeSet<u32>,
) -> Result<BTreeMap<u32, VoxelShape>> {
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
