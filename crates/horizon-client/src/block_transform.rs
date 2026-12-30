//! The `minecraft:block_transformer` registry (axe, hoe, shovel) that
//! `BlockTransformer.transformBlock` reads: each transform's rule based state
//! provider is evaluated against the clicked block and the block above.
//! `tools/test_block_transformer_parity.py` compares every block state with
//! vanilla.
use crate::{Result, items::Items, lan::data::world::Refused};
use horizon_client_core::identifier::parse_identifier;
use horizon_core::{
    noise::{Noise, NoiseStack},
    random::{LegacyRandom, RandomSource, WorldgenRandom},
};
use horizon_world::{
    chunk::BlockState,
    registry::BlockRegistry,
    worldgen::{
        anchor::{VerticalAnchor, WorldGenerationContext},
        decode_noise,
        value_provider::IntProvider,
        weighted::WeightedList,
    },
};
use serde_json::Value;
use std::{collections::HashMap, path::Path};

const DIRECTIONS: [&str; 6] = ["down", "up", "north", "south", "west", "east"];

enum BlockSet {
    Blocks(Vec<String>),
    Tag(String),
}

enum FluidSet {
    Fluids(Vec<String>),
    Tag(String),
}

enum BiomeSet {
    Biomes(Vec<String>),
    Tag(String),
}

enum Predicate {
    Blocks(Vec<String>, [i32; 3]),
    Not(Box<Predicate>),
    Tag {
        tag: String,
        offset: [i32; 3],
    },
    Fluids {
        fluids: FluidSet,
        offset: [i32; 3],
    },
    Biomes(BiomeSet),
    HasSturdyFace {
        direction: usize,
        offset: [i32; 3],
    },
    Solid([i32; 3]),
    Replaceable([i32; 3]),
    WouldSurvive {
        state: BlockState,
        offset: [i32; 3],
    },
    InsideWorldBounds([i32; 3]),
    Unobstructed,
    HeightRange {
        min: VerticalAnchor,
        max: VerticalAnchor,
    },
    VolumeMatch {
        min: [i32; 3],
        max: [i32; 3],
        predicate: Box<Predicate>,
    },
    AllOf(Vec<Predicate>),
    AnyOf(Vec<Predicate>),
}

enum NoiseChoice {
    States(Vec<BlockState>),
    Threshold {
        threshold: f32,
        chance: f32,
        default: BlockState,
        low: Vec<BlockState>,
        high: Vec<BlockState>,
    },
    Dual {
        states: Vec<BlockState>,
        variety: [i32; 2],
        slow: NoiseStack,
        scale: f32,
    },
}

struct NoiseStateProvider {
    noise: NoiseStack,
    scale: f32,
    choice: NoiseChoice,
}

enum Provider {
    Rules(Vec<(Predicate, Provider)>, Option<Box<Provider>>),
    State(BlockState),
    /// `CopyPropertiesProvider`: the source with the clicked block's properties.
    Copy(Box<Provider>),
    Weighted(WeightedList<BlockState>),
    RandomBlock(BlockSet),
    Rotated {
        source: Box<Provider>,
        direction: Option<usize>,
    },
    RandomizedInt {
        source: Box<Provider>,
        property: String,
        values: IntProvider,
    },
    Noise(Box<NoiseStateProvider>),
}

/// One `BlockTransformData`.
pub struct Transform {
    provider: Provider,
    pub disallowed_faces: Vec<String>,
    pub sound: String,
    pub particle: String,
    pub loot: Option<String>,
    pub drop_strategy: String,
    pub update_from_neighbors: bool,
    pub transform_type: String,
    pub consume_on_use: bool,
    pub damage: u32,
}

impl Transform {
    /// A validated `BlockTransformData`; none where its provider doesn't bind.
    fn bind(t: &Value, registry: &BlockRegistry, named: &HashMap<&str, &Value>) -> Option<Self> {
        let text = |k: &str, d: &str| t[k].as_str().unwrap_or(d).to_owned();
        Some(Self {
            provider: provider(&t["block_state_provider"], registry, named, &mut 65536, 0)?,
            disallowed_faces: t["disallowed_faces"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|f| f.as_str().unwrap().to_owned())
                .collect(),
            sound: sound_id(&t["sound"]).unwrap_or_else(|| "minecraft:empty".into()),
            particle: text("particle", "none"),
            loot: t["loot"].as_str().and_then(parse_identifier),
            drop_strategy: text("drop_strategy", "from_middle"),
            update_from_neighbors: t["update_from_neighbors"].as_bool().unwrap_or(true),
            transform_type: text("transform_type", "single_block"),
            consume_on_use: t["consume_on_use"].as_bool().unwrap_or(true),
            damage: t["item_damage_per_use"].as_u64().unwrap_or(0) as u32,
        })
    }

    fn allows(&self, face: &str) -> bool {
        !self.disallowed_faces.iter().any(|f| f == face)
    }
}

pub struct Transformers {
    transformers: HashMap<String, Vec<Transform>>,
}

/// NeoForge's `neoforge:block_transform_appenders`: extra transforms appended
/// to a `minecraft:block_transformer` entry, tried after that entry's own list
/// and before `neoforge:transformables`.
#[derive(Default)]
pub struct BlockTransformAppenders {
    by_transformer: HashMap<String, Vec<Transform>>,
}

impl BlockTransformAppenders {
    /// Add one `BlockTransformData`, read as an entry of the `transformer`
    /// registry entry is.
    pub fn insert(
        &mut self,
        registry: &BlockRegistry,
        providers: &HashMap<&str, &Value>,
        transformer: &str,
        data: &Value,
    ) -> std::result::Result<(), String> {
        validate_entries(std::slice::from_ref(data))?;
        let transform =
            Transform::bind(data, registry, providers).ok_or("invalid block_state_provider")?;
        self.by_transformer
            .entry(transformer.to_owned())
            .or_default()
            .push(transform);
        Ok(())
    }

    /// The first appended transform for `id` that allows the clicked face and
    /// provides a state.
    pub fn apply<'a>(
        &'a self,
        items: &Items,
        registry: &BlockRegistry,
        id: &str,
        face: &str,
        around: &dyn Around,
    ) -> Option<(&'a Transform, BlockState)> {
        if self.by_transformer.is_empty() {
            return None;
        }
        let mut rng = LegacyRandom::new(around.random_seed());
        self.apply_with_random(items, registry, id, face, around, &mut rng)
    }

    /// Continue the level's random stream after the transformer's own list.
    pub fn apply_with_random<'a>(
        &'a self,
        items: &Items,
        registry: &BlockRegistry,
        id: &str,
        face: &str,
        around: &dyn Around,
        rng: &mut impl RandomSource,
    ) -> Option<(&'a Transform, BlockState)> {
        self.by_transformer.get(id)?.iter().find_map(|transform| {
            if !transform.allows(face) {
                return None;
            }
            let state = transform.provider.state(items, registry, around, rng)?;
            Some((transform, state))
        })
    }
}

