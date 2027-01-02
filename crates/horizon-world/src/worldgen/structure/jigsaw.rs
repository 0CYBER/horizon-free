//! Template pools, pool elements and JigsawPlacement.
use horizon_core::{
    geometry::Direction,
    position::BlockPos,
    random::{LegacyRandom, RandomSource, position_seed},
};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    rc::Rc,
    sync::{Arc, Mutex, OnceLock, RwLock},
};
use {
    super::{
        LazyTemplate, Mirror, Rotation, StructureResources, StructureTemplate,
        corner_constraint::CornerConstraint,
        processor::{PlaceSettings, Processor, ProcessorList, place_in_world},
    },
    horizon_core::bounding_box::BoundingBox,
};
use {
    crate::{
        heightmap::HeightmapType,
        worldgen::{
            DecodeError,
            block_feature::FeatureBlockBindings,
            feature::FeatureWorld,
            placement::{PlacementContext, PlacementQueryError},
        },
    },
    horizon_core::nbt::{Compound, Tag},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Projection {
    Rigid,
    TerrainMatching,
}
impl Projection {
    /// `StructureTemplatePool.Projection.getSerializedName`.
    pub fn saved_name(self) -> &'static str {
        match self {
            Self::Rigid => "rigid",
            Self::TerrainMatching => "terrain_matching",
        }
    }
}
/// A mod codec validates its own definition and supplies a delegate. Only
/// definitions, never these callbacks, are part of a saved element.
pub type PoolElementCodec = dyn Fn(&Compound) -> Result<Compound, String> + Send + Sync;
pub type PoolElementTypes = BTreeMap<String, Arc<PoolElementCodec>>;
pub(super) static POOL_ELEMENT_TYPES: OnceLock<Arc<PoolElementTypes>> = OnceLock::new();

/// Publish the startup registrations once, before creating structure resources.
pub fn install_pool_element_types(types: PoolElementTypes) -> Result<(), Arc<PoolElementTypes>> {
    POOL_ELEMENT_TYPES.set(Arc::new(types))
}

#[derive(Clone, Debug)]
pub enum PoolElement {
    Empty,
    Custom {
        source: Tag,
        delegate: Box<PoolElement>,
    },
    Single {
        template: LazyTemplate,
        processors: ProcessorList,
        /// The element's `processors` as written: a list id or an inline list,
        /// saved back as it was.
        processors_source: Value,
        legacy: bool,
        projection: Projection,
        waterlogging: Option<bool>,
        /// The piece's own terrain kernel in a structure that has one
        /// (`"horizon:enhanced_terrain_adaptation"`).
        enhanced_terrain: Option<Arc<super::enhanced_terrain::Adaptation>>,
        /// getGroundLevelDelta: 1, or Formations' `ground_level`
        /// (`"horizon:ground_level"`).
        ground_level: i32,
        corner_constraint: Option<Arc<CornerConstraint>>,
    },
    Feature {
        /// A placed feature's id, or an inline definition as JSON
        /// (`FeatureCatalog::placed_holder`).
        feature: String,
        projection: Projection,
        corner_constraint: Option<Arc<CornerConstraint>>,
    },
    List {
        elements: Vec<PoolElement>,
        projection: Projection,
        corner_constraint: Option<Arc<CornerConstraint>>,
    },
}
#[derive(Clone, Debug)]
pub struct Jigsaw<'a> {
    pub pos: [i32; 3],
    pub front: Direction,
    pub top: Direction,
    pub rollable: bool,
    pub name: Option<std::borrow::Cow<'a, str>>,
    pub pool: std::borrow::Cow<'a, str>,
    pub target: std::borrow::Cow<'a, str>,
    pub placement_priority: i32,
    pub selection_priority: i32,
}
fn direction(name: &str) -> Direction {
    match name {
        "down" => Direction::Down,
        "up" => Direction::Up,
        "north" => Direction::North,
        "south" => Direction::South,
        "west" => Direction::West,
        _ => Direction::East,
    }
}
fn opposite(d: Direction) -> Direction {
    match d {
        Direction::Down => Direction::Up,
        Direction::Up => Direction::Down,
        Direction::North => Direction::South,
        Direction::South => Direction::North,
        Direction::West => Direction::East,
        Direction::East => Direction::West,
    }
}
pub(super) fn step(d: Direction) -> [i32; 3] {
    let n = d.normal();
    [n[0], n[1], n[2]]
}
/// Util.shuffle.
pub(super) fn shuffle<T>(list: &mut [T], random: &mut impl RandomSource) {
    for i in (2..=list.len()).rev() {
        let swap = random.next_int_bound(i as i32).unwrap_or(0) as usize;
        list.swap(i - 1, swap);
    }
}
fn pool_id(value: &Value) -> Result<String, DecodeError> {
    crate::worldgen::density::identifier(
        value
            .as_str()
            .ok_or(DecodeError::Field("pool element identifier"))?,
    )
}

fn projection(value: &Value) -> Result<Projection, DecodeError> {
    match value["projection"].as_str() {
        Some("rigid") => Ok(Projection::Rigid),
        Some("terrain_matching") => Ok(Projection::TerrainMatching),
        _ => Err(DecodeError::Field("pool element projection")),
    }
}
impl PoolElement {
    fn decode(
        value: &Value,
        resources: &StructureResources,
        bindings: &FeatureBlockBindings,
        inherited: Option<Projection>,
    ) -> Result<Self, DecodeError> {
        Self::decode_nested(value, None, resources, bindings, inherited, 0)
    }

    // Saved pieces and manual definitions can carry widths and typed arrays
    // that do not exist in JSON. Keep their original tags for mod codecs.
    fn decode_nested(
        value: &Value,
        original: Option<&Tag>,
        resources: &StructureResources,
        bindings: &FeatureBlockBindings,
        inherited: Option<Projection>,
        codec_depth: usize,
    ) -> Result<Self, DecodeError> {
        let kind = value["element_type"].as_str().unwrap_or_default();
        // Prefer a mod's own registered loader over a carried pack's
        // compatibility fallback for that same namespace.
        if !kind.starts_with("minecraft:")
            && let Some(codec) = resources
                .pool_element_types
                .as_ref()
                .and_then(|types| types.get(kind))
        {
            // A decoder can emit itself, even through a list. Count only
            // decoder expansions, keeping existing data-pack nesting valid.
            if codec_depth >= 32 {
                return Err(DecodeError::Field("pool element codec recursion"));
            }
            let invalid = |e| DecodeError::Registry(format!("{kind}: {e}"));
            let source = match original {
                Some(tag) => tag.clone(),
                None => horizon_core::json_nbt::json_to_tag(value)
                    .map_err(|e| invalid(e.to_string()))?,
            };
            horizon_core::nbt::validate_component_value(&source).map_err(invalid)?;
            let Tag::Compound(data) = &source else {
                return Err(DecodeError::Field("pool element definition"));
            };
            let definition = Tag::Compound(codec(data).map_err(invalid)?);
            let nested = horizon_core::json_nbt::tag_to_json(&definition)
                .map_err(|e| invalid(e.to_string()))?;
            let delegate = Self::decode_nested(
                &nested,
                Some(&definition),
                resources,
                bindings,
                inherited,
                codec_depth + 1,
            )?;
            return Ok(Self::Custom {
                source,
                delegate: Box::new(delegate),
            });
        }
        let projection = || match inherited {
            Some(p) => Ok(p),
            None => projection(value),
        };
        let corner_constraint = || {
            value
                .get("corner_constraint")
                .map(|v| CornerConstraint::decode(v).map(Arc::new))
                .transpose()
        };
        Ok(match kind {
            "minecraft:empty_pool_element" => Self::Empty,
            // Lithostitched's elements place what their `delegate` places;
            // their limits are the pool entry's (`Pool::limits`).
            "lithostitched:limited" | "lithostitched:guaranteed" | "lithostitched:delegating" => {
                Self::decode_nested(
                    &value["delegate"],
                    original.and_then(|tag| tag.get("delegate")),
                    resources,
                    bindings,
                    inherited,
                    codec_depth,
                )?
            }
            // YUNG's API's element places what a single element places; its
            // own fields are the pool entry's rules (`Pool::rules`).
            "minecraft:single_pool_element"
            | "minecraft:legacy_single_pool_element"
            | "yungsapi:yung_single_element" => {
                let location = pool_id(&value["location"])?;
                Self::Single {
                    template: resources.lazy_template(&location),
                    processors: ProcessorList::decode(
                        &value["processors"].to_string(),
                        resources,
                        bindings,
                    )?,
                    processors_source: value["processors"].clone(),
                    legacy: kind == "minecraft:legacy_single_pool_element",
                    projection: projection()?,
                    waterlogging: match value
                        .get("override_liquid_settings")
                        .and_then(Value::as_str)
                    {
                        Some("apply_waterlogging") => Some(true),
                        Some("ignore_waterlogging") => Some(false),
                        _ => None,
                    },
                    enhanced_terrain: value
                        .get("horizon:enhanced_terrain_adaptation")
                        .map(|a| super::enhanced_terrain::Adaptation::decode(a).map(Arc::new))
                        .transpose()?,
                    ground_level: match value.get("horizon:ground_level") {
                        None => 1,
                        Some(v) => v
                            .as_u64()
                            .and_then(|g| i32::try_from(g).ok())
                            .ok_or(DecodeError::Field("horizon:ground_level"))?,
                    },
                    corner_constraint: corner_constraint()?,
                }
            }
            "minecraft:feature_pool_element" => Self::Feature {
                feature: match &value["feature"] {
                    inline @ Value::Object(_) => inline.to_string(),
                    id => pool_id(id)?,
                },
                projection: projection()?,
                corner_constraint: corner_constraint()?,
            },
            "minecraft:list_pool_element" => {
                let p = projection()?;
                let originals = match original.and_then(|tag| tag.get("elements")) {
                    Some(Tag::List(items)) => items.as_slice(),
                    _ => &[],
                };
                Self::List {
                    elements: value["elements"]
                        .as_array()
                        .ok_or(DecodeError::Field("list elements"))?
                        .iter()
                        .enumerate()
                        .map(|(i, e)| {
                            Self::decode_nested(
                                e,
                                originals.get(i),
                                resources,
                                bindings,
                                Some(p),
                                codec_depth,
                            )
                        })
                        .collect::<Result<_, _>>()?,
                    projection: p,
                    corner_constraint: corner_constraint()?,
                }
            }
            _ => return Err(DecodeError::Field("pool element type")),
        })
    }
    /// The element used for placement rules. Keep the original definition
    /// even when a registered wrapper delegates to an empty pool element.
    pub(super) fn resolved(&self) -> &Self {
        match self {
            Self::Custom { delegate, .. } => delegate.resolved(),
            _ => self,
        }
    }

