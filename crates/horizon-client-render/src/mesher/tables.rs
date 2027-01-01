// Baked per-state meshing lookup tables, tint resolution, and flat light helpers.

/// Derived per-state facts, exposed for the section-mesh parity gate.
#[derive(Clone, Copy, Debug)]
pub struct MeshFacts {
    pub shade: f32,
    pub emissive: bool,
    pub legacy_solid: bool,
    pub light_permeable: bool,
    pub solid_render: bool,
    pub full_collision: bool,
    pub emission: u8,
    pub overlay: bool,
    pub tint_sources: u8,
}
pub struct MeshTables {
    info: InfoTable,
    /// `Info::solid` by state, packed apart: the opacity mask of a section
    /// reads 8,000 states, and a few bytes each stay in cache where `Info`
    /// does not.
    solid: Vec<bool>,
    /// By state, bit `d` set where its occlusion face toward direction `d` is the
    /// full block (`Info::face` 1): a face looking at it never shows.
    full_faces: Vec<u8>,
    /// Per-state AO and light facts packed into one byte each (`lighting::AoInfo`),
    /// keeping `lighting::ambient_occlusion`'s random neighbour lookups in L1D cache.
    /// Empty if any state cannot be represented losslessly (falls back to `info`).
    ao_info: Vec<lighting::AoInfo>,
    /// Per-state flags packed into one byte each (`StateFlags`) so hidden-block
    /// checks, leaf culling, and neighbour face culling stay in L1D cache.
    state_flags: Vec<StateFlags>,
    pub visibility: FaceVisibility,
    water_still: u16,
    water_flow: u16,
    water_overlay: u16,
    lava_still: u16,
    lava_flow: u16,
    /// Each mod fluid's sprites, in registration order; none draws it as water.
    mod_fluids: Vec<Option<ModFluidLayers>>,
    /// Vanilla's water and lava, where a mod restyles them.
    vanilla_water: Option<ModFluidLayers>,
    vanilla_lava: Option<ModFluidLayers>,
    animated_layers: Vec<bool>,
    /// The layers of the states mods colour (`register_block_tint_sources`).
    mod_tints: mod_tint::ModTints,
    /// The mods' section geometry renderers (`add_section_geometry`), in registration order.
    section_geometry: Arc<[mod_geometry::Renderer]>,
    /// The states mods pick face sprites for (`register_face_sprite_pickers`).
    face_pickers: mod_sprites::FacePickers,
    /// Resource packs' Polytone block and fluid colormaps (#11486), and the water's.
    colormaps: Vec<Arc<crate::environment::Colormap>>,
    water_colormap: Option<u16>,
}
/// What a mod's fluid, or a vanilla fluid a mod restyles, draws with ([`crate::fluid_models`]).
#[derive(Clone, Copy)]
struct ModFluidLayers {
    still: u16,
    flow: u16,
    overlay: Option<u16>,
    /// `0xRRGGBB`, or none for the biome's water colour.
    tint: Option<u32>,
    /// Whether its quads go with the translucent ones, as water's always do.
    translucent: bool,
}
/// Vanilla's four biome colour functions (`BiomeColors`) with what the packs replace them by:
/// `biome_colors` (a colormap or a flat colour), else the colormap a block modifier gives
/// `grass_block`, `oak_leaves` or `leaf_litter`, or a fluid modifier gives water, which Polytone
/// spreads to every block of that function. Each with the tints that read it.
fn biome_functions(
    pack_root: &horizon_assets::resource_source::ResourceSource,
    modifiers: &[(bool, horizon_polytone::Targets, String)],
) -> Vec<(&'static [Tint], crate::environment::Colormap)> {
    use crate::environment::Colormap;
    use horizon_polytone::colors::BiomeColor;
    const FUNCTIONS: [(&str, &str, &[Tint]); 4] = [
        (
            "grass",
            "minecraft:grass_block",
            &[
                Tint::Grass,
                Tint::GrassBlock,
                Tint::TallGrassUpper,
                Tint::SugarCane,
            ],
        ),
        ("foliage", "minecraft:oak_leaves", &[Tint::Foliage]),
        ("dry_foliage", "minecraft:leaf_litter", &[Tint::DryFoliage]),
        ("water", "minecraft:water", &[Tint::Water]),
    ];
    let colors = horizon_polytone::colors::PackColors::from_files(
        pack_root.namespaces("assets").into_iter().map(|namespace| {
            let base = format!("assets/{namespace}/polytone");
            (
                pack_root
                    .read_to_string(&format!("{base}/color.properties"))
                    .ok(),
                pack_root
                    .read_to_string(&format!("{base}/colors.json"))
                    .ok(),
            )
        }),
    );
    FUNCTIONS
        .into_iter()
        .filter_map(|(function, block, tints)| {
            let colormap = match colors.biome_color(function) {
                Some(BiomeColor::Flat(rgb)) => Some(Colormap::flat(rgb)),
                Some(BiomeColor::Colormap(id)) => Colormap::load(pack_root, &id),
                None => modifiers
                    .iter()
                    .find(|(fluid, targets, _)| {
                        *fluid == (function == "water") && targets.matches(block, |_| false)
                    })
                    .and_then(|(_, _, id)| Colormap::load(pack_root, id)),
            }?;
            Some((tints, colormap))
        })
        .collect()
}
fn redstone_color(power: u8) -> u32 {
    // RedstoneWireBlock.COLORS, or a pack's.
    if let Some(color) = crate::pack_palette::redstone(power) {
        return color;
    }
    let f = f32::from(power) / 15.0;
    let r = f * 0.6 + if f > 0.0 { 0.4 } else { 0.3 };
    let g = (f * f * 0.7 - 0.5).clamp(0.0, 1.0);
    let b = (f * f * 0.6 - 0.7).clamp(0.0, 1.0);
    ((r * 255.0) as u32) << 16 | ((g * 255.0) as u32) << 8 | (b * 255.0) as u32
}