/// NeoForge's `neoforge:transformables`: at most one transform for a source block and a
/// transformer, tried after the transformer's own list.
#[derive(Default)]
pub struct Transformables {
    by_block: HashMap<String, HashMap<String, Transform>>,
}

impl Transformables {
    /// Add one `transform_data`, read as an entry of the `transformer` registry entry is.
    pub fn insert(
        &mut self,
        registry: &BlockRegistry,
        providers: &HashMap<&str, &Value>,
        block: &str,
        transformer: &str,
        data: &Value,
    ) -> std::result::Result<(), String> {
        validate_entries(std::slice::from_ref(data))?;
        let transform =
            Transform::bind(data, registry, providers).ok_or("invalid block_state_provider")?;
        self.by_block
            .entry(block.to_owned())
            .or_default()
            .insert(transformer.to_owned(), transform);
        Ok(())
    }

    /// The clicked block's own transform for `id`, where it allows the clicked face and
    /// provides a state.
    pub fn apply<'a>(
        &'a self,
        items: &Items,
        registry: &BlockRegistry,
        id: &str,
        face: &str,
        around: &dyn Around,
    ) -> Option<(&'a Transform, BlockState)> {
        let mut rng = LegacyRandom::new(around.random_seed());
        self.apply_with_random(items, registry, id, face, around, &mut rng)
    }

    /// Continue the level's random stream after the transformer and its appenders.
    pub fn apply_with_random<'a>(
        &'a self,
        items: &Items,
        registry: &BlockRegistry,
        id: &str,
        face: &str,
        around: &dyn Around,
        rng: &mut impl RandomSource,
    ) -> Option<(&'a Transform, BlockState)> {
        if self.by_block.is_empty() {
            return None;
        }
        let transform = self.by_block.get(&around.state([0; 3]).name)?.get(id)?;
        if !transform.allows(face) {
            return None;
        }
        let state = transform.provider.state(items, registry, around, rng)?;
        Some((transform, state))
    }
}

/// What the transformer reads of the world: the block state at an offset from
/// the clicked position, plus optional world context for height, biome, and
/// physical predicates.
pub trait Around {
    fn state(&self, offset: [i32; 3]) -> BlockState;

    fn pos(&self) -> [i32; 3] {
        [0, 0, 0]
    }

    fn height_bounds(&self) -> (i32, i32) {
        (-64, 384)
    }

    fn sea_level(&self) -> i32 {
        63
    }

    fn biome(&self, _offset: [i32; 3]) -> Option<String> {
        None
    }

    fn biome_in_tag(&self, _offset: [i32; 3], _tag: &str) -> bool {
        false
    }

    fn solid(&self, offset: [i32; 3]) -> bool {
        !matches!(
            self.state(offset).name.as_str(),
            "minecraft:air"
                | "minecraft:cave_air"
                | "minecraft:void_air"
                | "minecraft:water"
                | "minecraft:lava"
        )
    }

    fn replaceable(&self, offset: [i32; 3]) -> bool {
        matches!(
            self.state(offset).name.as_str(),
            "minecraft:air"
                | "minecraft:cave_air"
                | "minecraft:void_air"
                | "minecraft:water"
                | "minecraft:lava"
                | "minecraft:short_grass"
                | "minecraft:tall_grass"
                | "minecraft:fern"
                | "minecraft:large_fern"
                | "minecraft:dead_bush"
                | "minecraft:vine"
                | "minecraft:glow_lichen"
                | "minecraft:snow"
        )
    }

    fn has_sturdy_face(&self, offset: [i32; 3], _direction: &str) -> bool {
        self.solid(offset)
    }

    fn would_survive(&self, _state: &BlockState, _offset: [i32; 3]) -> bool {
        true
    }

    fn unobstructed(&self, _offset: [i32; 3]) -> bool {
        true
    }

    fn random_seed(&self) -> i64 {
        let [x, y, z] = self.pos();
        let mut i =
            (x as i64).wrapping_mul(3129871) ^ (z as i64).wrapping_mul(116129781) ^ (y as i64);
        i = i
            .wrapping_mul(i)
            .wrapping_mul(42317861)
            .wrapping_add(i.wrapping_mul(11));
        i >> 16
    }
}

fn state_of(value: &Value, registry: &BlockRegistry) -> Option<BlockState> {
    let name = parse_identifier(value["id"].as_str()?)?;
    let default = registry.default_state(&name)?;
    if value.get("properties").is_some_and(|p| !p.is_object()) {
        return None;
    }
    let mut state = registry.state(default)?.clone();
    for (k, v) in value["properties"].as_object().into_iter().flatten() {
        state.properties.insert(k.clone(), v.as_str()?.to_owned());
    }
    registry.resolve(&state).ok()?;
    Some(state)
}

fn state_or_block(value: &Value, registry: &BlockRegistry) -> Option<BlockState> {
    if let Some(id) = value.as_str() {
        let default = registry.default_state(&parse_identifier(id)?)?;
        registry.state(default).cloned()
    } else {
        state_of(value, registry)
    }
}

fn vec3i(raw: &Value) -> Option<[i32; 3]> {
    let coords = raw.as_array()?;
    if coords.len() != 3 {
        return None;
    }
    let mut out = [0; 3];
    for (slot, x) in out.iter_mut().zip(coords) {
        *slot = i32::try_from(x.as_i64()?).ok()?;
    }
    Some(out)
}

fn offset_of(raw: &Value) -> Option<[i32; 3]> {
    let coords = vec3i(raw)?;
    if coords.iter().any(|v| v.wrapping_abs() > 16) {
        return None;
    }
    Some(coords)
}

fn optional_offset(value: &Value) -> Option<[i32; 3]> {
    match value.get("offset") {
        Some(raw) => offset_of(raw),
        None => Some([0; 3]),
    }
}

fn direction_index(raw: &Value) -> Option<usize> {
    let name = raw.as_str()?;
    DIRECTIONS.iter().position(|&d| d == name)
}

