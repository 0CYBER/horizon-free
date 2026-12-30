use crate::Result;
use horizon_world::{
    DATA_VERSION,
    heightmap::HeightmapState,
    registry::{BlockRegistry, BlockStateId},
    worldgen::{tags::TagDefinitions, terrain::TerrainBlockStates},
};
use serde_json::Value;
use std::{collections::BTreeSet, io, path::Path, sync::Arc};

pub const MATERIALS: [&str; 6] = ["bedrock", "dirt", "stone", "sand", "oak_planks", "bricks"];
#[derive(Clone, Copy)]
pub struct StateFacts {
    air: bool,
    fluid: bool,
    air_block: bool,
    motion: bool,
    no_leaves: bool,
}
impl HeightmapState for StateFacts {
    fn is_air(self) -> bool {
        self.air
    }
    fn is_air_block(self) -> bool {
        self.air_block
    }
    fn has_fluid(self) -> bool {
        self.fluid
    }
    fn blocks_motion_in_heightmap(self) -> bool {
        self.motion
    }
    fn blocks_motion_in_heightmap_no_leaves(self) -> bool {
        self.no_leaves
    }
}
#[derive(Clone)]
pub struct Properties(Arc<Vec<StateFacts>>);
#[cfg(any(test, feature = "test-support"))]
impl Properties {
    /// Heightmap facts for tests, per state: (air, has a fluid, blocks
    /// motion, blocks motion but is not leaves). State 0 is minecraft:air.
    pub fn for_tests(states: &[(bool, bool, bool, bool)]) -> Self {
        Self(Arc::new(
            states
                .iter()
                .enumerate()
                .map(|(i, &(air, fluid, motion, no_leaves))| StateFacts {
                    air,
                    fluid,
                    air_block: i == 0,
                    motion,
                    no_leaves,
                })
                .collect(),
        ))
    }
}
impl TerrainBlockStates for Properties {
    type State = StateFacts;
    fn heightmap_state(&self, id: BlockStateId) -> StateFacts {
        self.0[id.0 as usize]
    }
}
/// The block registry and the facts read from `facts.json` and the block tags:
/// everything world generation and collisions need, with none of the block
/// models or baked sprites.
pub struct Assets {
    /// Shared by world generation threads for as long as this installation is in use.
    pub registry: BlockRegistry,
    pub properties: Properties,
    pub material_states: [BlockStateId; 6],
    /// Block names in `#minecraft:blocks_fluid_flow` (fluid flow vectors).
    pub blocks_fluid_flow: BTreeSet<String>,
}
/// The block models and their baked sprites, read from the pack at `root` over
/// an existing block registry: everything the mesher and renderer need.
pub struct RenderAssets {
    pub sprite_size: u32,
    pub sprite_minimum_size: u32,
    /// The block sprites' RGBA, layer by layer: as built until a renderer has
    /// them, then kept compressed ([`SpritePixels`]).
    pub pixels: SpritePixels,
    /// Native-resolution first frames (square RGBA8) retained for layers whose native side
    /// exceeded `sprite_size`; empty for packs where every texture fits in the array edge.
    pub oversized_pixels: std::collections::BTreeMap<u32, Vec<u8>>,
    pub texture_layers: u32,
    pub model_catalog: crate::models::StateModels,
    /// Shared parsed resources; item-only validation errors surface at item preparation.
    pub model_library: std::result::Result<Arc<horizon_assets::resolve::ModelLibrary>, String>,
    pub model_placements: Vec<(horizon_core::position::BlockPos, BlockStateId)>,
    pub model_gallery: Vec<Value>,
    pub animations: Vec<crate::sprites::SpriteAnimation>,
    pub sprite_layers: std::collections::BTreeMap<String, u32>,
    /// Sprite names whose `sprite_layers` entry is the missing texture (a failed load or a
    /// capacity drop): a fluid look naming one has no loaded sprite to draw.
    pub missing_sprites: std::collections::HashSet<String>,
    /// OptiFine's emissive block overlays: base sprite and overlay sprite names.
    pub emissive: Vec<(String, String)>,
    pub translucent_layers: Vec<bool>,
    /// Each layer's `MipmapGenerator` settings.
    pub sprite_mips: Vec<crate::mipmap::Settings>,
    /// The resource packs' LabPBR maps (normals, specular), layer by layer at `pbr_size`:
    /// empty when they ship none.
    pub pbr_normals: Vec<u8>,
    pub pbr_specular: Vec<u8>,
    pub pbr_size: u32,
    /// OptiFine connected textures (empty without `optifine/ctm` files).
    pub connected: crate::connected::ConnectedTextures,
    /// Fusion connected textures (empty without Fusion's connecting textures and models).
    pub fusion: crate::fusion::FusionTextures,
    pub(crate) better_grass: Option<crate::better_grass::BetterGrass>,
    /// Resource pack light palettes, shared with the renderer for this load.
    pub lightmaps: Option<Arc<dyn crate::pack_hooks::Lightmaps>>,
    /// The keyframe animations mods and packs ship (`neoforge/animations/entity`), by id.
    pub mod_animations: crate::mod_animations::Animations,
    /// The mods' registered render pipelines as this load built them.
    pub mod_pipelines: crate::mod_pipelines::Pipelines,
    /// Counts up on every successful resource load, including model-only changes.
    /// Only publishing this store invalidates the previous store's model handles and sprites.
    pub generation: u64,
}
impl RenderAssets {
    /// Resolve a registered standalone model in this published store.
    pub fn model(
        &self,
        id: &mod_api::Identifier,
    ) -> std::result::Result<mod_api::ModelRef, mod_api::ModelError> {
        let slot = self
            .model_catalog
            .standalone_slot(&id.to_string())
            .ok_or(mod_api::ModelError::UnknownModel)?;
        Ok(mod_api::__private::built::model_ref(self.generation, slot))
    }
    /// The keyframe animation `id` of this published store
    /// (`assets/<namespace>/neoforge/animations/entity/<path>.json`).
    pub fn animation(&self, id: &mod_api::Identifier) -> Option<mod_api::AnimationHolder> {
        self.mod_animations.get(id).cloned()
    }