    /// `StructurePoolElement.CODEC`'s encoding, as a jigsaw piece saves it.
    pub fn save(&self) -> Tag {
        let text = |s: &str| Tag::String(s.into());
        match self {
            Self::Empty => Tag::compound([("element_type", text("minecraft:empty_pool_element"))]),
            Self::Custom { source, .. } => source.clone(),
            Self::Single {
                template,
                processors_source,
                legacy,
                projection,
                waterlogging,
                enhanced_terrain,
                ground_level,
                corner_constraint,
                ..
            } => {
                let kind = if *legacy {
                    "minecraft:legacy_single_pool_element"
                } else {
                    "minecraft:single_pool_element"
                };
                let mut entries = vec![
                    ("element_type", text(kind)),
                    ("location", text(&template.location)),
                    (
                        "processors",
                        super::processor::json_to_nbt(processors_source),
                    ),
                    ("projection", text(projection.saved_name())),
                ];
                if let Some(apply) = waterlogging {
                    let settings = if *apply {
                        "apply_waterlogging"
                    } else {
                        "ignore_waterlogging"
                    };
                    entries.push(("override_liquid_settings", text(settings)));
                }
                // This encoding also supplies manual pool entries to a mod.
                // Preserve carried placement settings without adding keys to
                // ordinary vanilla elements.
                if *ground_level != 1 {
                    entries.push(("horizon:ground_level", Tag::Int(*ground_level)));
                }
                if let Some(terrain) = enhanced_terrain {
                    entries.push((
                        "horizon:enhanced_terrain_adaptation",
                        super::processor::json_to_nbt(&terrain.definition),
                    ));
                }
                with_corners(entries, corner_constraint.as_deref())
            }
            Self::Feature {
                feature,
                projection,
                corner_constraint,
            } => with_corners(
                vec![
                    ("element_type", text("minecraft:feature_pool_element")),
                    (
                        "feature",
                        match serde_json::from_str::<Value>(feature) {
                            Ok(inline @ Value::Object(_)) => super::processor::json_to_nbt(&inline),
                            _ => text(feature),
                        },
                    ),
                    ("projection", text(projection.saved_name())),
                ],
                corner_constraint.as_deref(),
            ),
            Self::List {
                elements,
                projection,
                corner_constraint,
            } => with_corners(
                vec![
                    ("element_type", text("minecraft:list_pool_element")),
                    (
                        "elements",
                        Tag::List(elements.iter().map(Self::save).collect()),
                    ),
                    ("projection", text(projection.saved_name())),
                ],
                corner_constraint.as_deref(),
            ),
        }
    }
    pub fn projection(&self) -> Projection {
        match self {
            Self::Empty => Projection::TerrainMatching,
            Self::Custom { delegate, .. } => delegate.projection(),
            Self::Single { projection, .. }
            | Self::Feature { projection, .. }
            | Self::List { projection, .. } => *projection,
        }
    }
    pub fn size(&self, rotation: Rotation) -> [i32; 3] {
        match self {
            Self::Empty | Self::Feature { .. } => [0; 3],
            Self::Custom { delegate, .. } => delegate.size(rotation),
            Self::Single { template, .. } => template.size(rotation),
            Self::List { elements, .. } => elements.iter().fold([0; 3], |acc, e| {
                let s = e.size(rotation);
                std::array::from_fn(|i| acc[i].max(s[i]))
            }),
        }
    }
    pub fn bounding_box(&self, position: [i32; 3], rotation: Rotation) -> BoundingBox {
        match self {
            Self::Empty => BoundingBox::new(position, position),
            Self::Custom { delegate, .. } => delegate.bounding_box(position, rotation),
            Self::Feature { .. } => BoundingBox::new(position, position),
            Self::Single { template, .. } => {
                template.bounding_box(position, rotation, [0; 3], Mirror::None)
            }
            Self::List { elements, .. } => {
                let mut boxes = elements
                    .iter()
                    .filter(|e| !matches!(e.resolved(), Self::Empty))
                    .map(|e| e.bounding_box(position, rotation));
                let mut first = boxes.next().unwrap_or(BoundingBox::new(position, position));
                for b in boxes {
                    first.encapsulate(&b);
                }
                first
            }
        }
    }
    /// getShuffledJigsawBlocks.
    pub fn shuffled_jigsaws<'a>(
        &'a self,
        resources: &StructureResources,
        position: [i32; 3],
        rotation: Rotation,
        random: &mut impl RandomSource,
    ) -> Vec<Jigsaw<'a>> {
        match self {
            Self::Empty => Vec::new(),
            Self::Custom { delegate, .. } => {
                delegate.shuffled_jigsaws(resources, position, rotation, random)
            }
            Self::Feature { .. } => vec![Jigsaw {
                pos: position,
                front: Direction::Down,
                top: Direction::South,
                rollable: true,
                name: None,
                pool: "minecraft:empty".into(),
                target: "minecraft:empty".into(),
                placement_priority: 0,
                selection_priority: 0,
            }],
            Self::List { elements, .. } => elements
                .first()
                .map(|e| e.shuffled_jigsaws(resources, position, rotation, random))
                .unwrap_or_default(),
            Self::Single { template, .. } => {
                let mut jigsaws = template_jigsaws(resources, template, position, rotation);
                shuffle(&mut jigsaws, random);
                jigsaws.sort_by_key(|j| std::cmp::Reverse(j.selection_priority));
                jigsaws
            }
        }
    }
    /// This element's or its delegate's `corner_constraint`.
    fn corner_constraint(&self) -> Option<&CornerConstraint> {
        match self {
            Self::Empty => None,
            Self::Custom { delegate, .. } => delegate.corner_constraint(),
            Self::Single {
                corner_constraint, ..
            }
            | Self::Feature {
                corner_constraint, ..
            }
            | Self::List {
                corner_constraint, ..
            } => corner_constraint.as_deref(),
        }
    }
    /// Whether the element may stand in `bounds`, by its `corner_constraint`.
    pub(super) fn corners_allow(
        &self,
        bounds: BoundingBox,
        context: &mut (impl JigsawContext + ?Sized),
    ) -> bool {
        self.corner_constraint().is_none_or(|constraint| {
            constraint.test(bounds, |function, pos| context.density(function, pos))
        })
    }
    /// `StructurePoolElement.getGroundLevelDelta` for this element or its delegate.
    pub fn ground_level_delta(&self) -> i32 {
        match self {
            Self::Custom { delegate, .. } => delegate.ground_level_delta(),
            Self::Single { ground_level, .. } => *ground_level,
            _ => 1,
        }
    }
    /// The piece's own terrain kernel, in place of its structure's.
    pub fn enhanced_terrain(&self) -> Option<&super::enhanced_terrain::Adaptation> {
        match self {
            Self::Custom { delegate, .. } => delegate.enhanced_terrain(),
            Self::Single {
                enhanced_terrain, ..
            } => enhanced_terrain.as_deref(),
            _ => None,
        }
    }
}
fn with_corners(
    mut entries: Vec<(&str, Tag)>,
    corner_constraint: Option<&CornerConstraint>,
) -> Tag {
    if let Some(constraint) = corner_constraint {
        entries.push((
            "corner_constraint",
            super::processor::json_to_nbt(&constraint.source),
        ));
    }
    Tag::compound(entries)
}
/// `StructureTemplate.getJigsaws`: palette chosen by a position-seeded random.
/// Connector states use plain `BlockState.rotate`, not the placement-only rotate Part.
fn template_jigsaws<'a>(
    resources: &StructureResources,
    template: &'a StructureTemplate,
    position: [i32; 3],
    rotation: Rotation,
) -> Vec<Jigsaw<'a>> {
    if template.palettes().is_empty() {
        return Vec::new();
    }
    let palette = LegacyRandom::new(position_seed(BlockPos::new(
        position[0],
        position[1],
        position[2],
    )))
    .next_int_bound(template.palettes().len() as i32)
    .unwrap_or(0) as usize;
    template
        .jigsaws(palette, &|state| resources.jigsaw_horizontal(state))
        .iter()
        .map(|j| {
            let relative = StructureTemplate::transform(j.pos, Mirror::None, rotation, [0; 3]);
            let pos = std::array::from_fn(|i| relative[i] + position[i]);
            let state = resources.transforms.rotate(j.state, rotation);
            let orientation = resources
                .registry
                .state(state)
                .and_then(|s| s.properties.get("orientation").map(String::as_str))
                .unwrap_or_default();
            let (front, top) = orientation.split_once('_').unwrap_or(("north", "up"));
            Jigsaw {
                pos,
                front: direction(front),
                top: direction(top),
                rollable: j.rollable,
                name: Some(std::borrow::Cow::Borrowed(&j.name)),
                pool: std::borrow::Cow::Borrowed(&j.pool),
                target: std::borrow::Cow::Borrowed(&j.target),
                placement_priority: j.placement_priority,
                selection_priority: j.selection_priority,
            }
        })
        .collect()
}
pub(super) fn can_attach(source: &Jigsaw, target: &Jigsaw) -> bool {
    source.front == opposite(target.front)
        && (source.rollable || source.top == target.top)
        && target
            .name
            .as_ref()
            .is_none_or(|name| *name == source.target)
}