fn block_set(raw: &Value, registry: &BlockRegistry) -> Option<BlockSet> {
    if let Some(tag) = raw.as_str().and_then(|id| id.strip_prefix('#')) {
        return Some(BlockSet::Tag(parse_identifier(tag)?));
    }
    let block = |v: &Value| {
        let name = parse_identifier(v.as_str()?)?;
        registry.default_state(&name)?;
        Some(name)
    };
    let names = match raw {
        Value::Array(a) => a.iter().map(block).collect::<Option<_>>()?,
        b => vec![block(b)?],
    };
    Some(BlockSet::Blocks(names))
}

fn fluid_set(raw: &Value) -> Option<FluidSet> {
    if let Some(tag) = raw.as_str().and_then(|id| id.strip_prefix('#')) {
        return Some(FluidSet::Tag(parse_identifier(tag)?));
    }
    let fluid = |v: &Value| {
        let name = parse_identifier(v.as_str()?)?;
        matches!(
            name.as_str(),
            "minecraft:empty"
                | "minecraft:water"
                | "minecraft:flowing_water"
                | "minecraft:lava"
                | "minecraft:flowing_lava"
        )
        .then_some(name)
    };
    let names = match raw {
        Value::Array(a) => a.iter().map(fluid).collect::<Option<_>>()?,
        f => vec![fluid(f)?],
    };
    Some(FluidSet::Fluids(names))
}

fn biome_set(raw: &Value) -> Option<BiomeSet> {
    if let Some(tag) = raw.as_str().and_then(|id| id.strip_prefix('#')) {
        return Some(BiomeSet::Tag(parse_identifier(tag)?));
    }
    let biome = |v: &Value| parse_identifier(v.as_str()?);
    let names = match raw {
        Value::Array(a) => a.iter().map(biome).collect::<Option<_>>()?,
        b => vec![biome(b)?],
    };
    Some(BiomeSet::Biomes(names))
}

fn predicate(
    value: &Value,
    registry: &BlockRegistry,
    budget: &mut usize,
    depth: usize,
) -> Option<Predicate> {
    if depth > 256 || *budget == 0 {
        return None;
    }
    *budget -= 1;
    let kind = parse_identifier(value["type"].as_str()?)?;
    Some(match kind.as_str() {
        "minecraft:matching_blocks" => {
            let offset = optional_offset(value)?;
            match block_set(&value["blocks"], registry)? {
                BlockSet::Tag(tag) => Predicate::Tag { tag, offset },
                BlockSet::Blocks(names) => Predicate::Blocks(names, offset),
            }
        }
        "minecraft:matching_block_tag" => Predicate::Tag {
            tag: parse_identifier(value["tag"].as_str()?)?,
            offset: optional_offset(value)?,
        },
        "minecraft:matching_fluids" => Predicate::Fluids {
            fluids: fluid_set(&value["fluids"])?,
            offset: optional_offset(value)?,
        },
        "minecraft:matching_biomes" => Predicate::Biomes(biome_set(&value["biomes"])?),
        "minecraft:has_sturdy_face" => Predicate::HasSturdyFace {
            direction: direction_index(&value["direction"])?,
            offset: optional_offset(value)?,
        },
        "minecraft:solid" => Predicate::Solid(optional_offset(value)?),
        "minecraft:replaceable" => Predicate::Replaceable(optional_offset(value)?),
        "minecraft:would_survive" => Predicate::WouldSurvive {
            state: state_or_block(&value["state"], registry)?,
            offset: optional_offset(value)?,
        },
        "minecraft:inside_world_bounds" => Predicate::InsideWorldBounds(optional_offset(value)?),
        "minecraft:unobstructed" => {
            if let Some(raw) = value.get("offset") {
                vec3i(raw)?;
            }
            Predicate::Unobstructed
        }
        "minecraft:height_range" => Predicate::HeightRange {
            min: VerticalAnchor::from_json(&value.get("min_inclusive")?.to_string()).ok()?,
            max: VerticalAnchor::from_json(&value.get("max_inclusive")?.to_string()).ok()?,
        },
        "minecraft:volume_match" => {
            let min = offset_of(value.get("min")?)?;
            let max = offset_of(value.get("max")?)?;
            if (0..3).any(|i| min[i] > max[i]) {
                return None;
            }
            Predicate::VolumeMatch {
                min,
                max,
                predicate: Box::new(predicate(value.get("match")?, registry, budget, depth + 1)?),
            }
        }
        "minecraft:all_of" | "minecraft:any_of" => {
            let children = value["predicates"]
                .as_array()?
                .iter()
                .map(|child| predicate(child, registry, budget, depth + 1))
                .collect::<Option<_>>()?;
            if kind == "minecraft:all_of" {
                Predicate::AllOf(children)
            } else {
                Predicate::AnyOf(children)
            }
        }
        "minecraft:true" => Predicate::AllOf(Vec::new()),
        "minecraft:not" => Predicate::Not(Box::new(predicate(
            &value["predicate"],
            registry,
            budget,
            depth + 1,
        )?)),
        _ => return None,
    })
}

fn positive_f32(value: &Value) -> Option<f32> {
    let f = value.as_f64()? as f32;
    (f.is_finite() && f > 0.0).then_some(f)
}

fn range_f32(value: &Value, low: f32, high: f32) -> Option<f32> {
    let f = value.as_f64()? as f32;
    (f.is_finite() && f >= low && f <= high).then_some(f)
}

fn noise_states(value: &Value, registry: &BlockRegistry) -> Option<Vec<BlockState>> {
    let arr = value.as_array()?;
    if arr.is_empty() || arr.len() > 8192 {
        return None;
    }
    arr.iter().map(|v| state_or_block(v, registry)).collect()
}

fn variety_range(value: &Value) -> Option<[i32; 2]> {
    let range = if let Some(n) = value.as_i64() {
        let v = i32::try_from(n).ok()?;
        [v, v]
    } else if let Some(arr) = value.as_array() {
        if arr.len() != 2 {
            return None;
        }
        [
            i32::try_from(arr[0].as_i64()?).ok()?,
            i32::try_from(arr[1].as_i64()?).ok()?,
        ]
    } else {
        let obj = value.as_object()?;
        [
            i32::try_from(obj.get("min_inclusive")?.as_i64()?).ok()?,
            i32::try_from(obj.get("max_inclusive")?.as_i64()?).ok()?,
        ]
    };
    if range[0] < 1 || range[1] > 64 || range[0] > range[1] {
        return None;
    }
    Some(range)
}

