//! Bind prepared registry states to model choices; bake each transformed model
//! once and share its geometry across positions. Resource failure recovery and
//! resource-pack reloads remain separate work.
pub(super) mod baking_result;

use crate::{Result, sprites::Sprites};
use horizon_assets::{
    bake::{BlockModelTransform, ModelQuad, RenderType, bake_block_model},
    blockstate::{
        BlockStateDefinition, BlockStateFile, Variant, VariantSet,
        bind::{Properties, PropertySchema, PropertyValues, SelectedModels},
        choice::CompiledChoices,
    },
    model::{Direction, Material},
    resolve::ResolvedCuboidModel,
};
use horizon_core::interned_table::{Interned, InternedTable};
use horizon_core::{
    position::BlockPos,
    random::{LegacyRandom, position_seed},
};
use horizon_world::{
    chunk::BlockState,
    registry::{BlockRegistry, BlockStateId},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    sync::{Arc, OnceLock},
};

/// The geometry-only part of `prepareQuadShape`, shared by every block state
/// that uses this face, regardless of its collision shape.
#[derive(Clone, Copy)]
pub struct QuadShape {
    /// The quad's bounds by face index (`mesher::lighting`'s `SizeInfo`
    /// order: down, up, north, south, west, east), and `1.0 - the bound`.
    pub bounds: [f32; 12],
    pub partial: bool,
    /// Corner order of a whole face, for compact terrain records and side sorting.
    pub(crate) cube: crate::mesher::packed::CubeHint,
    /// Only this decision depends on `isCollisionShapeFullBlock`.
    cubic: [bool; 2],
}
impl QuadShape {
    /// An inset plane also samples the neighbour on a full collision shape.
    pub fn cubic(&self, full: bool) -> bool {
        self.cubic[usize::from(full)]
    }

    pub fn new(positions: &[[f32; 3]; 4], face: Direction) -> Self {
        // `SizeInfo` indices into the face shape.
        const DOWN: usize = 0;
        const UP: usize = 1;
        const NORTH: usize = 2;
        const SOUTH: usize = 3;
        const WEST: usize = 4;
        const EAST: usize = 5;
        let (mut min, mut max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for p in positions {
            for i in 0..3 {
                min[i] = min[i].min(p[i]);
                max[i] = max[i].max(p[i]);
            }
        }
        let mut bounds = [0f32; 12];
        for (index, value) in [
            (WEST, min[0]),
            (EAST, max[0]),
            (DOWN, min[1]),
            (UP, max[1]),
            (NORTH, min[2]),
            (SOUTH, max[2]),
        ] {
            bounds[index] = value;
            bounds[index + 6] = 1.0 - value;
        }
        let (lo, hi) = (1.0e-4f32, 0.9999f32);
        let partial =
            |a: usize, b: usize| min[a] >= lo || min[b] >= lo || max[a] <= hi || max[b] <= hi;
        let (partial, axis, at_boundary) = match face {
            Direction::Down => (partial(0, 2), 1, min[1] < lo),
            Direction::Up => (partial(0, 2), 1, max[1] > hi),
            Direction::North => (partial(0, 1), 2, min[2] < lo),
            Direction::South => (partial(0, 1), 2, max[2] > hi),
            Direction::West => (partial(1, 2), 0, min[0] < lo),
            Direction::East => (partial(1, 2), 0, max[0] > hi),
        };
        let flat = min[axis] == max[axis];
        QuadShape {
            bounds,
            partial,
            cube: crate::mesher::packed::CubeHint::bake(positions),
            cubic: [flat && at_boundary, flat],
        }
    }
}
/// The catalog keeps one material per distinct sprite name and translucency flag.
pub type BakedQuad = ModelQuad<Arc<Material>>;

#[derive(Clone)]
pub struct BakedFace {
    pub quad: BakedQuad,
    pub layer: u32,
    /// The texels under the quad's UVs are all opaque (`SpriteContents.computeTransparency`):
    /// drawn in the solid layer without an alpha test.
    pub opaque: bool,
    /// Fractional alpha: drawn in the sorted translucent pass.
    pub translucent: bool,
    /// The Fusion connecting texture rule its sprite joins by ([`crate::fusion`]), plus one:
    /// two bytes, within the padding every face already has.
    pub fusion: Option<std::num::NonZeroU16>,
    pub shape: Arc<QuadShape>,
    /// The quad's own UVs in `TerrainVertex` fixed point, which the mesh
    /// otherwise recomputes for every face of every block.
    pub uv_fixed: [[u16; 2]; 4],
}
impl BakedFace {
    pub fn new(
        quad: ModelQuad,
        layer: u32,
        opaque: bool,
        translucent: bool,
        fusion: Option<std::num::NonZeroU16>,
    ) -> Self {
        let shape = Arc::new(QuadShape::new(&quad.positions, quad.facing));
        Self::with_shape(
            quad.map_material(Arc::new),
            shape,
            layer,
            opaque,
            translucent,
            fusion,
        )
    }