fn stem_color(age: u8) -> u32 {
    let a = u32::from(age);
    (a * 32) << 16 | (255 - a * 8) << 8 | (a * 4)
}
/// `BlockTintSource.color(state)` of a vanilla tint: `grass` is `GrassColor.getDefaultColor()`.
fn default_color(tint: Tint, grass: u32) -> Option<u32> {
    Some(match tint {
        Tint::None | Tint::SugarCane | Tint::Water | Tint::Mod(_) => return None,
        Tint::Grass | Tint::GrassBlock | Tint::TallGrassUpper => grass & 0xFF_FFFF,
        Tint::Foliage => 0x48_B518,
        Tint::DryFoliage => 0x5C_3C32,
        Tint::LilyPad => 0x71_C35C,
        Tint::Constant(c) => c,
        Tint::Redstone(p) => redstone_color(p),
        Tint::Stem(age) => stem_color(age),
    })
}
/// The [`TintSource`] a vanilla tint colours a face with in the world.
fn source_of(tint: Tint) -> Option<TintSource> {
    Some(match tint {
        Tint::None | Tint::Mod(_) => return None,
        Tint::Grass | Tint::GrassBlock | Tint::TallGrassUpper | Tint::SugarCane => {
            TintSource::Grass
        }
        Tint::Foliage => TintSource::Foliage,
        Tint::DryFoliage => TintSource::DryFoliage,
        Tint::Water => TintSource::Water,
        Tint::LilyPad => TintSource::Fixed(0x20_8030),
        Tint::Constant(c) => TintSource::Fixed(c),
        Tint::Redstone(p) => TintSource::Fixed(redstone_color(p)),
        Tint::Stem(age) => TintSource::Fixed(stem_color(age)),
    })
}
/// `BlockTintSource.colorInWorld` of a vanilla tint at section-local `[x, y, z]`, or `None`
/// for an untinted (-1) layer.
fn world_tint(tint: Tint, tints: &mut Tints, [x, y, z]: [i32; 3]) -> Option<u32> {
    Some(match tint {
        Tint::None | Tint::Mod(_) => return None,
        Tint::Grass | Tint::GrassBlock | Tint::SugarCane => tints.get(Resolver::Grass, x, y, z),
        Tint::TallGrassUpper => tints.get(Resolver::Grass, x, y, z),
        Tint::Foliage => tints.get(Resolver::Foliage, x, y, z),
        Tint::DryFoliage => tints.get(Resolver::Dry, x, y, z),
        Tint::Water => tints.water(x, y, z),
        Tint::Constant(c) => c,
        Tint::LilyPad => 0x20_8030,
        Tint::Redstone(p) => redstone_color(p),
        Tint::Stem(age) => stem_color(age),
    })
}
impl MeshTables {
    /// Whether a mod section-geometry renderer would add quads to a mesh, even an
    /// all-air section's (`Mesher::mesh_reusing`): such sections cannot be resolved
    /// with an empty mesh off the meshing workers.
    pub(crate) fn has_section_geometry(&self) -> bool {
        !self.section_geometry.is_empty()
    }