fn parse_noise_provider(
    kind: &str,
    value: &Value,
    registry: &BlockRegistry,
) -> Option<NoiseStateProvider> {
    let seed = value.get("seed")?.as_i64()?;
    let noise = decode_noise(&value.get("noise")?.to_string())
        .ok()?
        .create(&mut WorldgenRandom::new(LegacyRandom::new(seed)))
        .ok()?;
    let scale = positive_f32(value.get("scale")?)?;
    let choice = match kind {
        "minecraft:noise" => NoiseChoice::States(noise_states(value.get("states")?, registry)?),
        "minecraft:noise_threshold" => NoiseChoice::Threshold {
            threshold: range_f32(value.get("threshold")?, -1.0, 1.0)?,
            chance: range_f32(value.get("high_chance")?, 0.0, 1.0)?,
            default: state_or_block(value.get("default_state")?, registry)?,
            low: noise_states(value.get("low_states")?, registry)?,
            high: noise_states(value.get("high_states")?, registry)?,
        },
        "minecraft:dual_noise" => NoiseChoice::Dual {
            states: noise_states(value.get("states")?, registry)?,
            variety: variety_range(value.get("variety")?)?,
            slow: decode_noise(&value.get("slow_noise")?.to_string())
                .ok()?
                .create(&mut WorldgenRandom::new(LegacyRandom::new(seed)))
                .ok()?,
            scale: positive_f32(value.get("slow_scale")?)?,
        },
        _ => return None,
    };
    Some(NoiseStateProvider {
        noise,
        scale,
        choice,
    })
}

fn provider(
    value: &Value,
    registry: &BlockRegistry,
    named: &HashMap<&str, &Value>,
    budget: &mut usize,
    depth: usize,
) -> Option<Provider> {
    if depth > 128 || *budget == 0 {
        return None;
    }
    *budget -= 1;
    let nested = |v: &Value, budget: &mut usize| provider(v, registry, named, budget, depth + 1);
    if let Some(key) = value.as_str() {
        return nested(named.get(parse_identifier(key)?.as_str())?, budget);
    }
    let Some(kind) = value.get("type") else {
        return state_of(value, registry).map(Provider::State);
    };
    // BlockStateProvider.DIRECT_CODEC is an xor with BlockState.FULL_CODEC.
    if value.get("id").is_some() && state_of(value, registry).is_some() {
        return None;
    }
    let kind = parse_identifier(kind.as_str()?)?;
    match kind.as_str() {
        // SimpleStateProvider uses BlockState.CODEC, which also accepts a
        // bare block id for its default state (not another provider holder).
        "minecraft:simple" => state_or_block(&value["state"], registry).map(Provider::State),
        "minecraft:rule_based" => {
            let mut rules = Vec::new();
            for rule in value["rules"].as_array()? {
                rules.push((
                    predicate(&rule["if_true"], registry, budget, depth + 1)?,
                    nested(&rule["then"], budget)?,
                ));
            }
            let fallback = match value.get("fallback") {
                Some(v) => Some(Box::new(nested(v, budget)?)),
                None => None,
            };
            Some(Provider::Rules(rules, fallback))
        }
        "minecraft:copy_properties" => {
            Some(Provider::Copy(Box::new(nested(&value["source"], budget)?)))
        }
        "minecraft:weighted" => {
            let raw_entries = value.get("entries")?.as_array()?;
            let mut entries = Vec::with_capacity(raw_entries.len());
            for entry in raw_entries {
                let weight = i32::try_from(entry.get("weight")?.as_i64()?).ok()?;
                let state = state_or_block(entry.get("data")?, registry)?;
                entries.push((state, weight));
            }
            Some(Provider::Weighted(WeightedList::new(entries).ok()?))
        }
        "minecraft:random_block" => Some(Provider::RandomBlock(block_set(
            value.get("blocks")?,
            registry,
        )?)),
        "minecraft:rotated" => {
            let direction = match value.get("direction") {
                Some(v) => Some(direction_index(v)?),
                None => None,
            };
            Some(Provider::Rotated {
                source: Box::new(nested(value.get("state")?, budget)?),
                direction,
            })
        }
        "minecraft:randomized_int" => Some(Provider::RandomizedInt {
            source: Box::new(nested(value.get("source")?, budget)?),
            property: value.get("property")?.as_str()?.to_owned(),
            values: IntProvider::from_json(&value.get("values")?.to_string()).ok()?,
        }),
        "minecraft:noise" | "minecraft:noise_threshold" | "minecraft:dual_noise" => Some(
            Provider::Noise(Box::new(parse_noise_provider(&kind, value, registry)?)),
        ),
        _ => None,
    }
}

/// `BlockTransformer.DIRECT_CODEC`.
pub(crate) fn validate(value: &Value) -> std::result::Result<(), String> {
    let list = value
        .as_array()
        .filter(|a| (1..=200).contains(&a.len()))
        .ok_or("expected 1..=200 transforms")?;
    validate_entries(list)
}

/// The non-holder fields of `BlockTransformData.CODEC`.
fn validate_entries(list: &[Value]) -> std::result::Result<(), String> {
    for t in list {
        if !(t["block_state_provider"].is_object()
            || t["block_state_provider"]
                .as_str()
                .and_then(parse_identifier)
                .is_some())
        {
            return Err("invalid block_state_provider".into());
        }
        for (key, choices) in [
            ("drop_strategy", &["from_middle", "clicked_face"][..]),
            ("particle", &["none", "wax_off", "wax_on", "scrape"][..]),
            ("transform_type", &["single_block", "copper_chest"][..]),
        ] {
            if t.get(key)
                .is_some_and(|v| !v.as_str().is_some_and(|s| choices.contains(&s)))
            {
                return Err(format!("invalid {key}"));
            }
        }
        if t.get("disallowed_faces").is_some_and(|v| {
            !v.as_array().is_some_and(|a| {
                a.iter().all(|face| {
                    matches!(
                        face.as_str(),
                        Some("up" | "down" | "north" | "south" | "east" | "west")
                    )
                })
            })
        }) {
            return Err("invalid disallowed_faces".into());
        }
        for key in ["consume_on_use", "update_from_neighbors"] {
            if t.get(key).is_some_and(|v| !v.is_boolean()) {
                return Err(format!("invalid {key}"));
            }
        }
        if t.get("item_damage_per_use")
            .is_some_and(|n| !n.as_u64().is_some_and(|n| n <= i32::MAX as u64))
        {
            return Err("invalid item_damage_per_use".into());
        }
        if t.get("loot")
            .is_some_and(|v| v.as_str().and_then(parse_identifier).is_none())
        {
            return Err("invalid loot".into());
        }
        if let Some(sound) = t.get("sound") {
            sound_id(sound).ok_or("invalid sound")?;
        }
    }
    Ok(())
}