#[derive(Debug)]
pub struct Pool {
    /// Each element repeated by its weight.
    pub(super) templates: Vec<Arc<PoolElement>>,
    /// The entry of `raw` each of `templates` repeats.
    entries: Vec<usize>,
    /// The elements with their weights, in file order (`rawTemplates`).
    pub(super) raw: Vec<(Arc<PoolElement>, i32)>,
    /// Per entry of `raw`: a YUNG element's rules.
    rules: Vec<Rules>,
    /// Per entry of `raw`: a Lithostitched `limited` or `guaranteed`
    /// element's limit.
    limits: Vec<Option<Limit>>,
    /// The entries of `raw` that are Lithostitched's `guaranteed` elements.
    guaranteed: Vec<usize>,
    pub(super) fallback: String,
    max_size: OnceLock<i32>,
}
impl Pool {
    /// `StructureTemplatePool.rawTemplates`, not the expanded draw table.
    pub fn weighted_elements(&self) -> impl ExactSizeIterator<Item = (&PoolElement, i32)> {
        self.raw.iter().map(|(e, w)| (e.as_ref(), *w))
    }
    pub fn fallback(&self) -> &str {
        &self.fallback
    }
    pub(super) fn random_template(&self, random: &mut impl RandomSource) -> Arc<PoolElement> {
        if self.templates.is_empty() {
            return Arc::new(PoolElement::Empty);
        }
        self.templates[random
            .next_int_bound(self.templates.len() as i32)
            .unwrap_or(0) as usize]
            .clone()
    }
    /// YUNG's API's pick: `nextInt` of the entries' total weight, walked in
    /// `order` (indices into `raw`); the entry that takes it below zero.
    fn weighted(&self, order: &[usize], random: &mut impl RandomSource) -> Option<usize> {
        let total: i64 = order.iter().map(|&i| i64::from(self.raw[i].1)).sum();
        let mut pick = crate::worldgen::weighted::draw(total, random)?;
        order.iter().position(|&i| {
            pick -= i64::from(self.raw[i].1);
            pick < 0
        })
    }
    pub(super) fn max_size(&self) -> i32 {
        *self.max_size.get_or_init(|| {
            self.templates
                .iter()
                .filter(|t| !matches!(t.resolved(), PoolElement::Empty))
                .map(|t| t.bounding_box([0; 3], Rotation::None).span()[1])
                .max()
                .unwrap_or(0)
        })
    }
}
/// A `yungsapi:yung_single_element`'s own fields (spec-yungsapi §3, §3.2).
#[derive(Clone, Debug, Default)]
struct Rules {
    /// `name` and `max_count`: the most pieces of that name in one start,
    /// the start not counted.
    limit: Option<(Arc<str>, i32)>,
    /// `is_priority`: tried before the pool's other entries, in the
    /// shuffled order and without a weighted draw.
    priority: bool,
    /// `min_required_depth`: the least depth of the parent piece (the start
    /// is depth 0).
    min_depth: i32,
    /// `ignore_bounds`: placed without the free-space test.
    ignore_bounds: bool,
}
impl Rules {
    fn of(element: &Value) -> Self {
        if element["element_type"] != "yungsapi:yung_single_element" {
            return Self::default();
        }
        Self {
            limit: element["name"]
                .as_str()
                .zip(element["max_count"].as_i64())
                .map(|(name, max)| (name.into(), max as i32)),
            priority: element["is_priority"].as_bool().unwrap_or(false),
            min_depth: element["min_required_depth"].as_i64().unwrap_or(0) as i32,
            ignore_bounds: element["ignore_bounds"].as_bool().unwrap_or(false),
        }
    }
}
/// How many pieces of a Lithostitched `limited` or `guaranteed` element one
/// start may hold, and where (spec-lithostitched §3).
#[derive(Clone, Debug)]
struct Limit {
    /// The pieces counted together: the element itself (its JSON), wherever
    /// it is listed.
    key: Arc<str>,
    max: i32,
    /// The parent piece's least depth (the start is at 0).
    min_depth: i32,
    /// `lithostitched:guaranteed`: tried before its pool's other entries.
    guaranteed: bool,
}
impl Limit {
    fn of(element: &Value) -> Option<Self> {
        let int = |key: &str| {
            element[key]
                .as_i64()
                .map(|v| v.clamp(0, i32::MAX.into()) as i32)
        };
        let (max, guaranteed) = match element["element_type"].as_str()? {
            "lithostitched:limited" => (int("limit")?, false),
            "lithostitched:guaranteed" => (int("count").unwrap_or(1), true),
            _ => return None,
        };
        Some(Self {
            key: element.to_string().into(),
            max,
            min_depth: int("min_depth").unwrap_or(0),
            guaranteed,
        })
    }
    /// Whether one more piece may go below a parent at `depth`.
    fn allows(&self, counts: &HashMap<Arc<str>, i32>, depth: i32) -> bool {
        depth >= self.min_depth && counts.get(&self.key).copied().unwrap_or(0) < self.max
    }
}
/// A pool entry's weight, as `StructureTemplatePool.DIRECT_CODEC` reads it:
/// `Codec.intRange(1, 150).fieldOf("weight")`, a required number taken as
/// Gson's `Number.intValue`. Each unit of weight is one more copy of the
/// element in the pool's draw list.
fn weight(entry: &Value) -> Result<i32, DecodeError> {
    let raw = serde_json::value::to_raw_value(&entry["weight"])?;
    let weight = crate::worldgen::integer(&raw).map_err(|_| DecodeError::Field("weight"))?;
    if (1..=150).contains(&weight) {
        Ok(weight)
    } else {
        Err(DecodeError::Registry(format!(
            "weight: Value {weight} outside of range [1:150]"
        )))
    }
}