    pub fn new(
        assets: &Assets,
        render: &RenderAssets,
        facts: &BlockFacts,
        visibility: FaceVisibility,
        mod_tint_values: Option<ModTintValues>,
    ) -> crate::Result<Self> {
        // Terrain vertices keep the sprite layer below `OPAQUE_LAYER`.
        let layers = render.sprite_layers.values().max().map_or(0, |l| l + 1);
        if layers > u32::from(OPAQUE_LAYER) {
            return Err(
                format!("{layers} block sprites, terrain vertices index {OPAQUE_LAYER}").into(),
            );
        }
        let layer = |name: &str| -> crate::Result<u16> {
            render
                .sprite_layers
                .get(name)
                .map(|&l| l as u16)
                .ok_or_else(|| format!("missing fluid sprite {name}").into())
        };
        let fluid_models = crate::fluid_models::resolved();
        let mod_fluids = horizon_world::fluid::mod_fluids()
            .into_iter()
            .map(|(_, fluid)| {
                let model = fluid_models.iter().find(|model| model.fluid == fluid.id)?;
                Some(ModFluidLayers {
                    still: layer(&model.still).ok()?,
                    flow: layer(&model.flowing).ok()?,
                    overlay: model.overlay.as_deref().and_then(|name| layer(name).ok()),
                    tint: match model.tint {
                        crate::fluid_models::FluidTint::Biome => None,
                        crate::fluid_models::FluidTint::Fixed(tint) => Some(tint),
                    },
                    translucent: true,
                })
            })
            .collect();
        // Vanilla's fluid with a mod's changes: each sprite the mod leaves out, or no pack has,
        // stays vanilla's.
        let restyled = |ids, still: u16, flow: u16, overlay: Option<u16>| {
            let over = crate::fluid_models::vanilla_override(ids)?;
            // (a name can hold a layer that is only the missing texture's)
            let sprite = |name: Option<String>| {
                name.filter(|name| !render.missing_sprites.contains(name))
                    .and_then(|name| layer(&name).ok())
            };
            let still = sprite(over.still).unwrap_or(still);
            let flow = sprite(over.flowing).unwrap_or(flow);
            let overlay = sprite(over.overlay).or(overlay);
            let translucent = [Some(still), Some(flow), overlay]
                .into_iter()
                .flatten()
                .any(|layer| render.translucent_layers.get(usize::from(layer)) == Some(&true));
            Some(ModFluidLayers {
                still,
                flow,
                overlay,
                tint: over.tint,
                translucent,
            })
        };
        let vanilla_water = restyled(
            crate::fluid_models::VANILLA_WATER,
            layer("minecraft:block/water_still")?,
            layer("minecraft:block/water_flow")?,
            Some(layer("minecraft:block/water_overlay")?),
        );
        let vanilla_lava = restyled(
            crate::fluid_models::VANILLA_LAVA,
            layer("minecraft:block/lava_still")?,
            layer("minecraft:block/lava_flow")?,
            None,
        );
        let max_animated = render.animations.iter().map(|a| a.layer).max().unwrap_or(0);
        let mut animated_layers = vec![false; max_animated as usize + 1];
        for animation in &render.animations {
            animated_layers[animation.layer as usize] = true;
        }
        let mut covers = std::collections::HashMap::new();
        let mut info = Vec::with_capacity(facts.states.len());
        for (id, s) in facts.states.iter().enumerate() {
            let state = assets
                .registry
                .state(BlockStateId(id as u32))
                .ok_or("missing registry state")?;
            let props = &state.properties;
            let prop = |k: &str| -> u8 { props.get(k).and_then(|v| v.parse().ok()).unwrap_or(0) };
            let name = s.name.strip_prefix("minecraft:").unwrap_or(&s.name);
            // BlockColors.createDefault: tint sources by block.
            let (tints, tint_count) = match name {
                "large_fern" | "tall_grass" => {
                    if props.get("half").map(String::as_str) == Some("upper") {
                        ([Tint::TallGrassUpper; 2], 1)
                    } else {
                        ([Tint::Grass; 2], 1)
                    }
                }
                "fern" | "short_grass" | "potted_fern" | "bush" => ([Tint::Grass; 2], 1),
                "grass_block" => ([Tint::GrassBlock; 2], 1),
                "sugar_cane" => ([Tint::SugarCane; 2], 1),
                "pink_petals" | "wildflowers" => ([Tint::None, Tint::Grass], 2),
                "spruce_leaves" => ([Tint::Constant(0x61_9961); 2], 1),
                "birch_leaves" => ([Tint::Constant(0x80_A755); 2], 1),
                "oak_leaves" | "jungle_leaves" | "acacia_leaves" | "dark_oak_leaves" | "vine"
                | "mangrove_leaves" => ([Tint::Foliage; 2], 1),
                "leaf_litter" => ([Tint::DryFoliage; 2], 1),
                "water_cauldron" => ([Tint::Water; 2], 1),
                // Their in-world colour is the particle-only source's -1.
                "water" | "bubble_column" => ([Tint::None; 2], 1),
                "redstone_wire" => ([Tint::Redstone(prop("power")); 2], 1),
                "attached_melon_stem" | "attached_pumpkin_stem" => {
                    ([Tint::Constant(0xE0_C71C); 2], 1)
                }
                "melon_stem" | "pumpkin_stem" => ([Tint::Stem(prop("age")); 2], 1),
                "lily_pad" => ([Tint::LilyPad; 2], 1),
                _ => ([Tint::None; 2], 0),
            };
            // getShadeBrightness overrides; the default is 0.2 for full collision shapes.
            let overrides = [
                "TransparentBlock",
                "BarrierBlock",
                "LightBlock",
                "StructureVoidBlock",
            ];
            let shade = if overrides.iter().any(|c| s.has_class(c)) {
                1.0
            } else if s.has_class("SoulSandBlock") || s.has_class("MudBlock") {
                0.2
            } else if s.has_class("SnowLayerBlock") {
                if prop("layers") == 8 { 0.2 } else { 1.0 }
            } else if s.full_collision {
                0.2
            } else {
                1.0
            };
            let emissive = name == "magma_block"
                || (matches!(name, "sculk_sensor" | "calibrated_sculk_sensor")
                    && props.get("sculk_sensor_phase").map(String::as_str) == Some("active"));
            // OffsetType.XZ/XYZ with getMaxHorizontalOffset/getMaxVerticalOffset.
            let offset = s.max_offset();
            let mut face = [0u8; 6];
            let mut cover = [0f32; 6];
            // A server's visibility knows no state (`FaceVisibility::empty`):
            // it meshes no fluid, so these stay unset.
            for d in Direction::ALL
                .into_iter()
                .filter(|_| !visibility.is_empty())
            {
                let (face_id, shape) = visibility
                    .occlusion_face(BlockStateId(id as u32), d)
                    .ok_or("missing occlusion face")?;
                face[d as usize] = face_id.min(2) as u8;
                cover[d as usize] = *covers
                    .entry((face_id, d as u8))
                    .or_insert_with(|| fluid::coverage(shape, d));
            }
            let fluid = FluidState::from_block(state)?;
            let small_plant = small_plant(s, fluid, tint_count);
            info.push(Info {
                solid: s.solid_render,
                full: s.full_collision,
                permeable: !s.solid_render || s.dampening == 0,
                shade,
                emission: s.emission,
                tier: hdr_tier(name, s.emission),
                emissive,
                fluid,
                model: s.render_shape == RenderShape::Model,
                block_entity: s.block_entity,
                tints,
                tint_count,
                colormap: None,
                offset,
                legacy_solid: s.legacy_solid,
                overlay: s.has_class("HalfTransparentBlock") || s.has_class("LeavesBlock"),
                leaves: s.has_class("LeavesBlock"),
                pane: pane::is_pane(s),
                opaque_cube: leaf_culling::opaque_cube(
                    s.render_shape,
                    s.can_occlude,
                    s.solid_render,
                    s.full_collision,
                ),
                blocks_flow: assets.blocks_fluid_flow.contains(&*s.name),
                ice: s.has_class("IceBlock"),
                opaque_ice: s.has_class("IceBlock") && !s.has_class("FrostedIceBlock"),
                small_plant,
                roots: s.has_class("MangroveRootsBlock"),
                sturdy: s.sturdy_full,
                face,
                cover,
            });
        }
        let mut tables = Self {
            solid: info.iter().map(|i| i.solid).collect(),
            full_faces: info
                .iter()
                .map(|i| (0..6).fold(0, |bits, d| bits | u8::from(i.face[d] == 1) << d))
                .collect(),
            ao_info: lighting::AoInfo::build_table(&info),
            state_flags: StateFlags::build_table(&info),
            info: info.into_iter().collect(),
            visibility,
            water_still: layer("minecraft:block/water_still")?,
            water_flow: layer("minecraft:block/water_flow")?,
            water_overlay: layer("minecraft:block/water_overlay")?,
            lava_still: layer("minecraft:block/lava_still")?,
            lava_flow: layer("minecraft:block/lava_flow")?,
            mod_fluids,
            vanilla_water,
            vanilla_lava,
            animated_layers,
            colormaps: Vec::new(),
            water_colormap: None,
            mod_tints: mod_tint::ModTints::default(),
            section_geometry: mod_geometry::registered(),
            face_pickers: mod_sprites::FacePickers::new(
                &assets.registry,
                &render.sprite_layers,
                mod_sprites::registered(),
            ),
        };
        if let Some(registered) = mod_tint::registered() {
            tables.apply_tint_layers(&assets.registry, registered, mod_tint_values)?;
        } else if !tables.section_geometry.is_empty() || !tables.face_pickers.is_empty() {
            tables.mod_tints.values =
                Some(mod_tint_values.ok_or(
                    "section geometry or a face sprite picker needs game-prepared metadata",
                )?);
        }
        Ok(tables)
    }
    /// These tables with the colormaps of the Polytone block and fluid modifiers of the packs
    /// merged at `pack_root` (wiki "Colormaps"): a tinted block they target takes its colour
    /// from the colormap, and its own tint where the colormap's pixel is transparent. Vanilla's
    /// four biome colour functions take the packs' `biome_colors` first (wiki "Custom Colors").
    #[must_use]
    pub fn with_polytone_colormaps(
        mut self,
        pack_root: &horizon_assets::resource_source::ResourceSource,
        registry: &horizon_world::registry::BlockRegistry,
    ) -> Self {
        let modifiers = crate::environment::polytone_colormap_modifiers(pack_root);
        let biome_functions = biome_functions(pack_root, &modifiers);
        if modifiers.is_empty() && biome_functions.is_empty() {
            return self;
        }
        let mut loaded: std::collections::HashMap<String, Option<u16>> = Default::default();
        let mut index = |id: &str, colormaps: &mut Vec<Arc<crate::environment::Colormap>>| {
            *loaded.entry(id.to_owned()).or_insert_with(|| {
                let colormap = crate::environment::Colormap::load(pack_root, id)?;
                colormaps.push(Arc::new(colormap));
                Some((colormaps.len() - 1) as u16)
            })
        };
        for (tints, colormap) in biome_functions {
            self.colormaps.push(Arc::new(colormap));
            let i = Some((self.colormaps.len() - 1) as u16);
            if tints == [Tint::Water] {
                self.water_colormap = i;
            }
            self.rewrite_info(|_, info| {
                let own = &info.tints[..usize::from(info.tint_count).min(2)];
                if own.iter().any(|t| tints.contains(t)) {
                    info.colormap = i;
                }
            });
        }
        let water_function = self.water_colormap;
        for (fluid, targets, id) in &modifiers {
            if *fluid && water_function.is_some() {
                continue;
            }
            if *fluid {
                if targets.matches("minecraft:water", |_| false) {
                    self.water_colormap = index(id, &mut self.colormaps);
                }
                continue;
            }
            let Some(i) = index(id, &mut self.colormaps) else {
                continue;
            };
            self.rewrite_info(|state, info| {
                let Some(block) = registry.state(BlockStateId(state as u32)) else {
                    return;
                };
                if info.tint_count > 0 && targets.matches(&block.name, |_| false) {
                    info.colormap = Some(i);
                }
            });
        }
        self
    }
    /// Every state's row, changed by `edit(state, row)`; equal rows are kept once again.
    fn rewrite_info(&mut self, mut edit: impl FnMut(usize, &mut Info)) {
        let mut builder =
            horizon_core::interned_table::InternedBuilder::with_capacity(self.info.len());
        for (state, row) in self.info.iter().enumerate() {
            let mut row = *row;
            edit(state, &mut row);
            builder.push(row);
        }
        self.info = builder.finish();
    }
    /// Whether a terrain sprite layer has an animated clip.
    pub fn is_animated(&self, layer: u16) -> bool {
        self.animated_layers
            .get(layer as usize)
            .copied()
            .unwrap_or(false)
    }
    /// HDR output's tier of a state (`hdr_tier`), for what meshes it elsewhere (the LOD tiles).
    pub fn hdr_tier(&self, state: BlockStateId) -> u8 {
        self.info.get(state.0 as usize).map_or(0, |i| i.tier)
    }
    pub fn facts(&self, state: BlockStateId) -> Option<MeshFacts> {
        let i = self.info.get(state.0 as usize)?;
        Some(MeshFacts {
            shade: i.shade,
            emissive: i.emissive,
            legacy_solid: i.legacy_solid,
            light_permeable: i.permeable,
            solid_render: i.solid,
            full_collision: i.full,
            emission: i.emission,
            overlay: i.overlay,
            tint_sources: i.tint_count,
        })
    }
    /// Whether `state` is a full opaque cube: the only block leaf culling
    /// treats as a solid neighbour. Glass, fluids, slabs, stairs and models
    /// that only partly fill their block are not.
    pub fn opaque_cube(&self, state: BlockStateId) -> bool {
        self.info
            .get(state.0 as usize)
            .is_some_and(|i| i.opaque_cube)
    }
    /// `BlockTintSource.color(state)`: block-model colour without a level.
    /// `grass` is `GrassColor.getDefaultColor()` from the active pack's colormap.
    /// Untinted faces, blank sources and invalid tint indices return `None`.
    pub fn default_tint(&self, state: BlockStateId, index: i32, grass: u32) -> Option<u32> {
        let info = self.info.get(state.0 as usize)?;
        if index < 0 || index >= i32::from(info.tint_count) {
            return None;
        }
        let Tint::Mod(slot) = info.tints[0] else {
            return default_color(info.tints[index as usize], grass);
        };
        match &self.mod_tints.layers[slot as usize][index as usize] {
            ModLayer::Tint(tint) => default_color(*tint, grass),
            ModLayer::Split { hand, .. } => Some(*hand),
            ModLayer::WaterParticles => None,
            ModLayer::Source(source) => Some(
                source.color(
                    &self.mod_tints.values().states[state.0 as usize],
                    self.mod_tints.values().metadata.as_ref(),
                ) & 0xFF_FFFF,
            ),
        }
    }
    /// What tint source `index` (a face's `tintindex`) of `state` colours a face with in the
    /// world, for drawing the block elsewhere ([`crate::block_sprites`]): `None` for an untinted
    /// face. Grass blocks, tall grass and sugar cane are `Grass`; redstone and stems are their
    /// colour at the state's power and age. A mod's own source has no position here: its
    /// `color(state)`.
    pub fn tint_source(&self, state: BlockStateId, index: i32) -> Option<TintSource> {
        let info = self.info.get(state.0 as usize)?;
        if index < 0 || index >= i32::from(info.tint_count) {
            return None;
        }
        let Tint::Mod(slot) = info.tints[0] else {
            return source_of(info.tints[index as usize]);
        };
        match &self.mod_tints.layers[slot as usize][index as usize] {
            ModLayer::Tint(tint) => source_of(*tint),
            ModLayer::Split { world, .. } => Some(TintSource::Fixed(*world)),
            ModLayer::WaterParticles => None,
            ModLayer::Source(source) => Some(TintSource::Fixed(
                source.color(
                    &self.mod_tints.values().states[state.0 as usize],
                    self.mod_tints.values().metadata.as_ref(),
                ) & 0xFF_FFFF,
            )),
        }
    }
    /// `TerrainParticle`'s colour: tint source 0's `colorAsTerrainParticle`,
    /// which is the in-world (biome-blended) colour except on grass blocks,
    /// whose dirt crumbs stay untinted. `None` when the state has no source.
    /// `region[dz][dx]` are the chunks around `pos`'s chunk (centre 1,1); `nether_shading` is
    /// the level's `CardinalLighting.NETHER`, for a mod's source that reads it.
    pub fn terrain_particle_tint(
        &self,
        state: BlockStateId,
        pos: [i32; 3],
        region: &[[Option<&Chunk>; 3]; 3],
        biomes: &Biomes,
        zoom: BiomeZoom,
        blend_radius: i32,
        nether_shading: bool,
    ) -> Option<u32> {
        let info = self.info.get(state.0 as usize)?;
        let [x, y, z] = pos;
        let origin = [x >> 4, z >> 4, y & !15];
        let mut tints =
            Tints::new(region, biomes, zoom, blend_radius, origin, &[]).with_colormaps(self);
        let local = [x & 15, y & 15, z & 15];
        let tinted = (state.0, info);
        self.tint_at(tinted, 0, &mut tints, local, nether_shading, true)
    }
    /// The water colour at `pos` as the fluid mesher tints water there: the packs' water
    /// colormap, else the biome's water colour blended over `blend_radius`. Water has no
    /// model tint (`block_tints` answers none for it); its faces take this.
    pub fn water_tint(
        &self,
        pos: [i32; 3],
        region: &[[Option<&Chunk>; 3]; 3],
        biomes: &Biomes,
        zoom: BiomeZoom,
        blend_radius: i32,
    ) -> u32 {
        let [x, y, z] = pos;
        let origin = [x >> 4, z >> 4, y & !15];
        let mut tints =
            Tints::new(region, biomes, zoom, blend_radius, origin, &[]).with_colormaps(self);
        tints.water(x & 15, y & 15, z & 15)
    }
    /// `BlockColors` for each of the state's tint indices at `pos`, as the
    /// chunk mesher tints them (grass blocks included): `None` for an
    /// untinted (-1) layer. For block models drawn outside the chunk mesh; `nether_shading` as
    /// for [`MeshTables::terrain_particle_tint`].
    pub fn block_tints(
        &self,
        state: BlockStateId,
        pos: [i32; 3],
        region: &[[Option<&Chunk>; 3]; 3],
        biomes: &Biomes,
        zoom: BiomeZoom,
        blend_radius: i32,
        nether_shading: bool,
    ) -> impl Fn(i32) -> Option<u32> + use<> {
        let colors: Vec<Option<u32>> =
            self.info
                .get(state.0 as usize)
                .map_or_else(Vec::new, |info| {
                    let [x, y, z] = pos;
                    let origin = [x >> 4, z >> 4, y & !15];
                    let mut tints = Tints::new(region, biomes, zoom, blend_radius, origin, &[])
                        .with_colormaps(self);
                    let local = [x & 15, y & 15, z & 15];
                    (0..i32::from(info.tint_count))
                        .map(|i| {
                            self.tint_at(
                                (state.0, info),
                                i,
                                &mut tints,
                                local,
                                nether_shading,
                                false,
                            )
                        })
                        .collect()
                });
        move |index| {
            usize::try_from(index)
                .ok()
                .and_then(|i| colors.get(i).copied().flatten())
        }
    }
    /// Tint source `index` of a state (its id and info) at section-local `pos` of `tints`'
    /// section: its `colorInWorld`, or with `particle` its `colorAsTerrainParticle`; `None` for
    /// an untinted (-1) layer. `nether` is the level's `CardinalLighting.NETHER`.
    fn tint_at(
        &self,
        (id, info): (u32, &Info),
        index: i32,
        tints: &mut Tints,
        pos @ [x, y, z]: [i32; 3],
        nether: bool,
        particle: bool,
    ) -> Option<u32> {
        if index < 0 || index >= i32::from(info.tint_count) {
            return None;
        }
        if let Some(colormap) = info.colormap
            && let Some(colour) = tints.colormap(colormap, x, y, z)
        {
            return Some(colour);
        }
        let Tint::Mod(slot) = info.tints[0] else {
            let tint = info.tints[(index as usize).min(1)];
            if particle && tint == Tint::GrassBlock {
                return None;
            }
            return world_tint(tint, tints, pos);
        };
        match &self.mod_tints.layers[slot as usize][index as usize] {
            ModLayer::Tint(Tint::GrassBlock) if particle => None,
            ModLayer::Tint(tint) => world_tint(*tint, tints, pos),
            ModLayer::Split { world, .. } => Some(*world),
            ModLayer::WaterParticles if particle => Some(tints.get(Resolver::Water, x, y, z)),
            ModLayer::WaterParticles => None,
            ModLayer::Source(source) => Some(mod_tint::ask(
                self,
                &**source,
                (id, index),
                tints,
                pos,
                nether,
                particle,
            )),
        }
    }
    /// `ModelBlockRenderer.tesselateFlat`'s light coords (`LightCoordsUtil`
    /// packing, the quad's own emission included) for `quad` of `state`
    /// drawn as the only block at `pos`, as `MovingBlockRenderState` gives
    /// it: `light` is the world's stored light (sky << 4 | block) at a
    /// position. For block models drawn outside the chunk mesh.
    pub fn flat_light<M>(
        &self,
        state: BlockStateId,
        pos: [i32; 3],
        quad: &horizon_assets::bake::ModelQuad<M>,
        light: impl Fn([i32; 3]) -> u8,
    ) -> u32 {
        let own = self.info.get(state.0 as usize);
        let full = own.is_some_and(|i| i.full);
        let at = lighting::flat_position(pos, &quad.positions, quad.facing, quad.cull, full);
        let packed = light(at);
        let coords = match own {
            Some(own) => lighting::packed_coords(own, packed),
            None => u32::from(packed & 15) << 4 | u32::from(packed >> 4) << 20,
        };
        lighting::with_min(coords, quad.light)
    }
    /// `BlockState.getOffset` for blocks with a random model offset.
    pub fn offset(&self, state: BlockStateId, x: i32, z: i32) -> Option<[f64; 3]> {
        offset(self.info.get(state.0 as usize)?, x, z)
    }
}