pub(crate) fn sound_id(sound: &Value) -> Option<String> {
    if sound.get("range").is_some_and(|v| !v.is_number()) {
        return None;
    }
    parse_identifier(sound.as_str().or_else(|| sound["sound_id"].as_str())?)
}

/// `BlockState.withPropertiesOf`: the properties both blocks have.
fn with_properties_of(
    registry: &BlockRegistry,
    mut state: BlockState,
    old: &BlockState,
) -> Option<BlockState> {
    let defaults = registry
        .default_state(&state.name)
        .and_then(|id| registry.state(id))?;
    for (k, v) in &old.properties {
        if defaults.properties.contains_key(k) {
            let mut candidate = state.clone();
            candidate.properties.insert(k.clone(), v.clone());
            if registry.resolve(&candidate).is_ok() {
                state = candidate;
            }
        }
    }
    Some(state)
}

fn fluid_of(state: &BlockState) -> &'static str {
    match state.name.as_str() {
        "minecraft:water" => {
            if state.properties.get("level").map(String::as_str) == Some("0") {
                "minecraft:water"
            } else {
                "minecraft:flowing_water"
            }
        }
        "minecraft:lava" => {
            if state.properties.get("level").map(String::as_str) == Some("0") {
                "minecraft:lava"
            } else {
                "minecraft:flowing_lava"
            }
        }
        "minecraft:bubble_column"
        | "minecraft:kelp"
        | "minecraft:kelp_plant"
        | "minecraft:seagrass"
        | "minecraft:tall_seagrass" => "minecraft:water",
        _ if state.properties.get("waterlogged").map(String::as_str) == Some("true") => {
            "minecraft:water"
        }
        _ => "minecraft:empty",
    }
}

fn add_offset(a: [i32; 3], b: [i32; 3]) -> [i32; 3] {
    [
        a[0].wrapping_add(b[0]),
        a[1].wrapping_add(b[1]),
        a[2].wrapping_add(b[2]),
    ]
}

fn rotate_state(registry: &BlockRegistry, mut state: BlockState, direction: usize) -> BlockState {
    let axis = ["y", "y", "z", "z", "x", "x"][direction];
    let facing = DIRECTIONS[direction];
    if state.properties.contains_key("axis") {
        let mut candidate = state.clone();
        candidate.properties.insert("axis".into(), axis.into());
        if registry.resolve(&candidate).is_ok() {
            state = candidate;
        }
    }
    if state.properties.contains_key("facing") {
        let mut candidate = state.clone();
        candidate.properties.insert("facing".into(), facing.into());
        if registry.resolve(&candidate).is_ok() {
            state = candidate;
        }
    }
    state
}

fn noise_index(noise: f32, count: usize) -> usize {
    (((1.0_f32 + noise) / 2.0_f32).clamp(0.0, 0.9999) * count as f32) as usize
}

impl NoiseStateProvider {
    fn sample(&self, rng: &mut impl RandomSource, p: [i32; 3]) -> Option<BlockState> {
        let fast = || {
            self.noise.get3(
                f64::from(p[0]) * f64::from(self.scale),
                f64::from(p[1]) * f64::from(self.scale),
                f64::from(p[2]) * f64::from(self.scale),
            )
        };
        Some(match &self.choice {
            NoiseChoice::States(states) => states[noise_index(fast(), states.len())].clone(),
            NoiseChoice::Threshold {
                threshold,
                chance,
                default,
                low,
                high,
            } => {
                if fast() < *threshold {
                    low[rng.next_int_bound(low.len() as i32).ok()? as usize].clone()
                } else if rng.next_float() < *chance {
                    high[rng.next_int_bound(high.len() as i32).ok()? as usize].clone()
                } else {
                    default.clone()
                }
            }
            NoiseChoice::Dual {
                states,
                variety,
                slow,
                scale,
            } => {
                let sample = |q: [i32; 3]| {
                    slow.get3(
                        f64::from(q[0] as f32 * *scale),
                        f64::from(q[1] as f32 * *scale),
                        f64::from(q[2] as f32 * *scale),
                    )
                };
                let fraction = (f64::from(sample(p)) + 1.0) / 2.0;
                let low = f64::from(variety[0]);
                let high = f64::from(variety[1] + 1);
                let count = if fraction < 0.0 {
                    low
                } else if fraction > 1.0 {
                    high
                } else {
                    low + fraction * (high - low)
                } as i32;
                if count <= 0 {
                    return None;
                }
                let selected = noise_index(fast(), count as usize) as i32;
                let offset = [
                    p[0].wrapping_add(selected.wrapping_mul(54545)),
                    p[1],
                    p[2].wrapping_add(selected.wrapping_mul(34234)),
                ];
                states[noise_index(sample(offset), states.len())].clone()
            }
        })
    }
}

impl Predicate {
    fn test(&self, items: &Items, around: &dyn Around, base: [i32; 3]) -> bool {
        match self {
            Self::Not(predicate) => !predicate.test(items, around, base),
            Self::Blocks(names, offset) => {
                let state = around.state(add_offset(base, *offset));
                names.contains(&state.name)
            }
            Self::Tag { tag, offset } => {
                let state = around.state(add_offset(base, *offset));
                items
                    .block_tags
                    .get(tag)
                    .is_some_and(|members| members.contains(&state.name))
            }
            Self::Fluids { fluids, offset } => {
                let state = around.state(add_offset(base, *offset));
                let fluid = fluid_of(&state);
                match fluids {
                    FluidSet::Fluids(names) => names.iter().any(|n| n == fluid),
                    FluidSet::Tag(tag) => match tag.as_str() {
                        "minecraft:water" => {
                            matches!(fluid, "minecraft:water" | "minecraft:flowing_water")
                        }
                        "minecraft:lava" => {
                            matches!(fluid, "minecraft:lava" | "minecraft:flowing_lava")
                        }
                        _ => false,
                    },
                }
            }
            Self::Biomes(biomes) => match biomes {
                BiomeSet::Biomes(names) => around
                    .biome(base)
                    .is_some_and(|biome| names.iter().any(|n| n == &biome)),
                BiomeSet::Tag(tag) => around.biome_in_tag(base, tag),
            },
            Self::HasSturdyFace { direction, offset } => {
                around.has_sturdy_face(add_offset(base, *offset), DIRECTIONS[*direction])
            }
            Self::Solid(offset) => around.solid(add_offset(base, *offset)),
            Self::Replaceable(offset) => around.replaceable(add_offset(base, *offset)),
            Self::WouldSurvive { state, offset } => {
                around.would_survive(state, add_offset(base, *offset))
            }
            Self::InsideWorldBounds(offset) => {
                let p = add_offset(around.pos(), add_offset(base, *offset));
                let (min_y, height) = around.height_bounds();
                p[1] >= min_y && p[1] < min_y.saturating_add(height)
            }
            Self::Unobstructed => around.unobstructed(base),
            Self::HeightRange { min, max } => {
                let (min_y, height) = around.height_bounds();
                let ctx = WorldGenerationContext::new(min_y, height, around.sea_level());
                let y = around.pos()[1].wrapping_add(base[1]);
                y >= min.resolve(ctx) && y <= max.resolve(ctx)
            }
            Self::VolumeMatch {
                min,
                max,
                predicate,
            } => {
                for x in min[0]..=max[0] {
                    for z in min[2]..=max[2] {
                        for y in min[1]..=max[1] {
                            if !predicate.test(items, around, add_offset(base, [x, y, z])) {
                                return false;
                            }
                        }
                    }
                }
                true
            }
            Self::AllOf(all) => all.iter().all(|p| p.test(items, around, base)),
            Self::AnyOf(any) => any.iter().any(|p| p.test(items, around, base)),
        }
    }
}