/// Lazily decoded template pools.
pub struct Pools {
    raw: BTreeMap<String, String>,
    decoded: RwLock<HashMap<String, Option<Arc<Pool>>>>,
}
impl std::fmt::Debug for Pools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pools")
    }
}
impl Pools {
    pub fn new(raw: BTreeMap<String, String>) -> Self {
        Self {
            raw,
            decoded: RwLock::new(HashMap::new()),
        }
    }
    /// The pool `name`, decoded on first use as `StructureTemplatePool.DIRECT_CODEC`
    /// and its constructor read it, or None for a pool that is missing or does not
    /// decode.
    pub fn get(
        &self,
        name: &str,
        resources: &StructureResources,
        bindings: &FeatureBlockBindings,
    ) -> Option<Arc<Pool>> {
        if let Some(found) = self.decoded.read().unwrap().get(name) {
            return found.clone();
        }
        let pool = self.raw.get(name).and_then(|json| {
            let value: Value = serde_json::from_str(json).ok()?;
            let (mut templates, mut entries, mut raw, mut rules, mut limits) =
                (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
            for entry in value["elements"].as_array()? {
                let decoded = PoolElement::decode(&entry["element"], resources, bindings, None)
                    .and_then(|element| Ok((Arc::new(element), weight(entry)?)));
                let (element, weight) = match decoded {
                    Ok(decoded) => decoded,
                    Err(error) => {
                        // Vanilla refuses the data pack; here every structure using the
                        // pool stops generating, so the reason is the only clue a mod author gets.
                        // Once per pool: each worker decodes its own copy.
                        static WARNED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
                        if WARNED.lock().unwrap().insert(name.to_owned()) {
                            log::warn!("Horizon: template pool {name} is left out: {error}");
                        }
                        return None;
                    }
                };
                for _ in 0..weight {
                    templates.push(element.clone());
                    entries.push(raw.len());
                }
                raw.push((element, weight));
                rules.push(Rules::of(&entry["element"]));
                limits.push(Limit::of(&entry["element"]));
            }
            let guaranteed = (limits.iter().enumerate())
                .filter(|(_, l)| l.as_ref().is_some_and(|l| l.guaranteed))
                .map(|(i, _)| i)
                .collect();
            Some(Arc::new(Pool {
                templates,
                entries,
                raw,
                rules,
                limits,
                guaranteed,
                fallback: value["fallback"]
                    .as_str()
                    .unwrap_or("minecraft:empty")
                    .to_owned(),
                max_size: OnceLock::new(),
            }))
        });
        self.decoded
            .write()
            .unwrap()
            .insert(name.to_owned(), pool.clone());
        pool
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Junction {
    pub source_x: i32,
    pub source_ground_y: i32,
    pub source_z: i32,
    /// Saved only (`JigsawJunction.deltaY`, `destProjection`).
    pub delta_y: i32,
    pub dest_projection: Projection,
}
#[derive(Debug)]
pub struct PoolPiece {
    pub element: Arc<PoolElement>,
    pub position: [i32; 3],
    pub ground_level_delta: i32,
    pub rotation: Rotation,
    pub bounding_box: BoundingBox,
    pub junctions: Vec<Junction>,
    pub waterlogging: bool,
}
impl PoolPiece {
    /// A manually selected element at an absolute position, without start
    /// projection or a random rotation. A mod may generate unique definitions
    /// per piece, so do not retain them all in the world's shared cache.
    pub fn from_element(
        data: Compound,
        position: [i32; 3],
        rotation: Rotation,
        waterlogging: bool,
        resources: &StructureResources,
        bindings: &FeatureBlockBindings,
    ) -> Result<Self, DecodeError> {
        let original = Tag::Compound(data);
        let value = horizon_core::json_nbt::tag_to_json(&original)
            .map_err(|e| DecodeError::Registry(e.to_string()))?;
        let element = Arc::new(PoolElement::decode_nested(
            &value,
            Some(&original),
            resources,
            bindings,
            None,
            0,
        )?);
        if matches!(element.resolved(), PoolElement::Empty) {
            return Err(DecodeError::Field("empty pool piece"));
        }
        Ok(Self {
            bounding_box: element.bounding_box(position, rotation),
            ground_level_delta: element.ground_level_delta(),
            element,
            position,
            rotation,
            waterlogging,
            junctions: Vec::new(),
        })
    }

    /// A piece as a saved start lists it (PoolElementStructurePiece's tag:
    /// `pool_element`, `PosX`/`PosY`/`PosZ`, `rotation`, `ground_level_delta`,
    /// `BB`, `junctions`, `liquid_settings`), in JSON. Harnesses place another
    /// game's layout with it.
    pub fn from_saved(
        v: &Value,
        resources: &StructureResources,
        bindings: &FeatureBlockBindings,
    ) -> Result<Self, DecodeError> {
        Self::read_saved(v, None, resources, bindings)
    }

    pub(crate) fn from_saved_tag(
        tag: &Tag,
        resources: &StructureResources,
        bindings: &FeatureBlockBindings,
    ) -> Result<Self, DecodeError> {
        let mut value = crate::worldgen::generator_structures::tag_json(tag);
        if let (Some(element), Some(json)) =
            (tag.get("pool_element"), value.get_mut("pool_element"))
        {
            restore_inline_booleans(element, json);
        }
        Self::read_saved(&value, tag.get("pool_element"), resources, bindings)
    }

    fn read_saved(
        v: &Value,
        original: Option<&Tag>,
        resources: &StructureResources,
        bindings: &FeatureBlockBindings,
    ) -> Result<Self, DecodeError> {
        let int = |v: &Value, key: &'static str| {
            v[key]
                .as_i64()
                .and_then(|i| i32::try_from(i).ok())
                .ok_or(DecodeError::Field(key))
        };
        let corners: Vec<i32> = v["BB"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| i32::try_from(i.as_i64()?).ok())
            .collect();
        let [x0, y0, z0, x1, y1, z1]: [i32; 6] =
            corners.try_into().map_err(|_| DecodeError::Field("BB"))?;
        let rotation = match v["rotation"].as_str() {
            Some("NONE") => Rotation::None,
            Some("CLOCKWISE_90") => Rotation::Clockwise90,
            Some("CLOCKWISE_180") => Rotation::Clockwise180,
            Some("COUNTERCLOCKWISE_90") => Rotation::Counterclockwise90,
            _ => return Err(DecodeError::Field("rotation")),
        };
        let junctions = v["junctions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|j| {
                Ok(Junction {
                    source_x: int(j, "source_x")?,
                    source_ground_y: int(j, "source_ground_y")?,
                    source_z: int(j, "source_z")?,
                    delta_y: int(j, "delta_y")?,
                    dest_projection: match j["dest_proj"].as_str() {
                        Some("rigid") => Projection::Rigid,
                        Some("terrain_matching") => Projection::TerrainMatching,
                        _ => return Err(DecodeError::Field("dest_proj")),
                    },
                })
            })
            .collect::<Result<_, DecodeError>>()?;
        let value = &v["pool_element"];
        let kind = value["element_type"].as_str().unwrap_or_default();
        // The cache is keyed by JSON. Different mod NBT payloads can have
        // identical JSON, including inside a list element.
        let element = if resources.pool_element_types.as_ref().is_some_and(|types| {
            types.contains_key(kind) || (!types.is_empty() && kind == "minecraft:list_pool_element")
        }) {
            Arc::new(PoolElement::decode_nested(
                value, original, resources, bindings, None, 0,
            )?)
        } else {
            resources.saved_element(value, |element| {
                PoolElement::decode(element, resources, bindings, None)
            })?
        };
        Ok(Self {
            element,
            position: [int(v, "PosX")?, int(v, "PosY")?, int(v, "PosZ")?],
            ground_level_delta: int(v, "ground_level_delta")?,
            rotation,
            bounding_box: BoundingBox::new([x0, y0, z0], [x1, y1, z1]),
            junctions,
            waterlogging: v["liquid_settings"].as_str() != Some("ignore_waterlogging"),
        })
    }
    /// `PoolElementStructurePiece`'s tag (always genDepth 0, no orientation).
    pub fn save(&self) -> Compound {
        let mut tag = super::legacy::piece_tag("minecraft:jigsaw", self.bounding_box, None, 0);
        let junctions = self
            .junctions
            .iter()
            .map(|j| {
                Tag::compound([
                    ("source_x", Tag::Int(j.source_x)),
                    ("source_ground_y", Tag::Int(j.source_ground_y)),
                    ("source_z", Tag::Int(j.source_z)),
                    ("delta_y", Tag::Int(j.delta_y)),
                    (
                        "dest_proj",
                        Tag::String(j.dest_projection.saved_name().into()),
                    ),
                ])
            })
            .collect();
        for (key, value) in [
            ("PosX", Tag::Int(self.position[0])),
            ("PosY", Tag::Int(self.position[1])),
            ("PosZ", Tag::Int(self.position[2])),
            ("ground_level_delta", Tag::Int(self.ground_level_delta)),
            ("pool_element", self.element.save()),
            ("rotation", Tag::String(self.rotation.saved_name().into())),
            ("junctions", Tag::List(junctions)),
        ] {
            tag.insert(key.into(), value);
        }
        // LiquidSettings.APPLY_WATERLOGGING, the default, is not written.
        if !self.waterlogging {
            tag.insert(
                "liquid_settings".into(),
                Tag::String("ignore_waterlogging".into()),
            );
        }
        tag
    }
    pub(super) fn moved(&mut self, dy: i32) {
        self.position[1] += dy;
        self.bounding_box = self.bounding_box.moved([0, dy, 0]);
    }
    /// PoolElementStructurePiece.postProcess.
    pub fn place<W: FeatureWorld + PlacementContext, R: RandomSource>(
        &self,
        world: &mut W,
        resources: &StructureResources,
        random: &mut R,
        chunk_box: BoundingBox,
        reference: [i32; 3],
        keep_jigsaws: bool,
        place_feature: &mut PlaceFeature<'_, W, R>,
    ) -> Result<bool, PlacementQueryError> {
        place_element(
            &self.element,
            world,
            resources,
            random,
            chunk_box,
            self.position,
            reference,
            self.rotation,
            self.waterlogging,
            keep_jigsaws,
            place_feature,
        )
    }
}
static GRAVITY: OnceLock<Processor> = OnceLock::new();
static IGNORE_STRUCTURE_BLOCK: OnceLock<Processor> = OnceLock::new();
static IGNORE_STRUCTURE_AND_AIR: OnceLock<Processor> = OnceLock::new();
fn place_element<W: FeatureWorld + PlacementContext, R: RandomSource>(
    element: &PoolElement,
    world: &mut W,
    resources: &StructureResources,
    random: &mut R,
    chunk_box: BoundingBox,
    position: [i32; 3],
    reference: [i32; 3],
    rotation: Rotation,
    waterlogging: bool,
    keep_jigsaws: bool,
    place_feature: &mut PlaceFeature<'_, W, R>,
) -> Result<bool, PlacementQueryError> {
    match element {
        PoolElement::Empty => Ok(true),
        PoolElement::Custom { delegate, .. } => place_element(
            delegate,
            world,
            resources,
            random,
            chunk_box,
            position,
            reference,
            rotation,
            waterlogging,
            keep_jigsaws,
            place_feature,
        ),
        PoolElement::Feature { feature, .. } => place_feature(world, random, feature, position),
        PoolElement::List { elements, .. } => {
            for e in elements {
                if !place_element(
                    e,
                    world,
                    resources,
                    random,
                    chunk_box,
                    position,
                    reference,
                    rotation,
                    waterlogging,
                    keep_jigsaws,
                    place_feature,
                )? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        PoolElement::Single {
            template,
            processors,
            legacy,
            projection,
            waterlogging: override_liquid,
            ..
        } => {
            let ignore = if *legacy {
                IGNORE_STRUCTURE_AND_AIR.get_or_init(|| {
                    Processor::BlockIgnore(
                        [
                            "minecraft:structure_block".to_owned(),
                            "minecraft:air".to_owned(),
                        ]
                        .into(),
                    )
                })
            } else {
                IGNORE_STRUCTURE_BLOCK.get_or_init(|| {
                    Processor::BlockIgnore(["minecraft:structure_block".to_owned()].into())
                })
            };
            let mut settings = PlaceSettings::new(rotation);
            settings.known_shape = true;
            // SinglePoolElement.getSettings.
            settings.finalize_entities = true;
            settings.bounding_box = Some(chunk_box);
            settings.waterlogging = override_liquid.unwrap_or(waterlogging);
            if !*legacy {
                settings.processors.push(ignore);
            }
            // SinglePoolElement.getSettings: keepJigsaws skips the replacement.
            if !keep_jigsaws {
                settings.processors.push(&Processor::JigsawReplacement);
            }
            settings.processors.extend(processors.0.iter());
            if *projection == Projection::TerrainMatching {
                settings
                    .processors
                    .push(GRAVITY.get_or_init(|| Processor::Gravity {
                        heightmap: HeightmapType::WorldSurfaceWg,
                        offset: -1,
                    }));
            }
            // LegacySinglePoolElement pops the structure-block ignore and
            // appends STRUCTURE_AND_AIR last, after jigsaw replacement.
            if *legacy {
                settings.processors.push(ignore);
            }
            place_in_world(
                world,
                resources,
                template,
                position,
                reference,
                &mut settings,
                Some(random),
                18,
            )
        }
    }
}

/// NBT has no booleans, so an inline feature saved them as bytes: turns them
/// back for the decoders that take only `true` and `false`.
fn restore_inline_booleans(element: &Tag, json: &mut Value) {
    fn restore(tag: &Tag, json: &mut Value) {
        match (tag, json) {
            (Tag::Byte(byte @ (0 | 1)), json) => *json = Value::Bool(*byte == 1),
            (Tag::List(tags), Value::Array(values)) => {
                tags.iter().zip(values).for_each(|(t, v)| restore(t, v));
            }
            (tag, Value::Object(map)) => {
                for (key, v) in map {
                    if let Some(t) = tag.get(key) {
                        restore(t, v);
                    }
                }
            }
            _ => {}
        }
    }
    if let (Some(tag), Some(feature)) = (element.get("feature"), json.get_mut("feature")) {
        restore(tag, feature);
    }
    if let (Some(Tag::List(tags)), Some(Value::Array(values))) =
        (element.get("elements"), json.get_mut("elements"))
    {
        for (tag, value) in tags.iter().zip(values) {
            restore_inline_booleans(tag, value);
        }
    }
}

/// Places a named placed feature (feature pool elements) with the piece random.
pub type PlaceFeature<'a, W, R> =
    dyn FnMut(&mut W, &mut R, &str, [i32; 3]) -> Result<bool, PlacementQueryError> + 'a;

/// The world queries jigsaw assembly needs from the chunk generator.
pub trait JigsawContext {
    /// The level's value of the density function `function` (JSON), for
    /// `corner_constraint`; `None` without a noise router.
    fn density(&mut self, _function: &str, _pos: [i32; 3]) -> Option<f64> {
        None
    }
    fn min_y(&self) -> i32;
    fn max_y(&self) -> i32;
    /// ChunkGenerator.getBaseHeight (getFirstFreeHeight).
    fn base_height(&mut self, x: i32, z: i32, kind: HeightmapType) -> i32;
    /// couldStructureExistInColumn over inclusive block Y bounds.
    fn column_has_valid_biome(&mut self, x: i32, z: i32, min_y: i32, max_y: i32) -> bool;
}
/// How a jigsaw structure draws its pieces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Draws {
    /// JigsawPlacement's.
    Vanilla,
    /// YUNG's API's `yungsapi:yung_jigsaw` (spec-yungsapi §2.1, §3.1, §3.2):
    /// pools are drawn by weight from their file entries, without
    /// replacement, priority entries first, and an element at its
    /// `max_count` or too shallow is skipped.
    Yung,
}

/// The elements a jigsaw tries, in order.
enum Candidates<'a> {
    /// Vanilla: the target pool's weight-expanded entries, then the
    /// fallback's, each shuffled up front. A pool's Lithostitched
    /// `guaranteed` entries come first when it is reached, in file order,
    /// and are not drawn again (spec-lithostitched §3, OPEN-L4).
    Listed {
        target: Option<Batch<'a>>,
        fallback: Batch<'a>,
    },
    /// YUNG's: picks from each pool in turn (the fallback's only once the
    /// target's are spent), each pool's entries shuffled when it is
    /// reached: its priority entries in that order, then weighted picks
    /// from the others.
    Weighted {
        target: Option<&'a Pool>,
        fallback: Option<&'a Pool>,
        current: Option<Drawing<'a>>,
    },
}
/// One vanilla pool's file-order guarantees followed by its weighted draws.
struct Batch<'a> {
    pool: &'a Pool,
    guaranteed: std::slice::Iter<'a, usize>,
    drawn: std::vec::IntoIter<usize>,
}
impl<'a> Batch<'a> {
    fn new(pool: &'a Pool, random: &mut impl RandomSource) -> Self {
        let mut drawn = pool.entries.clone();
        shuffle(&mut drawn, random);
        if !pool.guaranteed.is_empty() {
            drawn.retain(|i| !pool.guaranteed.contains(i));
        }
        Self {
            pool,
            guaranteed: pool.guaranteed.iter(),
            drawn: drawn.into_iter(),
        }
    }