    fn with_shape(
        quad: BakedQuad,
        shape: Arc<QuadShape>,
        layer: u32,
        opaque: bool,
        translucent: bool,
        fusion: Option<std::num::NonZeroU16>,
    ) -> Self {
        let uv_fixed = crate::mesher::baked_uv(quad.uv);
        Self {
            quad,
            layer,
            opaque,
            translucent,
            fusion,
            shape,
            uv_fixed,
        }
    }
}
// Ordered position bits and facing determine the lighting bounds and packing hint.
type ShapeKey = ([[u32; 3]; 4], u8);

/// Temporary indices for one resource load. Sprite layers can alias, so the
/// material key includes the original name as well as forced translucency.
#[derive(Default)]
struct FacePool {
    materials: HashSet<Arc<Material>>,
    shapes: HashMap<ShapeKey, Arc<QuadShape>>,
}

impl FacePool {
    fn material(&mut self, material: Material) -> Arc<Material> {
        if let Some(shared) = self.materials.get(&material) {
            return Arc::clone(shared);
        }
        let shared = Arc::new(material);
        self.materials.insert(Arc::clone(&shared));
        shared
    }

    fn shape(&mut self, quad: &ModelQuad) -> Arc<QuadShape> {
        let key = (
            quad.positions.map(|p| p.map(f32::to_bits)),
            quad.facing as u8,
        );
        // Vanilla uses about 5,000 keys. Bound the temporary table for packs
        // with a different shape on nearly every face, still reusing hits.
        const MAX_SHAPES: usize = 8192;
        let bake = || Arc::new(QuadShape::new(&quad.positions, quad.facing));
        if self.shapes.len() >= MAX_SHAPES {
            self.shapes.get(&key).cloned().unwrap_or_else(bake)
        } else {
            Arc::clone(self.shapes.entry(key).or_insert_with(bake))
        }
    }
}

pub struct BakedModel {
    pub ambient_occlusion: bool,
    /// The model's particle slot also exists for models without block faces.
    pub particle: Option<u32>,
    pub faces: Vec<BakedFace>,
}
/// Compact 1-byte summary of a [`BakedModel`]'s face cull directions.
///
/// Bit layout:
/// - bits `0..6`: `cull_mask`, bit `d` set if any face has `quad.cull == Some(d)`
/// - bit `6`: `has_uncullable`, set if any face has `quad.cull.is_none()`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CullFlags(u8);
impl CullFlags {
    const CULL_MASK_BITS: u8 = 0b0011_1111;
    const HAS_UNCULLABLE_BIT: u8 = 1 << 6;

    /// Empty model flags (no culled faces and no uncullable faces).
    pub const EMPTY: Self = Self(0);

    /// Computes the cull flags for a slice of baked faces.
    pub fn from_faces(faces: &[BakedFace]) -> Self {
        let mut bits = 0u8;
        for face in faces {
            match face.quad.cull {
                Some(d) => bits |= 1u8 << (d as u8),
                None => bits |= Self::HAS_UNCULLABLE_BIT,
            }
        }
        Self(bits)
    }

    /// Bitmask of `face.quad.cull` directions present (`1 << (d as u8)`).
    #[inline]
    pub const fn cull_mask(self) -> u8 {
        self.0 & Self::CULL_MASK_BITS
    }

    /// Whether any face has `face.quad.cull.is_none()`.
    #[inline]
    pub const fn has_uncullable(self) -> bool {
        self.0 & Self::HAS_UNCULLABLE_BIT != 0
    }