impl Provider {
    fn get_state(
        &self,
        items: &Items,
        registry: &BlockRegistry,
        around: &dyn Around,
        rng: &mut impl RandomSource,
    ) -> BlockState {
        self.state(items, registry, around, rng)
            .unwrap_or_else(|| around.state([0, 0, 0]))
    }

    fn state(
        &self,
        items: &Items,
        registry: &BlockRegistry,
        around: &dyn Around,
        rng: &mut impl RandomSource,
    ) -> Option<BlockState> {
        match self {
            Self::Rules(rules, fallback) => rules
                .iter()
                .filter(|(p, _)| p.test(items, around, [0, 0, 0]))
                .find_map(|(_, then)| then.state(items, registry, around, rng))
                .or_else(|| fallback.as_ref()?.state(items, registry, around, rng)),
            Self::State(state) => Some(state.clone()),
            Self::Copy(source) => {
                let state = source.get_state(items, registry, around, rng);
                with_properties_of(registry, state, &around.state([0, 0, 0]))
            }
            Self::Weighted(list) => list.sample(rng).ok().cloned(),
            Self::RandomBlock(set) => {
                let name = match set {
                    BlockSet::Blocks(names) => {
                        if names.is_empty() {
                            return None;
                        }
                        &names[rng.next_int_bound(names.len() as i32).ok()? as usize]
                    }
                    BlockSet::Tag(tag) => {
                        let members = items.block_tags.get(tag)?;
                        if members.is_empty() {
                            return None;
                        }
                        let mut ordered: Vec<&String> = members.iter().collect();
                        ordered.sort_unstable();
                        ordered[rng.next_int_bound(ordered.len() as i32).ok()? as usize]
                    }
                };
                let default = registry.default_state(name)?;
                registry.state(default).cloned()
            }
            Self::Rotated { source, direction } => {
                let dir = match direction {
                    Some(d) => *d,
                    None => rng.next_int_bound(6).ok()? as usize,
                };
                let state = source.get_state(items, registry, around, rng);
                Some(rotate_state(registry, state, dir))
            }
            Self::RandomizedInt {
                source,
                property,
                values,
            } => {
                let mut state = source.get_state(items, registry, around, rng);
                if state
                    .properties
                    .get(property)
                    .is_some_and(|v| v.parse::<i32>().is_ok())
                {
                    let sampled = values.sample(rng).ok()?;
                    let mut candidate = state.clone();
                    candidate
                        .properties
                        .insert(property.clone(), sampled.to_string());
                    if registry.resolve(&candidate).is_ok() {
                        state = candidate;
                    }
                }
                Some(state)
            }
            Self::Noise(noise) => noise.sample(rng, around.pos()),
        }
    }
}

impl Transformers {
    /// The prepared registry for standalone probes and pre-world resources.
    pub fn load(root: &Path, registry: &BlockRegistry) -> Result<Self> {
        use crate::lan::data::world::read;
        let overlay = &horizon_world::loot::PackOverlay::NONE;
        let transforms = read(root, overlay, "block_transformer")?;
        let providers = read(root, overlay, "worldgen/block_state_provider")?;
        Ok(Self::from_entries(
            registry,
            transforms.iter().map(|(id, v, _)| (id.as_str(), v)),
            providers.iter().map(|(id, v, _)| (id.as_str(), v)),
        )?)
    }