    fn next(&mut self, counts: &HashMap<Arc<str>, i32>, depth: i32) -> Option<Pick> {
        let pool = self.pool;
        let mut entries = self.guaranteed.by_ref().copied().chain(&mut self.drawn);
        entries.find_map(|entry| {
            let limit = pool.limits[entry].as_ref();
            limit.is_none_or(|l| l.allows(counts, depth)).then(|| Pick {
                element: pool.raw[entry].0.clone(),
                name: limit.map(|l| l.key.clone()),
                ignore_bounds: false,
            })
        })
    }
}
/// A YUNG pool being drawn: entries (indices into `raw`) not tried yet.
struct Drawing<'a> {
    pool: &'a Pool,
    priority: VecDeque<usize>,
    others: Vec<usize>,
}
/// An element to try.
struct Pick {
    element: Arc<PoolElement>,
    /// Its YUNG name or Lithostitched limit's key, counted when it is
    /// placed.
    name: Option<Arc<str>>,
    ignore_bounds: bool,
}
impl<'a> Candidates<'a> {
    fn new(
        draws: Draws,
        target: &'a Pool,
        fallback: &'a Pool,
        below_max_depth: bool,
        random: &mut impl RandomSource,
    ) -> Self {
        let target = below_max_depth.then_some(target);
        match draws {
            Draws::Vanilla => Self::Listed {
                target: target.map(|pool| Batch::new(pool, random)),
                fallback: Batch::new(fallback, random),
            },
            Draws::Yung => Self::Weighted {
                target,
                fallback: Some(fallback),
                current: None,
            },
        }
    }
    /// The next element to try for a jigsaw of a piece at `depth`.
    fn next(
        &mut self,
        counts: &HashMap<Arc<str>, i32>,
        depth: i32,
        random: &mut impl RandomSource,
    ) -> Option<Pick> {
        match self {
            Self::Listed { target, fallback } => target
                .as_mut()
                .and_then(|batch| batch.next(counts, depth))
                .or_else(|| fallback.next(counts, depth)),
            Self::Weighted {
                target,
                fallback,
                current,
            } => loop {
                let drawing = match current {
                    Some(d) if !d.priority.is_empty() || !d.others.is_empty() => d,
                    _ => {
                        let pool = target.take().or_else(|| fallback.take())?;
                        let mut order: Vec<usize> = (0..pool.raw.len()).collect();
                        shuffle(&mut order, random);
                        let (priority, others): (Vec<usize>, _) =
                            order.into_iter().partition(|&i| pool.rules[i].priority);
                        *current = Some(Drawing {
                            pool,
                            priority: priority.into(),
                            others,
                        });
                        continue;
                    }
                };
                let entry = match drawing.priority.pop_front() {
                    Some(entry) => entry,
                    None => {
                        let Some(at) = drawing.pool.weighted(&drawing.others, random) else {
                            drawing.others.clear();
                            continue;
                        };
                        drawing.others.remove(at)
                    }
                };
                // spec-yungsapi §3.1 item 8: an empty element ends the
                // jigsaw (the caller's), then `max_count`, then the depth.
                let rules = &drawing.pool.rules[entry];
                if let Some((name, max)) = &rules.limit
                    && counts.get(name).copied().unwrap_or(0) >= *max
                {
                    continue;
                }
                if depth < rules.min_depth {
                    continue;
                }
                let limit = drawing.pool.limits[entry].as_ref();
                if limit.is_some_and(|l| !l.allows(counts, depth)) {
                    continue;
                }
                return Some(Pick {
                    element: drawing.pool.raw[entry].0.clone(),
                    name: (rules.limit.as_ref().map(|(name, _)| name))
                        .or(limit.map(|l| &l.key))
                        .cloned(),
                    ignore_bounds: rules.ignore_bounds,
                });
            },
        }
    }
}

pub struct JigsawConfig<'a> {
    pub start_pool: &'a str,
    pub start_jigsaw: Option<&'a str>,
    pub max_depth: i32,
    pub use_expansion_hack: bool,
    pub project_to: Option<HeightmapType>,
    pub max_distance: [i32; 2],
    pub aliases: &'a BTreeMap<String, String>,
    pub padding: [i32; 2],
    pub waterlogging: bool,
}

/// Free space for children: an inclusive container box minus placed boxes.
#[derive(Debug)]
pub(super) struct Free {
    pub(super) container: BoundingBox,
    pub(super) removed: Vec<BoundingBox>,
}
impl Free {
    /// Whether every point of the (0.25-deflated) box lies in free space.
    pub(super) fn fits(&self, b: &BoundingBox) -> bool {
        (0..3).all(|i| b.min[i] >= self.container.min[i] && b.max[i] <= self.container.max[i])
            && !self.removed.iter().any(|r| r.intersects(b))
    }
}
struct PieceState {
    piece: usize,
    free: Rc<RefCell<Free>>,
    depth: i32,
}

/// JigsawPlacement.addPieces. Returns the structure start position and the
/// pieces, or None when the start is invalid.
pub fn assemble(
    config: &JigsawConfig<'_>,
    context: &mut impl JigsawContext,
    pools: &Pools,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    random: &mut impl RandomSource,
    position: [i32; 3],
) -> Option<([i32; 3], Vec<PoolPiece>)> {
    assemble_drawing(
        Draws::Vanilla,
        config,
        context,
        pools,
        resources,
        bindings,
        random,
        position,
    )
}

/// [`assemble`] with the given draws.
pub fn assemble_drawing(
    draws: Draws,
    config: &JigsawConfig<'_>,
    context: &mut impl JigsawContext,
    pools: &Pools,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    random: &mut impl RandomSource,
    position: [i32; 3],
) -> Option<([i32; 3], Vec<PoolPiece>)> {
    let start = place_start(
        draws, config, context, pools, resources, bindings, random, position,
    )?;
    Some(lay_out_children(
        draws, start, config, context, pools, resources, bindings, random,
    ))
}