    /// The handle of the registered render pipeline `id` in this published store.
    pub fn render_pipeline(
        &self,
        id: &mod_api::Identifier,
    ) -> std::result::Result<mod_api::RenderPipelineRef, mod_api::RenderPipelineError> {
        self.mod_pipelines.resolve(id)
    }

    /// Validate a handle once at consumption, before appending any geometry.
    pub fn resolve_model(
        &self,
        model: mod_api::ModelRef,
    ) -> std::result::Result<&crate::models::catalog::BakedModel, mod_api::ModelError> {
        use mod_api::__private::game::Fields;
        let fields = model.fields();
        if fields.generation != self.generation {
            return Err(mod_api::ModelError::StaleModel);
        }
        self.model_catalog
            .model_by_slot(fields.slot)
            .ok_or(mod_api::ModelError::UnknownModel)
    }
}

/// The block sprites' pixels for a renderer to upload. Once a renderer has
/// them ([`Self::pack`]) they are kept lz4-compressed: the GPU holds the
/// texture array, and the copy only serves a renderer made again (another
/// window, a lost device, another graphics API), which waits for
/// [`Self::get`] to uncompress them. Shared by the window and the workers'
/// `RenderAssets`, so the compressed form replaces the raw one in place.
pub struct SpritePixels(Arc<PixelStore>);
struct PixelStore {
    len: usize,
    /// Set by the first `pack`: later calls cost one atomic read.
    packing: std::sync::atomic::AtomicBool,
    /// As built; dropped once `packed` holds them.
    raw: std::sync::Mutex<Option<Arc<Vec<u8>>>>,
    packed: std::sync::OnceLock<Vec<u8>>,
}
impl SpritePixels {
    pub fn new(pixels: Vec<u8>) -> Self {
        Self(Arc::new(PixelStore {
            len: pixels.len(),
            packing: std::sync::atomic::AtomicBool::new(false),
            raw: std::sync::Mutex::new(Some(Arc::new(pixels))),
            packed: std::sync::OnceLock::new(),
        }))
    }
    /// Their size in bytes, uncompressed.
    pub fn len(&self) -> usize {
        self.0.len
    }
    pub fn is_empty(&self) -> bool {
        self.0.len == 0
    }
    /// The pixels as built, uncompressed again once packed.
    pub fn get(&self) -> Arc<Vec<u8>> {
        let raw = self.0.raw.lock().unwrap_or_else(|e| e.into_inner()).clone();
        raw.unwrap_or_else(|| {
            let packed = self.0.packed.get().map(Vec::as_slice).unwrap_or_default();
            Arc::new(
                lz4_flex::decompress_size_prepended(packed)
                    .ok()
                    .filter(|p| p.len() == self.0.len)
                    .unwrap_or_else(|| vec![0; self.0.len]),
            )
        })
    }
    /// Keep them compressed from now on, once a renderer has uploaded them:
    /// compressed on a thread of their own, the raw copy dropped after.
    pub fn pack(&self) {
        use std::sync::atomic::Ordering;
        if self.0.len == 0 || self.0.packing.swap(true, Ordering::Relaxed) {
            return;
        }
        let store = self.0.clone();
        let job = move || {
            let raw = store.raw.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(raw) = raw {
                let _ = store.packed.set(lz4_flex::compress_prepend_size(&raw));
                // `get` reads the compressed copy from here on.
                *store.raw.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
        };
        let fallback = job.clone();
        if std::thread::Builder::new()
            .name("Sprite packing".into())
            .spawn(job)
            .is_err()
        {
            fallback();
        }
    }
}
/// The last `RenderAssets::generation` handed out.
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
impl Assets {
    pub fn load(root: &Path) -> Result<Self> {
        #[derive(serde::Deserialize)]
        struct Manifest {
            data_version: i64,
        }
        let manifest: Manifest =
            horizon_world::json_file::read(&root.join("horizon-resources.json"))?;
        if manifest.data_version != i64::from(DATA_VERSION) {
            return Err(invalid("resources do not match Horizon's pinned data version").into());
        }
        let (registry, flags) = horizon_world::level::data::load_registry_with_flags(root)?;
        // Parse the bundle straight into its string map instead of a `Value`
        // tree that is only unwrapped back into tag texts. Tag order cannot
        // matter here: the tags read below land in sets, and any tag left
        // unresolved by `build` errors either way.
        let bundle: std::collections::BTreeMap<String, String> =
            horizon_world::json_file::read(&root.join("block-tags.json"))?;
        let mut definitions = TagDefinitions::default();
        for (name, text) in &bundle {
            definitions.apply_json(name, "vanilla", text)?;
        }
        let built =
            definitions.build(|name, _| registry.default_state(name).map(|_| name.to_owned()))?;
        if !built.missing.is_empty() {
            return Err(invalid("unresolved block tags").into());
        }
        // Sorted name lists searched by binary search: building two
        // `BTreeSet`s cost a node allocation per entry, and the per-state
        // facts below only ever ask whether one name is listed.
        let mut motion: Vec<&str> = built
            .tags
            .get("minecraft:blocks_motion_in_heightmap")
            .ok_or_else(|| invalid("missing motion tag"))?
            .iter()
            .map(String::as_str)
            .collect();
        motion.sort_unstable();
        let mut no_leaves: Vec<&str> = built
            .tags
            .get("minecraft:blocks_motion_in_heightmap_no_leaves")
            .ok_or_else(|| invalid("missing no-leaves motion tag"))?
            .iter()
            .map(String::as_str)
            .collect();
        no_leaves.sort_unstable();
        let blocks_fluid_flow = built
            .tags
            .get("minecraft:blocks_fluid_flow")
            .ok_or_else(|| invalid("missing fluid flow tag"))?
            .iter()
            .cloned()
            .collect();
        // Consecutive states usually belong to one block, so the three
        // name-derived facts are looked up once per run of equal names
        // instead of once per state.
        let mut facts = Vec::with_capacity(flags.len());
        let mut last_name = "";
        let mut last = (false, false, false);
        for (i, &(air, fluid)) in flags.iter().enumerate() {
            let state = registry
                .state(BlockStateId(i as u32))
                .ok_or_else(|| invalid("missing registry state"))?;
            let name: &str = &state.name;
            if name != last_name {
                last_name = name;
                last = (
                    name == "minecraft:air",
                    motion.binary_search(&name).is_ok(),
                    no_leaves.binary_search(&name).is_ok(),
                );
            }
            facts.push(StateFacts {
                air,
                fluid,
                air_block: last.0,
                motion: last.1,
                no_leaves: last.2,
            });
        }
        let properties = Properties(Arc::new(facts));
        let mut material_states = [BlockStateId(0); 6];
        for (layer, name) in MATERIALS.iter().enumerate() {
            material_states[layer] = registry
                .default_state(&format!("minecraft:{name}"))
                .ok_or_else(|| invalid("missing test-scene material"))?;
        }
        // Chunks hold every state of this registry: content mods can take it
        // past vanilla's 16-bit global palette.
        crate::chunk::set_block_states(registry.len());
        let registry = registry.intern(mod_api::__private::registry_installation_identity());
        Ok(Self {
            registry,
            properties,
            material_states,
            blocks_fluid_flow,
        })
    }
    /// The models and sprites of another resource root over these blocks
    /// (resource packs changed): the registry and block facts come from the
    /// game data, which resource packs do not touch.
    pub fn reload(&self, root: &crate::resource_source::ResourceRoot) -> Result<RenderAssets> {
        RenderAssets::load(root, self)
    }
    /// [`Assets::reload`] with the model library already parsed.
    ///
    /// Parsing it reads every model file under `assets/`, which needs no
    /// block registry, so a caller that has the files to spare can start
    /// it before `Assets::load` finishes and hand the result in here. On
    /// a cold cache that is most of a second of reading moved off the
    /// critical path.
    pub fn reload_with_models(
        &self,
        root: &crate::resource_source::ResourceRoot,
        parsed: crate::model_library::ParsedModels,
    ) -> Result<RenderAssets> {
        RenderAssets::load_with_parsed(root, self, true, Some(parsed))
    }
    /// [`Assets::reload`] for a server, which draws nothing: the sprites'
    /// layers, without the block or item models or the textures' pixels.
    pub fn reload_for_server(
        &self,
        root: &crate::resource_source::ResourceRoot,
    ) -> Result<RenderAssets> {
        RenderAssets::load_with(root, self, false)
    }
}
/// Puts the first sprites in the block atlas: [`MATERIALS`], then the ones mods' face sprite pickers
/// name (`pickers`), tile sheets no model names too. Each picker sprite, a material as well, keeps a
/// layer of its own: a picker finds its faces by their sprites' layers and tells its sprites apart by
/// index, so one with stone's pixels must not share stone's layer, nor two identical sprites one
/// layer. That is decided before any texture is inserted.
pub(crate) fn insert_first_sprites<'a>(
    sprites: &mut crate::sprites::Sprites,
    pickers: impl IntoIterator<Item = &'a str> + Clone,
) -> Result<()> {
    sprites.keep_apart(pickers.clone().into_iter().map(str::to_owned));
    for name in MATERIALS {
        sprites.insert(&format!("minecraft:block/{name}"))?;
    }
    for name in pickers {
        sprites.insert(name)?;
    }
    Ok(())
}
impl RenderAssets {
    pub fn load(root: &crate::resource_source::ResourceRoot, assets: &Assets) -> Result<Self> {
        Self::load_with(root, assets, true)
    }
    #[horizon_mod_api_macros::replaceable]
    fn load_with(
        root: &crate::resource_source::ResourceRoot,
        assets: &Assets,
        draws: bool,
    ) -> Result<Self> {
        Self::load_with_parsed(root, assets, draws, None)
    }
    /// `parsed`: the model library when a caller parsed it ahead of this
    /// (see [`Assets::reload_with_models`]); otherwise it is parsed here.
    fn load_with_parsed(
        root: &crate::resource_source::ResourceRoot,
        assets: &Assets,
        draws: bool,
        parsed: Option<crate::model_library::ParsedModels>,
    ) -> Result<Self> {
        let registry = &assets.registry;
        let mut sprites = crate::sprites::Sprites::with_disk_cache(root);
        let pickers = crate::mesher::face_sprite_picker_sprites().filter(|_| draws);
        insert_first_sprites(&mut sprites, pickers)?;
        if draws {
            for id in root.runtime_block_sprites() {
                sprites.insert(id)?;
            }
        }
        // A server draws no block and no item: its block models (about 16 MB
        // baked) and item model library (7 MB) stay empty.
        let parsed = match parsed {
            Some(parsed) => parsed,
            None if draws => {
                let _step = crate::spans::startup::step("core.models_parse");
                crate::model_library::ParsedModels::load(root.source())
            }
            None => crate::model_library::ParsedModels::default(),
        };
        // Connected-texture rules find their faces by sprite layer: what they match by name keeps a
        // layer of its own, decided before the models insert their textures.
        let ctm_rules = if draws {
            horizon_optifine::ctm::load(root.source())
        } else {
            Vec::new()
        };
        sprites.keep_apart(crate::connected::ConnectedTextures::matched_sprites(
            &ctm_rules,
        ));
        let mut models = if draws {
            let _step = crate::spans::startup::step("core.models_bake");
            crate::models::prepare_with_models(root, registry, &mut sprites, &parsed)?
        } else {
            crate::models::PreparedModels::default()
        };
        let model_library = {
            let _step = crate::spans::startup::step("core.item_library");
            parsed.into_item_library()
        };
        // Fluids are drawn by the fluid renderer, not block models; breaking
        // progress uses the destroy-stage overlays.
        for name in [
            "water_still",
            "water_flow",
            "water_overlay",
            "lava_still",
            "lava_flow",
        ] {
            sprites.insert(&format!("minecraft:block/{name}"))?;
        }
        for model in crate::fluid_models::resolved() {
            for name in [
                Some(&model.still),
                Some(&model.flowing),
                model.overlay.as_ref(),
            ]
            .into_iter()
            .flatten()
            {
                sprites.insert(name)?;
            }
        }
        // The flat layer first: the optional look sprites below must not take the last
        // layer it needs and leave a sprite-less fluid with the missing texture.
        if crate::fluid_models::has_flat_look() {
            sprites.insert_flat(crate::fluid_render::FLAT_SPRITE)?;
        }
        // A sprite no pack has leaves vanilla's in place, in the world and in items. After the
        // flat layer, so a restyle never takes the last layer a sprite-less fluid needs.
        for ids in [
            crate::fluid_models::VANILLA_WATER,
            crate::fluid_models::VANILLA_LAVA,
        ] {
            let Some(over) = crate::fluid_models::vanilla_override(ids) else {
                continue;
            };
            for name in [over.still, over.flowing, over.overlay]
                .into_iter()
                .flatten()
            {
                if let Err(why) = sprites.try_insert(&name) {
                    log::warn!("Horizon: fluid sprite {name:?}: {why}; vanilla's is drawn");
                }
            }
        }
        for name in crate::fluid_models::look_sprites() {
            let _ = sprites.try_insert(&name);
        }
        for stage in 0..10 {
            sprites.insert(&format!("minecraft:block/destroy_stage_{stage}"))?;
            sprites.insert(&format!("minecraft:block/destroy_oit_stage_{stage}"))?;
        }
        let fusion = if draws {
            let _step = crate::spans::startup::step("core.fusion");
            crate::fusion::FusionTextures::load(
                root.source(),
                registry,
                &mut sprites,
                &mut models.catalog,
            )
        } else {
            Default::default()
        };
        let mut emissive = Vec::new();
        let connected = if draws {
            crate::native_emissive::load(root.source(), &mut sprites);
            // A side's sprite, for rules that connect by tile: the first quad facing it.
            let catalog = &models.catalog;
            let mut found = Vec::new();
            let iron_bars = if ctm_rules.is_empty() {
                std::collections::HashSet::new()
            } else {
                iron_bars_blocks(root.prepared())?
            };
            let heights = if ctm_rules.iter().any(|r| r.connect_height.is_some()) {
                collision_heights(root.prepared(), registry)?
            } else {
                Vec::new()
            };
            crate::connected::ConnectedTextures::load(
                root.source(),
                ctm_rules,
                registry,
                &mut sprites,
                |state| {
                    registry
                        .state(state)
                        .is_some_and(|s| iron_bars.contains(s.name.as_str()))
                },
                |state, face| {
                    let side = horizon_assets::model::Direction::ALL[face as usize];
                    catalog
                        .models_at(
                            state,
                            horizon_core::position::BlockPos::new(0, 0, 0),
                            &mut found,
                        )
                        .ok()?;
                    found
                        .iter()
                        .flat_map(|m| &m.faces)
                        .find(|f| f.quad.facing == side)
                        .map(|f| f.layer)
                },
                |state| heights.get(state.0 as usize).copied().flatten(),
            )
        } else {
            Default::default()
        };
        let better_grass = draws
            .then(|| crate::better_grass::BetterGrass::load(root, registry, &mut sprites))
            .transpose()?;
        // After the connected tiles: a tile identical to a block shares its layer, and the
        // overlays skip shared layers.
        if draws {
            emissive = crate::native_emissive::load_optifine(root.source(), &mut sprites);
        }
        sprites.save_disk_cache();
        if draws {
            sprites.finish();
        } else {
            sprites.finish_without_pixels();
        }
        // `finish` grows the buffer by doubling: keep only the bytes in use.
        sprites.pixels.shrink_to_fit();
        let missing_sprites = sprites.missing_sprites();
        let generation = GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        Ok(Self {
            sprite_size: sprites.size,
            sprite_minimum_size: sprites.minimum_size,
            texture_layers: u32::try_from(sprites.count())?,
            pixels: SpritePixels::new(sprites.pixels),
            oversized_pixels: sprites.oversized_pixels,
            model_catalog: models.catalog,
            model_library,
            model_placements: models.placements,
            model_gallery: models.states,
            animations: sprites.animations,
            sprite_layers: sprites.layers,
            missing_sprites,
            emissive,
            translucent_layers: sprites.translucent,
            sprite_mips: sprites.mips,
            pbr_normals: sprites.normals,
            pbr_specular: sprites.specular,
            pbr_size: sprites.pbr_size,
            connected,
            fusion,
            better_grass,
            lightmaps: if draws {
                crate::pack_hooks::formats().lightmaps(root.source())
            } else {
                None
            },
            mod_animations: crate::mod_animations::Animations::load(root.source()),
            // A required pipeline that doesn't build fails the load: nothing of it is published.
            mod_pipelines: crate::mod_pipelines::Pipelines::load(root.source(), generation)?,
            generation,
        })
    }
}