impl MeshTables {
    /// `SectionMesh::visibility` alone: it depends on the section's own blocks only,
    /// so it needs no neighbours and no geometry.
    pub fn section_visibility(
        &self,
        section: &crate::chunk::Section,
        hidden_states: &[bool],
    ) -> u64 {
        let opaque = |id: u32| {
            self.solid[id as usize] && !hidden_states.get(id as usize).is_some_and(|&h| h)
        };
        if section.blocks.bits() == 0 {
            return if opaque(section.blocks.get(0)) {
                0
            } else {
                ALL_VISIBLE
            };
        }
        // A palette all of one kind answers without the blocks: most hidden sections underground.
        let listed = !section.blocks.is_global();
        if listed && !section.blocks.maybe_has(opaque) {
            return ALL_VISIBLE;
        }
        if listed && !section.blocks.maybe_has(|id| !opaque(id)) {
            return 0;
        }
        let mut blocks = [0; 4096];
        section.unpack(&mut blocks);
        let mut open = [0; 256];
        for (row, cells) in open.iter_mut().zip(blocks.as_chunks::<16>().0) {
            for (x, &id) in cells.iter().enumerate() {
                *row |= u16::from(!opaque(id)) << x;
            }
        }
        visibility_rows(&open)
    }
    /// Whether a section's mesh may wait: not one with block entities, which
    /// some draw from outside their section (beacon beams), nor with mods'
    /// section geometry.
    pub(crate) fn may_defer(&self, section: &crate::chunk::Section) -> bool {
        !self.has_section_geometry()
            && !section.blocks.is_global()
            && !section.blocks.maybe_has(|id| {
                self.info
                    .get(id as usize)
                    .is_some_and(|info| info.block_entity)
            })
    }
}