/// A jigsaw's start piece in place ([`place_start`]), its children not laid out yet: vanilla's
/// `Structure.GenerationStub`, whose position the structure's biome is checked at before
/// `JigsawPlacement.addPieces` lays the rest out.
pub struct PlacedStart {
    /// The start position (`[centre x, start y, centre z]`).
    pub position: [i32; 3],
    center: PoolPiece,
}

/// The first half of [`assemble_drawing`]: the start piece drawn, rotated, projected to the
/// heightmap and checked against the height limits. None when the start is invalid. The
/// draws it makes come first in `random`, as in `assemble_drawing`.
pub fn place_start(
    draws: Draws,
    config: &JigsawConfig<'_>,
    context: &mut (impl JigsawContext + ?Sized),
    pools: &Pools,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    random: &mut impl RandomSource,
    position: [i32; 3],
) -> Option<PlacedStart> {
    let alias = config.aliases.get(config.start_pool);
    let (rotation, element) = match draws {
        Draws::Vanilla => {
            let rotation = Rotation::random(random);
            let center_pool = alias
                .and_then(|name| pools.get(name, resources, bindings))
                .or_else(|| pools.get(config.start_pool, resources, bindings))?;
            (rotation, center_pool.random_template(random))
        }
        // The entries shuffled, then the rotation, then a weighted pick in
        // the shuffled order.
        Draws::Yung => {
            let name = alias.map_or(config.start_pool, String::as_str);
            let center_pool = pools.get(name, resources, bindings)?;
            let mut order: Vec<usize> = (0..center_pool.raw.len()).collect();
            shuffle(&mut order, random);
            let rotation = Rotation::random(random);
            let entry = order[center_pool.weighted(&order, random)?];
            (rotation, center_pool.raw[entry].0.clone())
        }
    };
    if matches!(element.resolved(), PoolElement::Empty) {
        return None;
    }
    let anchored = match config.start_jigsaw {
        Some(name) => {
            element
                .shuffled_jigsaws(resources, position, rotation, random)
                .into_iter()
                .find(|j| j.name.as_deref() == Some(name))?
                .pos
        }
        None => position,
    };
    let local: [i32; 3] = std::array::from_fn(|i| anchored[i] - position[i]);
    let adjusted: [i32; 3] = std::array::from_fn(|i| position[i] - local[i]);
    let mut center = PoolPiece {
        bounding_box: element.bounding_box(adjusted, rotation),
        ground_level_delta: element.ground_level_delta(),
        element: element.clone(),
        position: adjusted,
        rotation,
        junctions: Vec::new(),
        waterlogging: config.waterlogging,
    };
    let b = center.bounding_box;
    let cx = (b.max[0] + b.min[0]) / 2;
    let cz = (b.max[2] + b.min[2]) / 2;
    let bottom = match config.project_to {
        None => adjusted[1],
        Some(kind) => {
            if !context.column_has_valid_biome(cx, cz, context.min_y(), context.max_y()) {
                return None;
            }
            position[1] + context.base_height(cx, cz, kind)
        }
    };
    let old_ground = b.min[1] + center.ground_level_delta;
    center.moved(bottom - old_ground);
    let b = center.bounding_box;
    if config.padding != [0, 0]
        && (b.min[1] < context.min_y() + config.padding[0]
            || b.max[1] > context.max_y() - config.padding[1])
    {
        return None;
    }
    if !center.element.corners_allow(b, context) {
        return None;
    }
    let cy = bottom + local[1];
    Some(PlacedStart {
        position: [cx, cy, cz],
        center,
    })
}

/// The second half of [`assemble_drawing`]: the children of a [`place_start`]ed start laid out
/// to `config.max_depth`, with the same `random`. Returns the start position and every piece.
pub fn lay_out_children(
    draws: Draws,
    start: PlacedStart,
    config: &JigsawConfig<'_>,
    context: &mut (impl JigsawContext + ?Sized),
    pools: &Pools,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    random: &mut impl RandomSource,
) -> ([i32; 3], Vec<PoolPiece>) {
    let PlacedStart {
        position: [cx, cy, cz],
        center,
    } = start;
    let mut pieces = vec![center];
    if config.max_depth > 0 {
        let [h, v] = config.max_distance;
        let low_y = (cy - v).max(context.min_y() + config.padding[0]);
        let high_y = (cy + v + 1).min(context.max_y() + 1 - config.padding[1]);
        let container = BoundingBox::new([cx - h, low_y, cz - h], [cx + h, high_y - 1, cz + h]);
        // The start does not count toward `max_count` (spec-yungsapi §3).
        add_children_drawing(
            draws,
            HashMap::new(),
            config,
            context,
            pools,
            resources,
            bindings,
            random,
            &mut pieces,
            container,
        );
    }
    ([cx, cy, cz], pieces)
}