/// Block ids whose vanilla class chain includes `IronBarsBlock` (iron bars, glass panes, and mod
/// panes/bars extending the same class), read from prepared `block-behaviours.json`.
fn iron_bars_blocks(prepared: &Path) -> Result<std::collections::HashSet<String>> {
    #[derive(Default, serde::Deserialize)]
    struct BlockClasses {
        #[serde(default)]
        blocks: Vec<BlockClassEntry>,
    }
    #[derive(serde::Deserialize)]
    struct BlockClassEntry {
        name: String,
        #[serde(default)]
        class: Vec<String>,
    }
    let behaviours = match std::fs::read(prepared.join("block-behaviours.json")) {
        Ok(bytes) => serde_json::from_slice::<BlockClasses>(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => BlockClasses::default(),
        Err(error) => return Err(error.into()),
    };
    Ok(behaviours
        .blocks
        .into_iter()
        .filter(|b| b.class.iter().any(|c| c == "IronBarsBlock"))
        .map(|b| b.name)
        .collect())
}

/// Per-state cached collision heights (`max(Axis::Y)`, `0.0` for an empty shape, `None` for
/// uncached/dynamic states) read from prepared `cached-collision.nbt`.
fn collision_heights(prepared: &Path, registry: &BlockRegistry) -> Result<Vec<Option<f32>>> {
    let path = prepared.join("cached-collision.nbt");
    let file = match horizon_world::registry::BlockTableFile::open(&path, registry) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let cached =
        horizon_world::collision::CachedCollisionRegistry::from_table(file.table("collision")?)?;
    let mut heights = Vec::with_capacity(registry.len());
    for id in 0..registry.len() as u32 {
        let height = cached.cached_shape(BlockStateId(id))?.map(|shape| {
            shape
                .bounds()
                .map_or(0.0, |b| b.max(horizon_core::geometry::Axis::Y)) as f32
        });
        heights.push(height);
    }
    Ok(heights)
}

#[cfg(test)]
#[path = "assets_registry_tests.rs"]
mod registry_tests;

#[cfg(test)]
mod tests {
    use crate::items::ConsumeEffect;
    use horizon_world::loot::PackOverlay;

    #[test]
    #[ignore = "daily"]
    fn archive_world_override_loads_over_real_prepared_tables_without_unpacking()
    -> crate::Result<()> {
        use crate::{
            packs::{self, Pack, Source},
            resource_source::{ResourceRoot, ResourceSource},
        };
        use std::{fs, io::Write};
        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let prepared = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES")
                .ok_or("HORIZON_TEST_RESOURCES is required")?,
        );
        let scratch = Scratch(
            std::env::temp_dir().join(format!("horizon-real-archive-world-{}", std::process::id())),
        );
        fs::create_dir_all(&scratch.0)?;
        let model = "assets/minecraft/models/block/stone.json";
        let original_model = fs::read(prepared.join(model))?;
        let jar = scratch.0.join("world.jar");
        let mut writer = zip::ZipWriter::new(fs::File::create(&jar)?);
        writer.start_file(model, zip::write::SimpleFileOptions::default())?;
        writer.write_all(br##"{"textures":{"all":"archive:block/stone","particle":"#all"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"north":{"texture":"#all"}}}]}"##)?;
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, 16, 16);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()?
                .write_image_data(&[217, 34, 87, 255].repeat(256))?;
        }
        writer.start_file(
            "assets/archive/textures/block/stone.png",
            zip::write::SimpleFileOptions::default(),
        )?;
        writer.write_all(&png)?;
        writer.finish()?;
        let source = packs::resources(
            ResourceSource::directory(prepared.clone()),
            &[Pack::mod_layer("archive".into(), Source::Zip(jar))],
        )?;
        let root = ResourceRoot::new(prepared.clone(), scratch.0.join("cache"), source);
        let assets = super::Assets::load(root.prepared())?;
        let render = assets.reload(&root)?;
        let stone = assets
            .registry
            .default_state("minecraft:stone")
            .ok_or("missing stone")?;
        let models = render
            .model_catalog
            .collect(stone, horizon_core::position::BlockPos::new(0, 0, 0))?;
        assert_eq!(models[0].1.faces.len(), 1);
        let layer = render.sprite_layers["archive:block/stone"];
        assert_eq!(models[0].1.faces[0].layer, layer);
        let offset = layer as usize * (render.sprite_size * render.sprite_size * 4) as usize;
        assert_eq!(render.pixels.get()[offset..offset + 4], [217, 34, 87, 255]);
        assert_eq!(fs::read(prepared.join(model))?, original_model);
        assert!(!prepared.join("assets/archive").exists());
        assert!(!scratch.0.join("assets").exists());
        eprintln!(
            "archive-backed render loaded {} prepared states and {} sprite layers without unpacking",
            assets.registry.len(),
            render.texture_layers
        );
        Ok(())
    }

    #[test]
    fn always_edible_and_consume_effects_loaded() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client/26.4.1");
        if !root.join("items.json").exists() {
            return;
        }
        let assets = crate::assets::Assets::load(&root).unwrap();
        let facts = crate::blocks::BlockFacts::load(&root, &assets.registry).unwrap();
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let items = crate::items::Items::load(
            &root,
            &assets.registry,
            &facts,
            &PackOverlay::NONE,
            &defaults,
        )
        .unwrap();

        let apple = items.get("minecraft:golden_apple").expect("golden apple");
        assert!(apple.can_always_eat);
        assert!(apple.food.is_some());
        assert!(!apple.consumable.as_ref().unwrap().effects.is_empty());

        let enchanted = items
            .get("minecraft:enchanted_golden_apple")
            .expect("enchanted golden apple");
        assert!(enchanted.can_always_eat);
        assert!(enchanted.food.is_some());
        assert!(!enchanted.consumable.as_ref().unwrap().effects.is_empty());

        let beef = items.get("minecraft:cooked_beef").expect("cooked beef");
        assert!(!beef.can_always_eat);
        assert!(beef.food.is_some());

        // Consumables without food, their style and their remainders.
        use horizon_core::use_animation::UseAnimation;
        let milk = items.get("minecraft:milk_bucket").expect("milk bucket");
        let drink = milk.consumable.as_ref().unwrap();
        assert!(milk.food.is_none());
        assert_eq!(drink.effects, [ConsumeEffect::ClearAllEffects]);
        assert_eq!((drink.ticks(), drink.animation), (32, UseAnimation::Drink));
        assert_eq!(
            drink.sound.as_deref(),
            Some("minecraft:entity.generic.drink")
        );
        assert!(!drink.particles);
        assert_eq!(milk.use_remainder.as_deref(), Some("minecraft:bucket"));
        let honey = items.get("minecraft:honey_bottle").expect("honey bottle");
        let sip = honey.consumable.as_ref().unwrap();
        assert_eq!(sip.ticks(), 40);
        assert_eq!(
            sip.sound.as_deref(),
            Some("minecraft:item.honey_bottle.drink")
        );
        assert_eq!(
            sip.effects,
            [ConsumeEffect::RemoveEffects(vec![
                "minecraft:poison".into()
            ])]
        );
        assert_eq!(
            honey.use_remainder.as_deref(),
            Some("minecraft:glass_bottle")
        );
        let kelp = items.get("minecraft:dried_kelp").unwrap();
        let bite = kelp.consumable.as_ref().unwrap();
        assert_eq!((bite.ticks(), bite.animation), (16, UseAnimation::Eat));
        assert_eq!(bite.sound.as_deref(), Some("minecraft:entity.generic.eat"));
        assert!(bite.particles && kelp.use_remainder.is_none());
        let chorus = items.get("minecraft:chorus_fruit").unwrap();
        assert_eq!(
            chorus.consumable.as_ref().unwrap().effects,
            [ConsumeEffect::TeleportRandomly(
                horizon_world::teleport_consume::TeleportConsume {
                    diameter: 16.0,
                    directional_particles: true,
                }
            )]
        );
        let chicken = items.get("minecraft:chicken").unwrap();
        assert!(matches!(
            chicken.consumable.as_ref().unwrap().effects[..],
            [ConsumeEffect::ApplyEffects { probability, .. }] if probability == 0.3
        ));
    }

    #[test]
    fn sprite_pixels_come_back_the_same_once_packed() {
        // Two layers of 16x16 RGBA with some structure, as sprites have.
        let pixels: Vec<u8> = (0..2 * 16 * 16 * 4).map(|i| (i * 7 % 251) as u8).collect();
        let stored = super::SpritePixels::new(pixels.clone());
        assert_eq!(*stored.get(), pixels);
        stored.pack();
        stored.pack();
        // The packing thread drops the raw copy once the compressed one is set.
        let started = std::time::Instant::now();
        while stored.0.raw.lock().unwrap().is_some() {
            assert!(started.elapsed().as_secs() < 10, "packing never finished");
            std::thread::yield_now();
        }
        assert!(
            stored
                .0
                .packed
                .get()
                .is_some_and(|p| p.len() < pixels.len())
        );
        assert_eq!(*stored.get(), pixels);
        assert_eq!(stored.len(), pixels.len());
    }

    #[test]
    fn iron_bars_blocks_reads_class_chain_not_name() -> crate::Result<()> {
        let dir = tempfile::tempdir()?;
        assert!(super::iron_bars_blocks(dir.path())?.is_empty());
        std::fs::write(
            dir.path().join("block-behaviours.json"),
            serde_json::json!({
                "blocks": [
                    {
                        "name": "mod:crystal_pane",
                        "class": ["StainedGlassPaneBlock", "IronBarsBlock", "CrossCollisionBlock", "Block"]
                    },
                    {
                        "name": "minecraft:iron_bars",
                        "class": ["IronBarsBlock", "CrossCollisionBlock", "Block"]
                    },
                    {
                        "name": "mod:fake_glass_pane",
                        "class": ["Block"]
                    }
                ]
            })
            .to_string(),
        )?;
        let panes = super::iron_bars_blocks(dir.path())?;
        assert!(panes.contains("mod:crystal_pane"));
        assert!(panes.contains("minecraft:iron_bars"));
        assert!(!panes.contains("mod:fake_glass_pane"));
        Ok(())
    }
}