    /// Combines the cull flags of two models (e.g. multipart parts).
    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}
const _: () = {
    assert!((Direction::Down as u8) < 6);
    assert!((Direction::Up as u8) < 6);
    assert!((Direction::North as u8) < 6);
    assert!((Direction::South as u8) < 6);
    assert!((Direction::West as u8) < 6);
    assert!((Direction::East as u8) < 6);
};
type VariantKey = (String, [u8; 3], bool);
/// What a block state binds to: its definition's index and the models it selects.
#[derive(Clone, Debug)]
struct Bound(Option<(usize, SelectedModels)>);
impl Interned for Bound {
    type Key = Option<(usize, std::result::Result<usize, Vec<usize>>)>;
    fn key(&self) -> Self::Key {
        self.0.as_ref().map(|(definition, selected)| {
            (
                *definition,
                match selected {
                    SelectedModels::Variant(model) => Ok(*model),
                    SelectedModels::Multipart(models) => Err(models.clone()),
                },
            )
        })
    }
}
/// Empty by default: no state has a model (a dedicated server, which draws
/// nothing).
#[derive(Default)]
pub struct StateModels {
    /// Each definition's choices, a variant standing as its index in `baked`.
    choices: Vec<CompiledChoices<u32>>,
    /// All baked alternatives per definition, invalidated before mutable model access.
    bounds: OnceLock<Vec<Option<[[f32; 3]; 2]>>>,
    /// Precomputed cull flags per `baked` slot, invalidated before mutable model access.
    cull_flags: OnceLock<Vec<CullFlags>>,
    /// By state id: its definition in `choices` and the models it selects, if it is bound: a row
    /// per distinct pair (a block's states mostly select alike), a `u32` per state.
    states: InternedTable<Bound>,
    single_models: Vec<Option<u32>>,
    /// Every transformed model once, with the variant it was baked from.
    baked: Vec<(Variant, BakedModel)>,
    /// Slots that draw the fallback cube, in bake order. Empty for complete packs.
    missing: Box<[u32]>,
    /// Standalone models by id: their index in `baked`.
    standalone: BTreeMap<String, u32>,
}
fn key(variant: &Variant) -> VariantKey {
    (variant.model.clone(), variant.rotations, variant.uv_lock)
}
/// Bakes model `name` of `library`, turned and UV-locked as a variant says.
fn bake_variant(
    sprites: &mut Sprites,
    library: &horizon_assets::resolve::ModelLibrary,
    name: &str,
    turns: [u8; 3],
    lock: bool,
) -> Result<BakedModel> {
    let mut bake_resolved = model_baker();
    bake_resolved(sprites, &library.resolve(name)?, turns, lock)
}

/// A batch of models shares immutable materials and lighting shapes. Dropping
/// the baker after the last variant releases both lookup tables.
fn model_baker()
-> impl FnMut(&mut Sprites, &ResolvedCuboidModel, [u8; 3], bool) -> Result<BakedModel> {
    let mut pool = FacePool::default();
    move |sprites, model, turns, lock| {
        let particle = model
            .material("particle")?
            .map(|material| sprites.insert(&material.sprite))
            .transpose()?;
        let quads = bake_block_model(model, BlockModelTransform::new(turns, lock))?;
        // Sized up front: collecting from `Result`s doubles past the end, and every state keeps these.
        let mut faces = Vec::with_capacity(quads.len());
        for quad in quads {
            let layer = sprites.insert(&quad.material.sprite)?;
            let shape = pool.shape(&quad);
            let quad = quad.map_material(|m| pool.material(m));
            let (translucent, opaque) = face_transparency(sprites, &quad, layer);
            faces.push(BakedFace::with_shape(
                quad,
                shape,
                layer,
                opaque,
                translucent,
                None,
            ));
        }
        Ok(BakedModel {
            ambient_occlusion: model.ambient_occlusion,
            particle,
            faces,
        })
    }
}

fn face_transparency(sprites: &Sprites, quad: &BakedQuad, layer: u32) -> (bool, bool) {
    // A model's `render_type` replaces the pass its sprite would pick.
    match quad.render_type {
        Some(RenderType::Translucent | RenderType::Tripwire) => (true, false),
        Some(RenderType::Solid) => (false, true),
        Some(RenderType::Cutout | RenderType::CutoutMipped) => (false, false),
        None | Some(RenderType::Unsupported) => (
            quad.material.force_translucent || sprites.translucent[layer as usize],
            sprites.region_opaque(layer, &quad.uv),
        ),
    }
}

/// `FaceBakery.bakeQuad`: use the same centered geometry and inverse face UV
/// transformation as a blockstate variant, not the draw-time pose.
fn bake_form(
    root: &crate::resource_source::ResourceSource,
    sprites: &mut Sprites,
    models: &crate::model_library::ParsedModels,
    form: &mod_api::StandaloneModelForm,
) -> Result<BakedModel> {
    use mod_api::StandaloneModelForm;
    match form {
        StandaloneModelForm::Rotated {
            model,
            turns,
            uvlock,
            ..
        } => {
            let library = models.block_library(root, vec![model.clone()])?;
            bake_variant(sprites, &library, model, *turns, *uvlock)
        }
        StandaloneModelForm::Combined { parts, .. } => {
            let library = models.block_library(root, parts.clone())?;
            let mut combined = BakedModel {
                ambient_occlusion: true,
                particle: None,
                faces: Vec::new(),
            };
            for part in parts {
                let baked = bake_variant(sprites, &library, part, [0; 3], false)?;
                if combined.particle.is_none() {
                    combined.particle = baked.particle;
                }
                combined.ambient_occlusion &= baked.ambient_occlusion;
                combined.faces.extend(baked.faces);
            }
            Ok(combined)
        }
    }
}
/// The definitions a blockstate file holds, bottom first: the layers of a
/// file the pack overlay stacked (`packs::BLOCKSTATE_LAYERS`), else the
/// file itself.
fn definition_layers(text: &str) -> std::result::Result<Vec<String>, String> {
    if !text.contains(crate::packs::BLOCKSTATE_LAYERS) {
        return Ok(vec![text.to_owned()]);
    }
    let value: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    match value.get(crate::packs::BLOCKSTATE_LAYERS) {
        Some(Value::Array(layers)) => Ok(layers.iter().map(Value::to_string).collect()),
        _ => Ok(vec![text.to_owned()]),
    }
}
/// One layer of block `block`'s blockstate file, read and bound to its `possible` states:
/// vanilla's variants and multipart, or the picks of the definition type a mod registered.
fn bind_layer(
    text: &str,
    block: &str,
    schema: &PropertySchema,
    possible: &[Properties],
) -> std::result::Result<(BlockStateDefinition, Vec<Option<SelectedModels>>), String> {
    match BlockStateFile::from_json(text).map_err(|e| e.to_string())? {
        BlockStateFile::Vanilla(definition) => {
            let bound = definition
                .bind(schema, possible)
                .map_err(|e| e.to_string())?;
            Ok((definition, bound))
        }
        BlockStateFile::Typed { kind, config } => {
            crate::mod_block_state_models::instantiate(&kind, block, &config, possible)
                .map(BlockStateDefinition::from_picks)
        }
    }
}
/// Each state's model from definitions bound bottom first: the topmost one
/// that binds the state, as (its layer, its selection). A higher pack's
/// definition replaces only the states it binds (`putAll` in
/// `loadBlockStateDefinitionStack`).
fn topmost(layers: Vec<Vec<Option<SelectedModels>>>) -> Vec<Option<(usize, SelectedModels)>> {
    let mut picked: Vec<Option<(usize, SelectedModels)>> = Vec::new();
    for (layer, bound) in layers.into_iter().enumerate() {
        picked.resize(picked.len().max(bound.len()), None);
        for (slot, selected) in picked.iter_mut().zip(bound) {
            if let Some(selected) = selected {
                *slot = Some((layer, selected));
            }
        }
    }
    picked
}
impl StateModels {
    pub fn load(
        root: &crate::resource_source::ResourceRoot,
        registry: &BlockRegistry,
        blocks: &[&str],
        sprites: &mut Sprites,
    ) -> Result<Self> {
        let facts: BTreeMap<String, Value> =
            serde_json::from_slice(&fs::read(root.prepared().join("model-states.json"))?)?;
        Self::from_facts(root.source(), registry, blocks, sprites, &facts)
    }
    /// Bind and bake models using an already parsed model-state document.
    pub fn from_facts(
        root: &crate::resource_source::ResourceSource,
        registry: &BlockRegistry,
        blocks: &[&str],
        sprites: &mut Sprites,
        facts: &BTreeMap<String, Value>,
    ) -> Result<Self> {
        Self::from_facts_with_models(
            root,
            registry,
            blocks,
            sprites,
            facts,
            &crate::model_library::ParsedModels::default(),
        )
    }
    pub(crate) fn from_facts_with_models(
        root: &crate::resource_source::ResourceSource,
        registry: &BlockRegistry,
        blocks: &[&str],
        sprites: &mut Sprites,
        facts: &BTreeMap<String, Value>,
        models: &crate::model_library::ParsedModels,
    ) -> Result<Self> {
        let mut choices = Vec::new();
        // Rows by state id, built block by block: row 0 is the unbound state.
        let mut rows = vec![Bound(None)];
        let mut row_of: std::collections::HashMap<<Bound as Interned>::Key, u32> =
            std::collections::HashMap::new();
        row_of.insert(None, 0);
        let mut states = vec![0u32; registry.len()];
        let mut variants = BTreeSet::new();
        let mut by_name: std::collections::HashMap<&str, Vec<BlockStateId>> =
            std::collections::HashMap::new();
        for i in 0..registry.len() {
            let id = BlockStateId(i as u32);
            if let Some(state) = registry.state(id) {
                by_name.entry(state.name.as_str()).or_default().push(id);
            }
        }
        for block in blocks.iter().copied().collect::<BTreeSet<_>>() {
            // Vanilla blocks come bare; content mods' blocks with their namespace.
            let (namespace, path) = block.split_once(':').unwrap_or(("minecraft", block));
            let name = format!("{namespace}:{path}");
            let facts = facts.get(&name).ok_or("missing block model state schema")?;
            let schema: PropertySchema = facts["schema"]
                .as_object()
                .ok_or("invalid model schema")?
                .iter()
                .map(|(key, value)| {
                    let values = if let Some(range) = value.get("integer") {
                        PropertyValues::Integer {
                            minimum: i32::try_from(
                                range[0]
                                    .as_i64()
                                    .ok_or("invalid integer property minimum")?,
                            )?,
                            maximum: i32::try_from(
                                range[1]
                                    .as_i64()
                                    .ok_or("invalid integer property maximum")?,
                            )?,
                        }
                    } else {
                        PropertyValues::Named(
                            value["named"]
                                .as_array()
                                .ok_or("missing named property values")?
                                .iter()
                                .map(|v| {
                                    v.as_str()
                                        .map(str::to_owned)
                                        .ok_or("invalid named property value")
                                })
                                .collect::<std::result::Result<_, _>>()?,
                        )
                    };
                    Ok((key.clone(), values))
                })
                .collect::<Result<_>>()?;
            let possible: Vec<Properties> = serde_json::from_value(facts["states"].clone())?;
            // Vanilla's BlockStateModelLoader: a definition that does not
            // read or bind is logged and left out; with none left the block
            // gets no model, and the other blocks still load. A file several
            // packs provide binds each pack's definition on its own, bottom
            // first (`loadBlockStateDefinitionStack`).
            let file = format!("assets/{namespace}/blockstates/{path}.json");
            let layers = match root
                .read_to_string(&file)
                .map_err(|e| e.to_string())
                .and_then(|text| definition_layers(&text))
            {
                Ok(layers) => layers,
                Err(e) => {
                    log::warn!("Horizon: blockstate definition {file} not loaded: {e}");
                    continue;
                }
            };
            let mut loaded = Vec::with_capacity(layers.len());
            for text in &layers {
                match bind_layer(text, &name, &schema, &possible) {
                    Ok(layer) => loaded.push(layer),
                    Err(e) => log::warn!("Horizon: blockstate definition {file} not loaded: {e}"),
                }
            }
            if loaded.is_empty() {
                continue;
            }
            let native_order: Vec<_> = by_name
                .get(name.as_str())
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(|&id| (id, &registry.state(id).expect("indexed state").properties))
                .collect();
            if native_order.len() != possible.len()
                || native_order
                    .iter()
                    .zip(&possible)
                    .any(|((_, a), b)| *a != b)
            {
                return Err(
                    "model state definitions disagree with the imported block registry".into(),
                );
            }
            let (definitions, bound): (Vec<_>, Vec<_>) = loaded.into_iter().unzip();
            let first = choices.len();
            for ((id, _), picked) in native_order.into_iter().zip(topmost(bound)) {
                if let Some((layer, selected)) = picked {
                    let bound = Bound(Some((first + layer, selected)));
                    states[id.0 as usize] = *row_of.entry(bound.key()).or_insert_with(|| {
                        rows.push(bound);
                        (rows.len() - 1) as u32
                    });
                }
            }
            for definition in definitions {
                for choice in definition
                    .variants
                    .iter()
                    .flatten()
                    .map(|(_, choice)| choice)
                    .chain(
                        definition
                            .multipart
                            .iter()
                            .flatten()
                            .map(|selector| &selector.variant),
                    )
                {
                    match choice {
                        VariantSet::Single(v) => {
                            variants.insert(key(v));
                        }
                        VariantSet::Weighted(v) => variants.extend(v.iter().map(|(v, _)| key(v))),
                    }
                }
                choices.push(CompiledChoices::new(&definition)?);
            }
        }
        let mut names: Vec<String> = variants.iter().map(|(name, _, _)| name.clone()).collect();
        names.dedup();
        let library = match models.block_library(root, names.clone()) {
            Ok(library) => library,
            Err(e) => {
                log::warn!("Horizon: block models incomplete ({e}); using the missing model");
                models.block_library_or_missing(root, names.clone())?
            }
        };
        // A model that reads but does not resolve (a cycle, a composite past its budget) is the
        // missing model for its variants only, as an item's is; the other blocks still bake.
        let mut resolved_by_name = std::collections::HashMap::with_capacity(names.len());
        for name in &names {
            let model = library.resolve(name).or_else(|e| {
                log::warn!(
                    "Horizon: block model {name} not resolved ({e}); using the missing model"
                );
                library.resolve(horizon_assets::resolve::MISSING_MODEL)
            })?;
            resolved_by_name.insert(name.as_str(), model);
        }
        // Every texture the models name, decoded side by side before the bake adds them one
        // by one in its own order, as many as the renderer's arrays hold.
        let named: Vec<&str> = names
            .iter()
            .flat_map(|name| resolved_by_name[name.as_str()].textures.values())
            .map(|material| material.sprite.as_str())
            .collect();
        sprites.plan_within_capacity(named.iter().copied());
        sprites.prefetch(named);
        let mut bake_resolved = model_baker();
        let mut baked = Vec::with_capacity(variants.len());
        let mut missing = Vec::new();
        let mut index = BTreeMap::new();
        for (name, turns, lock) in variants {
            let resolved = &resolved_by_name[name.as_str()];
            if resolved.uses_missing_model() {
                missing.push(baked.len() as u32);
            }
            let model = bake_resolved(sprites, resolved, turns, lock)?;
            index.insert((name.clone(), turns, lock), baked.len() as u32);
            let variant = Variant {
                model: name,
                rotations: turns,
                uv_lock: lock,
            };
            baked.push((variant, model));
        }
        drop(bake_resolved);
        // Every variant of every definition was baked above.
        let choices: Vec<_> = choices.iter().map(|c| c.map(|v| index[&key(v)])).collect();
        drop(row_of);
        let states = InternedTable::from_parts(rows, states);
        let single_models = states
            .iter()
            .map(|state| {
                let (choice, selected) = state.0.as_ref()?;
                choices[*choice].single_variant(selected).copied()
            })
            .collect();
        Ok(Self {
            choices,
            bounds: OnceLock::new(),
            cull_flags: OnceLock::new(),
            states,
            single_models,
            baked,
            missing: missing.into_boxed_slice(),
            standalone: BTreeMap::new(),
        })
    }
    /// Bakes `names`, models no blockstate needs to name (vanilla's
    /// standalone models, NeoForge's `ModelEvent.RegisterStandalone`), as
    /// they are, unturned, for [`Self::standalone`]. One a block state
    /// already bakes unturned is shared. A model that doesn't read (missing,
    /// or a parent missing) is logged and left out, as a missing blockstate
    /// is; the others still bake.
    pub(crate) fn bake_standalone(
        &mut self,
        root: &crate::resource_source::ResourceSource,
        sprites: &mut Sprites,
        models: &crate::model_library::ParsedModels,
        names: &[String],
    ) -> Result<()> {
        for name in names {
            if self.standalone.contains_key(name) {
                continue;
            }
            if let Some(i) = self
                .baked
                .iter()
                .position(|(v, _)| v.model == *name && v.rotations == [0; 3] && !v.uv_lock)
            {
                self.standalone.insert(name.clone(), i as u32);
                continue;
            }
            let model = models
                .block_library(root, vec![name.clone()])
                .and_then(|library| bake_variant(sprites, &library, name, [0; 3], false));
            match model {
                Ok(model) => {
                    self.standalone
                        .insert(name.clone(), self.baked.len() as u32);
                    let variant = Variant {
                        model: name.clone(),
                        rotations: [0; 3],
                        uv_lock: false,
                    };
                    self.cull_flags.take();
                    self.baked.push((variant, model));
                }
                Err(e) => log::warn!("Horizon: standalone model {name} not loaded: {e}"),
            }
        }
        Ok(())
    }
    /// Bake dependencies atomically into one standalone slot; never publish a partial form.
    pub(crate) fn bake_standalone_forms(
        &mut self,
        root: &crate::resource_source::ResourceSource,
        sprites: &mut Sprites,
        models: &crate::model_library::ParsedModels,
        forms: &[super::StandaloneFormRegistration],
    ) {
        for entry in forms {
            let id = entry.form.id();
            if self.standalone.contains_key(id) {
                continue;
            }
            let result = bake_form(root, sprites, models, &entry.form);
            match result {
                Ok(model) => {
                    self.standalone
                        .insert(id.to_owned(), self.baked.len() as u32);
                    self.cull_flags.take();
                    self.baked.push((
                        Variant {
                            model: id.to_owned(),
                            rotations: [0; 3],
                            uv_lock: false,
                        },
                        model,
                    ));
                }
                Err(error) => log::warn!(
                    "Horizon: mod {} standalone form {id} not loaded: {error}",
                    entry.owner
                ),
            }
        }
    }
    /// Every baked model with the variant it was baked from, to change its faces.
    pub fn models_mut(&mut self) -> impl Iterator<Item = (&Variant, &mut BakedModel)> {
        self.bounds.take();
        self.cull_flags.take();
        self.baked
            .iter_mut()
            .map(|(variant, model)| (&*variant, model))
    }
    /// Precomputed cull flags for every slot in this catalog's baked store,
    /// lazily built and invalidated before mutable access via [`Self::models_mut`].
    pub fn cull_flags(&self) -> &[CullFlags] {
        self.cull_flags
            .get_or_init(|| {
                self.baked
                    .iter()
                    .map(|(_, model)| CullFlags::from_faces(&model.faces))
                    .collect()
            })
            .as_slice()
    }
    /// A model baked by [`Self::bake_standalone`], by id (`mymod:block/shaft_half`).
    pub fn standalone(&self, name: &str) -> Option<&BakedModel> {
        self.model_by_slot(self.standalone_slot(name)?)
    }
    /// Resolve a standalone name once, without copying its baked geometry.
    pub fn standalone_slot(&self, name: &str) -> Option<u32> {
        self.standalone.get(name).copied()
    }
    /// Slots of registered standalone models, including models shared with block states.
    pub fn standalone_slots(&self) -> impl Iterator<Item = u32> + '_ {
        self.standalone.values().copied()
    }
    /// Geometry in this catalog's existing baked store.
    pub fn model_by_slot(&self, slot: u32) -> Option<&BakedModel> {
        self.baked.get(slot as usize).map(|(_, model)| model)
    }
    pub fn collect(
        &self,
        state: BlockStateId,
        position: BlockPos,
    ) -> Result<Vec<(&Variant, &BakedModel)>> {
        // Blocks use their position seed; contained/displayed blocks can supply one.
        self.collect_seeded(state, position_seed(position))
    }
    /// Read the published choices without sampling a position or copying geometry.
    /// A bound multipart root may legitimately select no parts.
    pub fn block_state_model_keys(
        &self,
        state: BlockStateId,
    ) -> std::result::Result<Vec<mod_api::BakedModelAlternative>, mod_api::ModelError> {
        let (choice, selected) = self.state(state).ok_or(mod_api::ModelError::UnknownModel)?;
        self.choices[*choice]
            .alternatives(selected)
            .map(|(part, &slot, weight)| {
                if self.missing.binary_search(&slot).is_ok() {
                    return Err(mod_api::ModelError::UnknownModel);
                }
                let variant = &self.baked[slot as usize].0;
                Ok(mod_api::BakedModelAlternative::new(
                    variant.model.clone(),
                    variant.rotations,
                    variant.uv_lock,
                    part as u32,
                    weight,
                ))
            })
            .collect()
    }
    /// `BlockStateModel.particleMaterial`: the particle sprite layer of the
    /// state's first variant (see `CompiledChoices::particle_variant`).
    pub fn particle(&self, state: BlockStateId) -> Option<u32> {
        let (choice, selected) = self.state(state)?;
        let model = self.choices[*choice].particle_variant(selected)?;
        self.baked[*model as usize].1.particle
    }
    /// Envelope of every weighted/multipart alternative in the state's definition.
    /// Includes transformed resource-pack faces outside the unit cube. Empty or
    /// non-finite geometry has no usable envelope and keeps the original draw path.
    pub fn render_bounds(&self, state: BlockStateId) -> Option<[[f32; 3]; 2]> {
        let (definition, _) = self.state(state)?;
        let bounds = self.bounds.get_or_init(|| {
            self.choices
                .iter()
                .map(|choices| {
                    let mut lo = glam::Vec3::splat(f32::INFINITY);
                    let mut hi = glam::Vec3::splat(f32::NEG_INFINITY);
                    let mut valid = true;
                    // `map` visits every choice, without consuming the render RNG.
                    choices.map(|&index| {
                        for face in &self.baked[index as usize].1.faces {
                            for p in face.quad.positions {
                                let p = glam::Vec3::from_array(p);
                                valid &= p.is_finite();
                                lo = lo.min(p);
                                hi = hi.max(p);
                            }
                        }
                    });
                    (valid && lo.is_finite() && hi.is_finite())
                        .then_some([lo.to_array(), hi.to_array()])
                })
                .collect()
        });
        bounds.get(*definition).copied().flatten()
    }