/// The inner JigsawPlacement.addPieces: lays out the children of
/// `pieces[0]`, a start piece already placed, to `config.max_depth`,
/// within `container` (inclusive) less the start's box. A structure with
/// its own start (Formations' pieced one) reaches the jigsaw layout here.
pub(super) fn add_children(
    config: &JigsawConfig<'_>,
    context: &mut impl JigsawContext,
    pools: &Pools,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    random: &mut impl RandomSource,
    pieces: &mut Vec<PoolPiece>,
    container: BoundingBox,
) {
    add_children_drawing(
        Draws::Vanilla,
        HashMap::new(),
        config,
        context,
        pools,
        resources,
        bindings,
        random,
        pieces,
        container,
    );
}
fn add_children_drawing(
    draws: Draws,
    counts: HashMap<Arc<str>, i32>,
    config: &JigsawConfig<'_>,
    context: &mut (impl JigsawContext + ?Sized),
    pools: &Pools,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    random: &mut impl RandomSource,
    pieces: &mut Vec<PoolPiece>,
    container: BoundingBox,
) {
    let free = Rc::new(RefCell::new(Free {
        container,
        removed: vec![pieces[0].bounding_box],
    }));
    let mut placer = Placer {
        config,
        pools,
        resources,
        bindings,
        pieces,
        queue: BTreeMap::new(),
        draws,
        counts,
    };
    placer.children(0, free, 0, context, random);
    while let Some(state) = placer.next() {
        placer.children(state.piece, state.free, state.depth, context, random);
    }
}
struct Placer<'a, 'p> {
    config: &'a JigsawConfig<'a>,
    pools: &'a Pools,
    resources: &'a StructureResources,
    bindings: &'a FeatureBlockBindings,
    pieces: &'p mut Vec<PoolPiece>,
    /// SequencedPriorityIterator: highest priority first, FIFO within one.
    queue: BTreeMap<i32, VecDeque<PieceState>>,
    draws: Draws,
    /// Pieces placed per limited element (`Limit::key`).
    counts: HashMap<Arc<str>, i32>,
}
impl Placer<'_, '_> {
    fn next(&mut self) -> Option<PieceState> {
        let mut entry = self.queue.last_entry()?;
        let state = entry.get_mut().pop_front();
        if entry.get().is_empty() {
            entry.remove();
        }
        state
    }
    fn pool(&self, name: &str) -> Option<Arc<Pool>> {
        let name = self.config.aliases.get(name).map_or(name, String::as_str);
        self.pools.get(name, self.resources, self.bindings)
    }
    fn children<C: JigsawContext + ?Sized>(
        &mut self,
        source_index: usize,
        context_free: Rc<RefCell<Free>>,
        depth: i32,
        context: &mut C,
        random: &mut impl RandomSource,
    ) {
        let (source_element, source_position, source_rotation, source_box, source_ground) = {
            let s = &self.pieces[source_index];
            (
                s.element.clone(),
                s.position,
                s.rotation,
                s.bounding_box,
                s.ground_level_delta,
            )
        };
        let source_rigid = source_element.projection() == Projection::Rigid;
        let mut source_free: Option<Rc<RefCell<Free>>> = None;
        let source_y = source_box.min[1];
        let jigsaws = source_element.shuffled_jigsaws(
            self.resources,
            source_position,
            source_rotation,
            random,
        );
        'jigsaws: for jigsaw in jigsaws {
            let direction = jigsaw.front;
            let s = step(direction);
            let target_pos: [i32; 3] = std::array::from_fn(|i| jigsaw.pos[i] + s[i]);
            let local_y = jigsaw.pos[1] - source_y;
            let mut height = i32::MIN;
            let mut base_height = |context: &mut C| {
                if height == i32::MIN {
                    height = context.base_height(
                        jigsaw.pos[0],
                        jigsaw.pos[2],
                        HeightmapType::WorldSurfaceWg,
                    );
                }
                height
            };
            let Some(target_pool) = self.pool(&jigsaw.pool) else {
                continue;
            };
            if target_pool.templates.is_empty() && jigsaw.pool != "minecraft:empty" {
                continue;
            }
            let Some(fallback) = self.pool(&target_pool.fallback) else {
                continue;
            };
            if fallback.templates.is_empty() && target_pool.fallback != "minecraft:empty" {
                continue;
            }
            let children_free = if source_box.is_inside(target_pos) {
                source_free
                    .get_or_insert_with(|| {
                        Rc::new(RefCell::new(Free {
                            container: source_box,
                            removed: Vec::new(),
                        }))
                    })
                    .clone()
            } else {
                context_free.clone()
            };
            let mut candidates = Candidates::new(
                self.draws,
                &target_pool,
                &fallback,
                depth != self.config.max_depth,
                random,
            );
            while let Some(Pick {
                element: target,
                name,
                ignore_bounds,
            }) = candidates.next(&self.counts, depth, random)
            {
                if matches!(target.resolved(), PoolElement::Empty) {
                    break;
                }
                let mut rotations = Rotation::ALL;
                shuffle(&mut rotations, random);
                for rotation in rotations {
                    let target_jigsaws =
                        target.shuffled_jigsaws(self.resources, [0; 3], rotation, random);
                    let hack_box = target.bounding_box([0; 3], rotation);
                    let expand_to = if self.config.use_expansion_hack && hack_box.span()[1] <= 16 {
                        target_jigsaws
                            .iter()
                            .map(|tj| {
                                let st = step(tj.front);
                                if !hack_box.is_inside(std::array::from_fn(|i| tj.pos[i] + st[i])) {
                                    return 0;
                                }
                                let child = self.pool(&tj.pool);
                                let child_size = child.as_ref().map_or(0, |p| p.max_size());
                                let fallback_size = child
                                    .and_then(|p| self.pool(&p.fallback))
                                    .map_or(0, |p| p.max_size());
                                child_size.max(fallback_size)
                            })
                            .max()
                            .unwrap_or(0)
                    } else {
                        0
                    };
                    for target_jigsaw in &target_jigsaws {
                        if !can_attach(&jigsaw, target_jigsaw) {
                            continue;
                        }
                        let target_local = target_jigsaw.pos;
                        let raw_position: [i32; 3] =
                            std::array::from_fn(|i| target_pos[i] - target_local[i]);
                        let raw_box = target.bounding_box(raw_position, rotation);
                        let raw_y = raw_box.min[1];
                        let target_rigid = target.projection() == Projection::Rigid;
                        let target_local_y = target_local[1];
                        let delta_y = local_y - target_local_y + s[1];
                        let target_y = if source_rigid && target_rigid {
                            source_y + delta_y
                        } else {
                            base_height(context) - target_local_y
                        };
                        let offset = target_y - raw_y;
                        let mut target_box = raw_box.moved([0, offset, 0]);
                        let target_position =
                            [raw_position[0], raw_position[1] + offset, raw_position[2]];
                        if expand_to > 0 {
                            let size = (expand_to + 1).max(target_box.max[1] - target_box.min[1]);
                            target_box.max[1] = target_box.max[1].max(target_box.min[1] + size);
                        }
                        if !ignore_bounds && !children_free.borrow().fits(&target_box) {
                            continue;
                        }
                        if !target.corners_allow(target_box, context) {
                            continue;
                        }
                        children_free.borrow_mut().removed.push(target_box);
                        let target_ground = if target_rigid {
                            source_ground - delta_y
                        } else {
                            target.ground_level_delta()
                        };
                        let junction_y = if source_rigid {
                            source_y + local_y
                        } else if target_rigid {
                            target_y + target_local_y
                        } else {
                            base_height(context) + delta_y / 2
                        };
                        self.pieces[source_index].junctions.push(Junction {
                            source_x: target_pos[0],
                            source_ground_y: junction_y - local_y + source_ground,
                            source_z: target_pos[2],
                            delta_y,
                            dest_projection: target.projection(),
                        });
                        self.pieces.push(PoolPiece {
                            element: target.clone(),
                            position: target_position,
                            ground_level_delta: target_ground,
                            rotation,
                            bounding_box: target_box,
                            junctions: vec![Junction {
                                source_x: jigsaw.pos[0],
                                source_ground_y: junction_y - target_local_y + target_ground,
                                source_z: jigsaw.pos[2],
                                delta_y: -delta_y,
                                dest_projection: if source_rigid {
                                    Projection::Rigid
                                } else {
                                    Projection::TerrainMatching
                                },
                            }],
                            waterlogging: self.config.waterlogging,
                        });
                        if let Some(name) = name {
                            *self.counts.entry(name).or_default() += 1;
                        }
                        if depth < self.config.max_depth {
                            self.queue
                                .entry(jigsaw.placement_priority)
                                .or_default()
                                .push_back(PieceState {
                                    piece: self.pieces.len() - 1,
                                    free: children_free,
                                    depth: depth + 1,
                                });
                        }
                        continue 'jigsaws;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wide_weights_jigsaw() {
        use horizon_core::random::LegacyRandom;
        for weights in [[1, 1, 1], [0, 2, 5], [7, 0, 1]] {
            for seed in -20..20 {
                let mut old = LegacyRandom::new(seed);
                let mut new = old.clone();
                let small = pool(&weights.map(|w| (w, json!({}))));
                let mut at = old.next_int_bound(weights.iter().sum()).unwrap();
                let expected = weights.iter().position(|w| {
                    at -= w;
                    at < 0
                });
                assert_eq!(small.weighted(&[0, 1, 2], &mut new), expected);
                assert_eq!(new.next_long(), old.next_long());
            }
        }
        let mut p = pool(&[(1, json!({})), (1, json!({})), (1, json!({}))]);
        for (_, weight) in &mut Arc::get_mut(&mut p).unwrap().raw {
            *weight = i32::MAX;
        }
        for seed in 0..30 {
            assert!(
                p.weighted(
                    &[0, 1, 2],
                    &mut horizon_core::random::LegacyRandom::new(seed)
                )
                .is_some()
            );
        }
    }

    /// Structure resources over a registry of the three airs, enough for
    /// empty and single pool elements.
    fn air_resources() -> (StructureResources, FeatureBlockBindings) {
        use crate::registry::BlockRegistry;
        let (mut tag, _) = horizon_core::nbt::parse_snbt(
            r#"{DataVersion:0,states:[{id:"minecraft:air"},{id:"minecraft:cave_air"},
            {id:"minecraft:void_air"}],defaults:{"minecraft:air":0,"minecraft:cave_air":1,
            "minecraft:void_air":2}}"#,
        )
        .unwrap();
        *tag.get_mut("DataVersion").unwrap() = horizon_core::nbt::Tag::Int(crate::DATA_VERSION);
        let registry = Box::leak(Box::new(BlockRegistry::from_nbt(&tag).unwrap()));
        let resources = StructureResources::new(
            registry,
            Default::default(),
            std::path::Path::new("unused"),
            BTreeMap::new(),
            &BTreeMap::new(),
        );
        let bindings = FeatureBlockBindings::new(registry, BTreeSet::new()).unwrap();
        (resources, bindings)
    }

    #[test]
    fn registered_loader_keeps_its_definition_over_a_carried_fallback() {
        let (resources, bindings) = air_resources();
        let loader: Arc<PoolElementCodec> = Arc::new(|data| match data.get(&"delegate".into()) {
            Some(Tag::Compound(delegate)) => Ok(delegate.clone()),
            _ => Err("missing delegate".into()),
        });
        let id = "lithostitched:delegating";
        let resources =
            resources.with_pool_element_types(Arc::new(BTreeMap::from([(id.into(), loader)])));
        let value =
            json!({"element_type":id, "delegate":{"element_type":"minecraft:empty_pool_element"}});
        let element = PoolElement::decode(&value, &resources, &bindings, None).unwrap();
        assert_eq!(
            element.save().get("element_type"),
            Some(&Tag::String(id.into()))
        );
        assert!(matches!(element.resolved(), PoolElement::Empty));
    }

    #[test]
    fn nested_carried_elements_do_not_use_the_codec_budget() {
        let (resources, bindings) = air_resources();
        let mut element = json!({"element_type":"minecraft:feature_pool_element",
            "feature":"test:tree", "projection":"rigid"});
        for _ in 0..32 {
            element = json!({"element_type":"lithostitched:delegating", "delegate":element});
        }
        let element = PoolElement::decode(&element, &resources, &bindings, None).unwrap();
        assert!(matches!(element, PoolElement::Feature { feature, .. } if feature == "test:tree"));
    }

    #[test]
    fn a_codec_delegating_to_itself_cannot_recurse_indefinitely() {
        let (resources, bindings) = air_resources();
        let loader: Arc<PoolElementCodec> = Arc::new(|data| Ok(data.clone()));
        let resources = resources
            .with_pool_element_types(Arc::new(BTreeMap::from([("test:cycle".into(), loader)])));
        let value = json!({"element_type":"test:cycle"});
        assert!(PoolElement::decode(&value, &resources, &bindings, None).is_err());
    }

    /// Saved pieces naming the same pool element share one decoded copy; a different one gets
    /// its own.
    #[test]
    fn saved_pieces_share_their_pool_element() {
        let (resources, bindings) = air_resources();
        let piece = |location: &str, x: i32| {
            let saved = json!({
                "pool_element": {
                    "element_type": "minecraft:single_pool_element",
                    "location": location,
                    "processors": {"processors": []},
                    "projection": "rigid",
                },
                "PosX": x, "PosY": 64, "PosZ": 0,
                "rotation": "NONE",
                "ground_level_delta": 1,
                "BB": [x, 64, 0, x + 4, 68, 4],
                "junctions": [],
            });
            PoolPiece::from_saved(&saved, &resources, &bindings).unwrap()
        };
        let (house, same_house, farm) = (
            piece("minecraft:village/plains/houses/a", 0),
            piece("minecraft:village/plains/houses/a", 32),
            piece("minecraft:village/plains/houses/b", 0),
        );
        assert!(Arc::ptr_eq(&house.element, &same_house.element));
        assert!(!Arc::ptr_eq(&house.element, &farm.element));
        assert_eq!(same_house.position, [32, 64, 0]);
    }

    /// `Codec.intRange(1, 150).fieldOf("weight")`: a pool whose entry has no
    /// weight, or one outside 1 to 150, is left out; 150 is 150 draws.
    #[test]
    fn pool_weights_outside_one_to_150_leave_the_pool_out() {
        let (resources, bindings) = air_resources();
        let pool = |weight: Value| {
            let mut entry = json!({"element": {"element_type": "minecraft:empty_pool_element"}});
            if !weight.is_null() {
                entry["weight"] = weight;
            }
            json!({"fallback": "minecraft:empty", "elements": [entry]}).to_string()
        };
        let pools = Pools::new(BTreeMap::from([
            ("t:missing".to_owned(), pool(Value::Null)),
            ("t:zero".to_owned(), pool(json!(0))),
            ("t:most".to_owned(), pool(json!(150))),
            ("t:huge".to_owned(), pool(json!(2_000_000_000))),
        ]));
        let get = |name| pools.get(name, &resources, &bindings);
        // The cheap cases first: unchecked, the huge weight is two billion copies.
        assert!(get("t:missing").is_none());
        assert!(get("t:zero").is_none());
        let most = get("t:most").unwrap();
        assert_eq!((most.templates.len(), most.raw[0].1), (150, 150));
        assert!(get("t:huge").is_none());
    }

    #[test]
    fn a_feature_element_takes_an_inline_placed_feature() {
        let (resources, bindings) = air_resources();
        let value = json!({"element_type": "minecraft:feature_pool_element", "projection": "rigid",
            "feature": {"feature": "test:tree", "placement": []}});
        let element = PoolElement::decode(&value, &resources, &bindings, None).unwrap();
        let saved = horizon_core::json_nbt::tag_to_json(&element.save()).unwrap();
        assert_eq!(saved["feature"]["feature"], "test:tree");
    }

    #[test]
    fn an_inline_features_booleans_survive_a_save() {
        let (resources, bindings) = air_resources();
        let inline = json!({"feature": "test:tree", "placement": [],
            "exact": true, "off": [false], "count": 1});
        let value = json!({"element_type": "minecraft:feature_pool_element",
            "projection": "rigid", "feature": inline});
        let element = PoolElement::decode(&value, &resources, &bindings, None).unwrap();
        let piece = PoolPiece {
            bounding_box: BoundingBox::new([0; 3], [0; 3]),
            ground_level_delta: 1,
            element: Arc::new(element),
            position: [0; 3],
            rotation: Rotation::None,
            junctions: Vec::new(),
            waterlogging: true,
        };
        let saved = Tag::Compound(piece.save());
        let loaded = PoolPiece::from_saved_tag(&saved, &resources, &bindings).unwrap();
        let PoolElement::Feature { feature, .. } = &*loaded.element else {
            panic!("not a feature element");
        };
        assert_eq!(serde_json::from_str::<Value>(feature).unwrap(), inline);
    }

    /// A pool of empty elements, told apart by identity, with these limits.
    fn pool(entries: &[(i32, Value)]) -> Arc<Pool> {
        let (mut templates, mut indices, mut raw, mut rules, mut limits) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (i, (weight, element)) in entries.iter().enumerate() {
            let e = Arc::new(PoolElement::Empty);
            for _ in 0..*weight {
                templates.push(e.clone());
                indices.push(i);
            }
            raw.push((e, *weight));
            rules.push(Rules::of(element));
            limits.push(Limit::of(element));
        }
        let guaranteed = (0..entries.len())
            .filter(|&i| limits[i].as_ref().is_some_and(|l: &Limit| l.guaranteed))
            .collect();
        Arc::new(Pool {
            templates,
            entries: indices,
            raw,
            rules,
            limits,
            guaranteed,
            fallback: "minecraft:empty".into(),
            max_size: OnceLock::new(),
        })
    }
    fn delegate() -> Value {
        json!({"element_type": "minecraft:single_pool_element", "location": "a:b"})
    }
    /// The entries a vanilla jigsaw tries below a parent at `depth`: the
    /// target's by index, the fallback's by index plus 100.
    fn tried(
        target: &Arc<Pool>,
        fallback: &Arc<Pool>,
        counts: &HashMap<Arc<str>, i32>,
        depth: i32,
        below_max: bool,
    ) -> Vec<usize> {
        let mut random = LegacyRandom::new(7);
        let mut candidates =
            Candidates::new(Draws::Vanilla, target, fallback, below_max, &mut random);
        let index = |pool: &Arc<Pool>, element: &Arc<PoolElement>| {
            pool.raw.iter().position(|(e, _)| Arc::ptr_eq(e, element))
        };
        let mut out = Vec::new();
        while let Some(pick) = candidates.next(counts, depth, &mut random) {
            out.push(
                index(target, &pick.element)
                    .or_else(|| index(fallback, &pick.element).map(|i| i + 100))
                    .unwrap(),
            );
        }
        out
    }

    #[test]
    fn limits_read_lithostitcheds_fields() {
        let limited =
            json!({"element_type": "lithostitched:limited", "limit": 1, "delegate": delegate()});
        let l = Limit::of(&limited).unwrap();
        assert_eq!((l.max, l.min_depth, l.guaranteed), (1, 0, false));
        assert_eq!(*l.key, *limited.to_string());
        let guaranteed = json!({"element_type": "lithostitched:guaranteed", "count": 2, "min_depth": 3,
            "delegate": delegate()});
        let g = Limit::of(&guaranteed).unwrap();
        assert_eq!((g.max, g.min_depth, g.guaranteed), (2, 3, true));
        // No limit, or YUNG's (`Rules`): none to keep here.
        for none in [
            json!({"element_type": "lithostitched:limited", "delegate": delegate()}),
            json!({"element_type": "yungsapi:yung_single_element", "name": "pile", "max_count": 2}),
            delegate(),
        ] {
            assert!(Limit::of(&none).is_none(), "{none}");
        }
    }

    #[test]
    fn vanilla_jigsaws_keep_lithostitcheds_limits() {
        let limited =
            json!({"element_type": "lithostitched:limited", "limit": 1, "delegate": delegate()});
        let guaranteed = json!({"element_type": "lithostitched:guaranteed", "count": 1, "min_depth": 3,
            "delegate": delegate()});
        let p = pool(&[
            (3, delegate()),
            (2, limited.clone()),
            (1, guaranteed.clone()),
        ]);
        let empty = pool(&[]);
        let mut counts = HashMap::new();
        // Too shallow for the guaranteed entry: the weight-expanded list without it.
        let mut shallow = tried(&p, &empty, &counts, 2, true);
        shallow.sort();
        assert_eq!(shallow, [0, 0, 0, 1, 1]);
        // Deep enough: it comes first, and is not drawn again.
        let deep = tried(&p, &empty, &counts, 3, true);
        assert_eq!(deep[0], 2);
        assert_eq!(deep[1..].iter().filter(|&&e| e == 2).count(), 0);
        // At the most depth only the fallback is tried.
        assert!(tried(&p, &empty, &counts, 3, false).is_empty());
        // Entries at their limit are skipped.
        counts.insert(Arc::from(limited.to_string()), 1);
        counts.insert(Arc::from(guaranteed.to_string()), 1);
        let full = tried(&p, &empty, &counts, 3, true);
        assert_eq!(full, [0, 0, 0]);
    }

    #[test]
    fn yung_shuffles_the_fallback_only_after_the_target_is_spent() {
        let priority = json!({"element_type": "yungsapi:yung_single_element", "is_priority": true});
        let target = pool(&[(3, delegate()), (1, priority.clone())]);
        let fallback = pool(&[(1, priority), (5, delegate())]);
        let mut random = LegacyRandom::new(7);
        let mut expected = random.clone();
        let mut candidates = Candidates::new(Draws::Yung, &target, &fallback, true, &mut random);
        let counts = HashMap::new();
        // Shuffle two raw entries, then draw the non-priority one by weight.
        for (pool, entry, bound) in [
            (&target, 1, 2),
            (&target, 0, 3),
            (&fallback, 0, 2),
            (&fallback, 1, 5),
        ] {
            expected.next_int_bound(bound).unwrap();
            let pick = candidates.next(&counts, 0, &mut random).unwrap();
            assert!(Arc::ptr_eq(&pick.element, &pool.raw[entry].0));
            assert_eq!(random.clone().next_long(), expected.clone().next_long());
        }
        assert!(candidates.next(&counts, 0, &mut random).is_none());
    }

    #[test]
    fn vanilla_shuffles_before_the_first_pick_even_with_a_guaranteed_fallback() {
        let guaranteed = json!({"element_type": "lithostitched:guaranteed", "count": 1,
            "delegate": delegate()});
        let target = pool(&[(1, delegate()), (1, delegate())]);
        let fallback = pool(&[(1, delegate()), (2, guaranteed)]);
        let counts = HashMap::new();
        for below_max in [true, false] {
            let mut expected = LegacyRandom::new(7);
            let mut trace = Vec::new();
            if below_max {
                let swap = expected.next_int_bound(2).unwrap() as usize;
                trace.extend([1 - swap, swap]);
            }
            // Both guaranteed copies participate in the three-entry shuffle.
            expected.next_int_bound(3).unwrap();
            expected.next_int_bound(2).unwrap();
            trace.extend([101, 100]);
            assert_eq!(tried(&target, &fallback, &counts, 0, below_max), trace);

            let mut random = LegacyRandom::new(7);
            let mut candidates =
                Candidates::new(Draws::Vanilla, &target, &fallback, below_max, &mut random);
            let first = candidates.next(&counts, 0, &mut random).unwrap();
            let want = if below_max {
                &target.raw[trace[0]].0
            } else {
                &fallback.raw[1].0
            };
            assert!(Arc::ptr_eq(&first.element, want));
            assert_eq!(random.next_long(), expected.next_long());
        }
    }

    /// A fallback pool's guaranteed entries come first once it is reached,
    /// below the most depth as at it (rdbtCVS's review of #1777).
    #[test]
    fn a_fallbacks_guaranteed_entries_are_tried() {
        let guaranteed = json!({"element_type": "lithostitched:guaranteed", "count": 1,
            "delegate": delegate()});
        let target = pool(&[(2, delegate())]);
        let fallback = pool(&[(1, delegate()), (1, guaranteed)]);
        let counts = HashMap::new();
        let below = tried(&target, &fallback, &counts, 0, true);
        assert_eq!(below[..2], [0, 0]);
        assert_eq!(below[2..], [101, 100]);
        assert_eq!(tried(&target, &fallback, &counts, 0, false), [101, 100]);
    }
}