    /// Resolve every branch before publishing the transform table. A missing
    /// provider must not silently shorten the list and shift its indices.
    pub fn from_entries<'a>(
        registry: &BlockRegistry,
        entries: impl Iterator<Item = (&'a str, &'a Value)>,
        providers: impl Iterator<Item = (&'a str, &'a Value)>,
    ) -> std::result::Result<Self, Refused> {
        let named = providers.collect();
        let mut transformers = HashMap::new();
        for (id, list) in entries {
            validate(list).map_err(|why| Refused::new("block_transformer", id, why))?;
            let mut transforms = Vec::new();
            for (i, t) in list.as_array().unwrap().iter().enumerate() {
                transforms.push(Transform::bind(t, registry, &named).ok_or_else(|| {
                    let why = format!("invalid block_state_provider in entry {i}");
                    Refused::new("block_transformer", id, why)
                })?);
            }
            transformers.insert(id.to_owned(), transforms);
        }
        Ok(Self { transformers })
    }

    pub fn contains(&self, id: &str) -> bool {
        self.transformers.contains_key(id)
    }

    /// `BlockTransformer.transformBlock` without the world writes: the first
    /// transform that allows the clicked face and provides a state, with its
    /// index.
    pub fn apply<'a>(
        &'a self,
        items: &Items,
        registry: &BlockRegistry,
        id: &str,
        face: &str,
        around: &dyn Around,
    ) -> Option<(usize, &'a Transform, BlockState)> {
        let mut rng = LegacyRandom::new(around.random_seed());
        self.apply_with_random(items, registry, id, face, around, &mut rng)
    }

    /// A server action uses the level's random stream for state providers.
    pub fn apply_with_random<'a>(
        &'a self,
        items: &Items,
        registry: &BlockRegistry,
        id: &str,
        face: &str,
        around: &dyn Around,
        rng: &mut impl RandomSource,
    ) -> Option<(usize, &'a Transform, BlockState)> {
        self.transformers
            .get(id)?
            .iter()
            .enumerate()
            .filter(|(_, t)| t.allows(face))
            .find_map(|(i, t)| Some((i, t, t.provider.state(items, registry, around, rng)?)))
    }

    /// `HoneycombItem.getWaxed`: the waxed twin of a copper block, found from
    /// the axe's wax-off transforms (`WAX_OFF_BY_BLOCK` is the inverse of
    /// `WAXABLES`).
    pub fn waxed(&self, registry: &BlockRegistry, old: &BlockState) -> Option<BlockState> {
        for transform in self.transformers.get("minecraft:axe")? {
            if transform.particle != "wax_off" {
                continue;
            }
            let Provider::Rules(rules, _) = &transform.provider else {
                continue;
            };
            for (predicate, then) in rules {
                if let (Predicate::Blocks(names, _), Provider::Copy(source)) = (predicate, then)
                    && let Provider::State(unwaxed) = &**source
                    && unwaxed.name == old.name
                    && let Some(waxed) = names.first()
                {
                    let target = registry
                        .default_state(waxed)
                        .and_then(|id| registry.state(id))?
                        .clone();
                    return with_properties_of(registry, target, old);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn test_registry() -> BlockRegistry {
        let json = br#"{"defaults":{
            "minecraft:air":0,
            "minecraft:stone":1,
            "minecraft:dirt":2,
            "minecraft:water":3,
            "minecraft:oak_log":4,
            "minecraft:snow":7,
            "minecraft:emerald_block":9,
            "minecraft:bedrock":10
        },"states":[
            ["minecraft:air",true,false,"x","minecraft:air"],
            ["minecraft:stone",false,false,"x","minecraft:stone"],
            ["minecraft:dirt",false,false,"x","minecraft:dirt"],
            ["minecraft:water",false,true,"x",{"id":"minecraft:water","properties":{"level":"0"}}],
            ["minecraft:oak_log",false,false,"x",{"id":"minecraft:oak_log","properties":{"axis":"y"}}],
            ["minecraft:oak_log",false,false,"x",{"id":"minecraft:oak_log","properties":{"axis":"x"}}],
            ["minecraft:oak_log",false,false,"x",{"id":"minecraft:oak_log","properties":{"axis":"z"}}],
            ["minecraft:snow",false,false,"x",{"id":"minecraft:snow","properties":{"layers":"1"}}],
            ["minecraft:snow",false,false,"x",{"id":"minecraft:snow","properties":{"layers":"4"}}],
            ["minecraft:emerald_block",false,false,"x","minecraft:emerald_block"],
            ["minecraft:bedrock",false,false,"x","minecraft:bedrock"]
        ]}"#;
        BlockRegistry::from_facts_json(&json[..]).unwrap()
    }

    struct Probe {
        pos: [i32; 3],
        biome: &'static str,
        origin: BlockState,
        above: BlockState,
    }

    impl Around for Probe {
        fn state(&self, offset: [i32; 3]) -> BlockState {
            match offset {
                [0, 0, 0] => self.origin.clone(),
                [0, 1, 0] => self.above.clone(),
                _ => BlockState {
                    name: "minecraft:stone".into(),
                    properties: Default::default(),
                },
            }
        }
        fn pos(&self) -> [i32; 3] {
            self.pos
        }
        fn biome(&self, _: [i32; 3]) -> Option<String> {
            Some(self.biome.into())
        }
    }

    #[test]
    fn binds_and_evaluates_all_vanilla_providers_and_predicates() {
        let registry = test_registry();
        let items = Items::empty();
        let default_state = |name: &str| {
            registry
                .state(registry.default_state(name).unwrap())
                .unwrap()
                .clone()
        };

        let named_weighted = json!({
            "type": "minecraft:weighted",
            "entries": [{"weight": 1, "data": {"id": "minecraft:stone"}}]
        });
        let all_providers = json!([
            {"block_state_provider": "fixture:weighted"},
            {"block_state_provider": {"type": "minecraft:random_block", "blocks": ["minecraft:dirt"]}},
            {"block_state_provider": {"type": "minecraft:rotated", "state": {"type": "minecraft:simple", "state": "minecraft:oak_log"}, "direction": "east"}},
            {"block_state_provider": {"type": "minecraft:randomized_int", "source": {"type": "minecraft:simple", "state": "minecraft:snow"}, "property": "layers", "values": 4}},
            {"block_state_provider": {"type": "minecraft:noise", "seed": 42, "noise": {"base_octave": -2}, "scale": 1.0, "states": ["minecraft:stone"]}},
            {"block_state_provider": {"type": "minecraft:noise_threshold", "seed": 42, "noise": {"base_octave": -2}, "scale": 1.0, "threshold": 0.0, "high_chance": 1.0, "default_state": "minecraft:stone", "low_states": ["minecraft:dirt"], "high_states": ["minecraft:dirt"]}},
            {"block_state_provider": {"type": "minecraft:dual_noise", "seed": 42, "noise": {"base_octave": -2}, "scale": 1.0, "variety": [1, 2], "slow_noise": {"base_octave": -2}, "slow_scale": 1.0, "states": ["minecraft:emerald_block"]}}
        ]);
        let predicated = json!([{
            "block_state_provider": {
                "type": "minecraft:rule_based",
                "rules": [{
                    "if_true": {
                        "type": "minecraft:all_of",
                        "predicates": [
                            {"type": "minecraft:height_range", "min_inclusive": {"absolute": 60}, "max_inclusive": {"absolute": 70}},
                            {"type": "minecraft:inside_world_bounds", "offset": [0, 0, 0]},
                            {"type": "minecraft:matching_biomes", "biomes": "minecraft:plains"},
                            {"type": "minecraft:matching_fluids", "fluids": "minecraft:water", "offset": [0, 1, 0]},
                            {"type": "minecraft:solid", "offset": [0, 0, 0]},
                            {"type": "minecraft:replaceable", "offset": [0, 1, 0]},
                            {"type": "minecraft:has_sturdy_face", "direction": "up", "offset": [0, 0, 0]},
                            {"type": "minecraft:would_survive", "state": "minecraft:dirt", "offset": [0, 1, 0]},
                            {"type": "minecraft:unobstructed", "offset": [0, 0, 0]},
                            {"type": "minecraft:volume_match", "min": [0, 0, 0], "max": [0, 1, 0], "match": {"type": "minecraft:not", "predicate": {"type": "minecraft:matching_blocks", "blocks": "minecraft:bedrock"}}}
                        ]
                    },
                    "then": {"type": "minecraft:simple", "state": "minecraft:emerald_block"}
                }]
            }
        }]);
        let rotated = json!([{
            "block_state_provider": {"type": "minecraft:rotated", "state": {"type": "minecraft:simple", "state": "minecraft:oak_log"}, "direction": "east"}
        }]);
        let rand_int = json!([{
            "block_state_provider": {"type": "minecraft:randomized_int", "source": {"type": "minecraft:simple", "state": "minecraft:snow"}, "property": "layers", "values": 4}
        }]);

        let transformers = Transformers::from_entries(
            &registry,
            [
                ("fixture:weighted_tool", &all_providers),
                ("fixture:predicated", &predicated),
                ("fixture:rotated", &rotated),
                ("fixture:rand_int", &rand_int),
            ]
            .into_iter(),
            [("fixture:weighted", &named_weighted)].into_iter(),
        )
        .expect("all vanilla block_state_provider and block_predicate types should bind");

        let matching = Probe {
            pos: [0, 64, 0],
            biome: "minecraft:plains",
            origin: default_state("minecraft:dirt"),
            above: default_state("minecraft:water"),
        };
        let too_high = Probe {
            pos: [0, 100, 0],
            biome: "minecraft:plains",
            origin: default_state("minecraft:dirt"),
            above: default_state("minecraft:water"),
        };

        assert_eq!(
            transformers
                .apply(&items, &registry, "fixture:weighted_tool", "up", &matching)
                .unwrap()
                .2
                .name,
            "minecraft:stone"
        );
        assert_eq!(
            transformers
                .apply(&items, &registry, "fixture:predicated", "up", &matching)
                .unwrap()
                .2
                .name,
            "minecraft:emerald_block"
        );
        assert!(
            transformers
                .apply(&items, &registry, "fixture:predicated", "up", &too_high)
                .is_none()
        );
        let rot = transformers
            .apply(&items, &registry, "fixture:rotated", "up", &matching)
            .unwrap()
            .2;
        assert_eq!(rot.name, "minecraft:oak_log");
        assert_eq!(rot.properties.get("axis").map(String::as_str), Some("x"));

        let snow = transformers
            .apply(&items, &registry, "fixture:rand_int", "up", &matching)
            .unwrap()
            .2;
        assert_eq!(snow.name, "minecraft:snow");
        assert_eq!(snow.properties.get("layers").map(String::as_str), Some("4"));
    }

    #[test]
    fn weighted_fallbacks_share_the_level_stream_at_a_fixed_position() {
        let registry = test_registry();
        let items = Items::empty();
        let providers = HashMap::new();
        let id = "fixture:tool";
        let probe = Probe {
            pos: [0; 3],
            biome: "minecraft:plains",
            origin: state_or_block(&json!("minecraft:dirt"), &registry).unwrap(),
            above: state_or_block(&json!("minecraft:air"), &registry).unwrap(),
        };
        let weighted = json!({"block_state_provider": {
            "type": "minecraft:weighted",
            "entries": [
                {"weight": 1, "data": "minecraft:stone"},
                {"weight": 1, "data": "minecraft:emerald_block"}
            ]
        }});
        let mut appenders = BlockTransformAppenders::default();
        appenders
            .insert(&registry, &providers, id, &weighted)
            .unwrap();
        let mut transformables = Transformables::default();
        transformables
            .insert(&registry, &providers, "minecraft:dirt", id, &weighted)
            .unwrap();

        // java.util.Random(11) gives 1, 1, 0, 0 for four nextInt(2) draws.
        let mut random = LegacyRandom::new(11);
        for expected in ["minecraft:emerald_block", "minecraft:stone"] {
            let (_, appended) = appenders
                .apply_with_random(&items, &registry, id, "up", &probe, &mut random)
                .unwrap();
            let (_, mapped) = transformables
                .apply_with_random(&items, &registry, id, "up", &probe, &mut random)
                .unwrap();
            assert_eq!(appended.name, expected);
            assert_eq!(mapped.name, expected);
        }
        assert_eq!(random.next_int(), -1_591_288_030);
    }

    #[test]
    fn appenders_match_a_tag_predicate_and_keep_list_order() {
        let registry = test_registry();
        let mut items = Items::empty();
        items.block_tags.insert(
            "fixture:appendable".into(),
            ["minecraft:dirt".into()].into_iter().collect(),
        );
        let default_state = |name: &str| {
            registry
                .state(registry.default_state(name).unwrap())
                .unwrap()
                .clone()
        };
        let probe = Probe {
            pos: [0, 64, 0],
            biome: "minecraft:plains",
            origin: default_state("minecraft:dirt"),
            above: default_state("minecraft:air"),
        };
        let providers = HashMap::new();
        let mut appenders = BlockTransformAppenders::default();
        appenders
            .insert(
                &registry,
                &providers,
                "minecraft:axe",
                &json!({
                    "block_state_provider": {
                        "type": "minecraft:rule_based",
                        "rules": [{
                            "if_true": {
                                "type": "minecraft:matching_blocks",
                                "blocks": "#fixture:appendable"
                            },
                            "then": {"id": "minecraft:stone"}
                        }]
                    },
                    "sound": "minecraft:item.axe.strip",
                    "item_damage_per_use": 1
                }),
            )
            .unwrap();
        appenders
            .insert(
                &registry,
                &providers,
                "minecraft:axe",
                &json!({"block_state_provider": {"id": "minecraft:emerald_block"}}),
            )
            .unwrap();
        let (transform, state) = appenders
            .apply(&items, &registry, "minecraft:axe", "up", &probe)
            .expect("the tag predicate matches dirt");
        assert_eq!(state.name, "minecraft:stone");
        assert_eq!(transform.sound, "minecraft:item.axe.strip");
        assert_eq!(transform.damage, 1);

        let stone = Probe {
            origin: default_state("minecraft:stone"),
            ..probe
        };
        assert_eq!(
            appenders
                .apply(&items, &registry, "minecraft:axe", "up", &stone)
                .unwrap()
                .1
                .name,
            "minecraft:emerald_block"
        );
        assert!(
            BlockTransformAppenders::default()
                .apply(&items, &registry, "minecraft:axe", "up", &stone)
                .is_none()
        );
        assert!(
            appenders
                .insert(
                    &registry,
                    &providers,
                    "minecraft:axe",
                    &json!({"sound": "minecraft:item.axe.strip"}),
                )
                .is_err()
        );
    }
}