    pub fn collect_seeded(
        &self,
        state: BlockStateId,
        seed: i64,
    ) -> Result<Vec<(&Variant, &BakedModel)>> {
        let mut models = Vec::new();
        self.each_slot_seeded(state, seed, |slot| {
            let (variant, model) = &self.baked[slot as usize];
            models.push((variant, model));
        })?;
        Ok(models)
    }
    /// The models a block draws at `position`, into `out` (cleared first):
    /// `collect` for the mesher, which reuses one list for every block.
    pub fn models_at<'a>(
        &'a self,
        state: BlockStateId,
        position: BlockPos,
        out: &mut Vec<&'a BakedModel>,
    ) -> Result<()> {
        out.clear();
        self.each_slot_at(state, position, |slot| {
            out.push(&self.baked[slot as usize].1)
        })
    }
    /// The baked-model slots a block draws at `position`, written into a
    /// caller-owned list reused across calls, so a per-frame caller (falling
    /// blocks) caches by slot list instead of allocating a model list per
    /// block. The slots are [`Self::collect_seeded`]'s models in the same
    /// order, duplicates included.
    pub fn model_slots_at(
        &self,
        state: BlockStateId,
        position: BlockPos,
        out: &mut Vec<u32>,
    ) -> Result<()> {
        out.clear();
        self.each_slot_at(state, position, |model| out.push(model))
    }
    /// Like [`Self::models_at`], writing baked-model slot indices into a stack-backed
    /// `SmallVec` so single-variant and small multipart blocks avoid heap allocation
    /// and can inspect [`Self::cull_flags`] before reading [`BakedModel`] geometry.
    pub fn model_slots_at_small<A: smallvec::Array<Item = u32>>(
        &self,
        state: BlockStateId,
        position: BlockPos,
        out: &mut smallvec::SmallVec<A>,
    ) -> Result<()> {
        out.clear();
        self.each_slot_at(state, position, |model| out.push(model))
    }
    fn each_slot_at(
        &self,
        state: BlockStateId,
        position: BlockPos,
        mut f: impl FnMut(u32),
    ) -> Result<()> {
        if let Some(Some(model)) = self.single_models.get(state.0 as usize) {
            f(*model);
            return Ok(());
        }
        self.each_slot_seeded(state, position_seed(position), f)
    }
    fn each_slot_seeded(
        &self,
        state: BlockStateId,
        seed: i64,
        mut f: impl FnMut(u32),
    ) -> Result<()> {
        let (choice, selected) = self.state(state).ok_or("unbound gallery block state")?;
        let mut random = LegacyRandom::new(seed);
        self.choices[*choice].for_each(selected, &mut random, |&model| {
            f(model);
        })?;
        Ok(())
    }
    fn state(&self, state: BlockStateId) -> Option<&(usize, SelectedModels)> {
        self.states.get(state.0 as usize)?.0.as_ref()
    }
}

pub fn descriptor(name: &str, overrides: &[(&str, &str)]) -> BlockState {
    BlockState {
        name: format!("minecraft:{name}"),
        properties: overrides
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "catalog/bounds_tests.rs"]
mod bounds_tests;

#[cfg(test)]
#[path = "catalog/standalone_tests.rs"]
mod standalone_tests;
