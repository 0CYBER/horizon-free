//! One section meshed on a pool worker: the `Job::Mesh` of the player's level and a viewed
//! level's mesh job (`viewed_meshing`) run the same mesher with the same settings.
use super::{MeshSettings, Streaming, WorkerContext};
use crate::mesher::{
    MeshScratch, MeshTables, Mesher, ModelData, Region, SectionMesh, borrow, packed,
};
use horizon_world::block_render::FaceVisibility;
use std::sync::Arc;

/// What a worker keeps between its mesh jobs: the face visibility table and its occlusion cache
/// (like vanilla's per-thread cache: cloning it per job copied every state and face shape), for
/// the tables it was made from.
pub(super) type Faces = Option<(Arc<MeshTables>, FaceVisibility)>;

/// Section `sy` of `region`'s centre column, into `recycled`'s buffers.
pub(super) fn mesh_section(
    context: &WorkerContext,
    settings: &MeshSettings,
    faces: &mut Faces,
    scratch: &mut MeshScratch,
    region: &Region,
    model_data: &ModelData,
    sy: i32,
    recycled: SectionMesh,
) -> SectionMesh {
    let section = region[1][1]
        .as_deref()
        .map(|chunk| &chunk.sections[sy as usize]);
    if let Some(section) = section.filter(|s| settings.defer && context.tables.may_defer(s)) {
        let mut mesh = recycled;
        mesh.clear();
        mesh.visibility = context
            .tables
            .section_visibility(section, &context.hidden_states);
        mesh.deferred = true;
        return mesh;
    }
    let visibility = match faces.take() {
        Some((tables, visibility)) if Arc::ptr_eq(&tables, &context.tables) => visibility,
        _ => context.tables.visibility.clone(),
    };
    let flat = settings.flat_light && settings.merge_distant;
    let simple = settings.distant && settings.merge_distant;
    let mut mesher = Mesher {
        nether_shading: settings.nether,
        shader_pack_lighting: settings.shader_pack_lighting,
        separate_ao: settings.separate_ao,
        shader_pack: settings.shader_pack,
        looks: settings.looks || settings.ray_looks,
        zoom: settings.zoom,
        blend_radius: settings.blend_radius,
        smooth_lighting: settings.smooth_lighting && !flat,
        cutout_leaves: settings.cutout_leaves && !settings.distant,
        opaque_ice: settings.opaque_ice,
        translucent_layers: &settings.translucent_layers,
        leaf_culling: settings.leaf_culling,
        hidden_states: &context.hidden_states,
        part_tables: &context.part_tables,
        model_data,
        assets: &context.assets,
        render: &context.render,
        tables: &context.tables,
        biomes: &context.biomes,
        visibility,
    };
    scratch.better_grass_mode = settings.better_grass_mode;
    scratch.drop_small_plants = settings.distant;
    scratch.one_variant = simple;
    // Solid leaves beside another column's cutout ones must keep the faces toward them.
    scratch.seal_leaf_borders = settings.distant && settings.cutout_leaves;
    let mut mesh = mesher.mesh_reusing(&borrow(region), sy, recycled, scratch);
    if settings.shader_pack {
        mesh.apply_block_layers(&settings.block_layers, &context.tables);
    }
    mesh.merge = simple || flat;
    mesh.sort_solid_for_frame(settings.looks);
    *faces = Some((context.tables.clone(), mesher.visibility));
    mesh
}

impl Streaming {
    /// The settings the player's sections mesh with now.
    pub(super) fn mesh_settings(&self) -> MeshSettings {
        MeshSettings {
            nether: self.nether_shading,
            shader_pack_lighting: self.shader_pack_lighting,
            separate_ao: self.separate_ao,
            shader_pack: self.shader_pack,
            looks: self.looks,
            ray_looks: self.ray_looks,
            zoom: self.biome_zoom,
            blend_radius: self.biome_blend,
            smooth_lighting: self.smooth_lighting,
            cutout_leaves: self.cutout_leaves,
            better_grass_mode: self.better_grass_mode,
            opaque_ice: self.opaque_ice,
            translucent_layers: self.translucent_layers.clone(),
            block_layers: self.block_layers.clone(),
            leaf_culling: self.leaf_culling,
            defer: false,
            distant: false,
            // A shader pack's decoder, the ray scene's vertices and per-quad looks do not take
            // merged quads.
            merge_distant: !self.shader_pack
                && !self.looks
                && !self.ray_looks
                && packed::packing()
                && packed::greedy_decodable(),
            flat_light: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        assets::Assets,
        biome::Biomes,
        blocks::BlockFacts,
        chunk::{Chunk, MIN_Y},
        graphics::LeafCullingMode,
        light::LightTables,
        mesher::{MeshTables, OPAQUE_LAYER},
        models,
    };
    use horizon_assets::resource_source::ResourceRoot;
    use horizon_core::biome::BiomeZoom;

    const BASE: i32 = MIN_Y + 4;

    fn context() -> WorkerContext {
        let root = std::env::var_os("HORIZON_MESH_TEST_RESOURCES")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/horizon-client/26.4.1")
            });
        let assets = Arc::new(Assets::load(&root).unwrap());
        let resources = ResourceRoot::directory(root.clone());
        let render = Arc::new(assets.reload(&resources).unwrap());
        let facts = BlockFacts::load(&root, &assets.registry).unwrap();
        let visibility = models::load_visibility(&root, &assets.registry).unwrap();
        let tables = MeshTables::new(&assets, &render, &facts, visibility, None).unwrap();
        WorkerContext {
            light: Arc::new(LightTables::load(&root, &assets.registry, &facts).unwrap()),
            tables: Arc::new(tables),
            biomes: Arc::new(Biomes::load(&resources).unwrap()),
            assets,
            render,
            hidden_states: Arc::from([]),
            part_tables: Default::default(),
        }
    }

    fn settings(cutout_leaves: bool, distant: bool) -> MeshSettings {
        MeshSettings {
            nether: false,
            shader_pack_lighting: false,
            separate_ao: false,
            shader_pack: false,
            looks: false,
            ray_looks: false,
            zoom: BiomeZoom::new(0),
            blend_radius: 2,
            smooth_lighting: true,
            cutout_leaves,
            better_grass_mode: Default::default(),
            opaque_ice: false,
            translucent_layers: Arc::from([]),
            block_layers: Arc::default(),
            leaf_culling: LeafCullingMode::Off,
            defer: false,
            distant,
            merge_distant: false,
            flat_light: false,
        }
    }

    /// Section 0 of `column`, with `east` as its neighbour toward +x.
    fn mesh(
        context: &WorkerContext,
        settings: &MeshSettings,
        column: &Chunk,
        east: &Chunk,
    ) -> SectionMesh {
        let empty = Arc::new(Chunk::empty(0, 0));
        let mut region: Region = std::array::from_fn(|_| std::array::from_fn(|_| None));
        region
            .iter_mut()
            .flatten()
            .for_each(|c| *c = Some(empty.clone()));
        region[1][1] = Some(Arc::new(column.clone()));
        region[1][2] = Some(Arc::new(east.clone()));
        mesh_section(
            context,
            settings,
            &mut None,
            &mut MeshScratch::default(),
            &region,
            &[],
            0,
            SectionMesh::default(),
        )
    }

    /// The mesh of [`mesh`]: (leaf quads drawn opaque, leaf quads drawn cutout, all quads).
    fn quads(
        context: &WorkerContext,
        column: &Chunk,
        east: &Chunk,
        cutout_leaves: bool,
        distant: bool,
    ) -> (usize, usize, usize) {
        let mesh = mesh(context, &settings(cutout_leaves, distant), column, east);
        assert!(mesh.packed.is_empty() && mesh.translucent.is_empty());
        let layer = |name: &str| context.render.sprite_layers[name] as u16;
        let leaves = layer("minecraft:block/oak_leaves");
        let mut counts = (0, 0, mesh.solid.len() / 4);
        for quad in mesh.solid.as_chunks::<4>().0 {
            if quad[0].layer & !OPAQUE_LAYER == leaves {
                if quad[0].layer & OPAQUE_LAYER != 0 {
                    counts.0 += 1;
                } else {
                    counts.1 += 1;
                }
            }
        }
        counts
    }

    fn set(context: &WorkerContext, chunk: &mut Chunk, x: i32, z: i32, name: &str) {
        let state = context.assets.registry.default_state(name).unwrap().0;
        chunk.set(x, BASE, z, state);
    }

    #[test]
    #[ignore = "daily"]
    fn a_distant_section_drops_small_plants_and_draws_leaves_solid() {
        let context = context();
        let mut column = Chunk::empty(0, 0);
        set(&context, &mut column, 8, 8, "minecraft:oak_leaves");
        set(&context, &mut column, 9, 8, "minecraft:oak_leaves");
        // A torch gives light, so it stays.
        set(&context, &mut column, 2, 2, "minecraft:torch");
        let empty = Chunk::empty(1, 0);
        let bare = quads(&context, &column, &empty, true, false).2;
        set(&context, &mut column, 4, 4, "minecraft:short_grass");
        set(&context, &mut column, 6, 6, "minecraft:poppy");

        let full = quads(&context, &column, &empty, true, false);
        assert_eq!((full.0, full.1), (0, 12));
        assert!(full.2 > bare);
        // The two shared faces go with the cutouts, and so do both plants.
        let distant = quads(&context, &column, &empty, true, true);
        assert_eq!(distant, (10, 0, bare - 2));
    }

    #[test]
    #[ignore = "daily"]
    fn distant_leaves_keep_their_faces_toward_another_columns_leaves() {
        let context = context();
        let (mut column, mut east) = (Chunk::empty(0, 0), Chunk::empty(1, 0));
        set(&context, &mut column, 15, 8, "minecraft:oak_leaves");
        set(&context, &mut east, 0, 8, "minecraft:oak_leaves");
        // The neighbour may draw cutout leaves, which show this face through their holes.
        assert_eq!(quads(&context, &column, &east, true, true).0, 6);
        // With Cutout Leaves off both sides are solid, and neither draws it.
        assert_eq!(quads(&context, &column, &east, false, true).0, 5);
    }

    #[test]
    #[ignore = "daily"]
    fn a_distant_floor_merges_into_one_face_a_side() {
        let context = context();
        let mut column = Chunk::empty(0, 0);
        for x in 4..8 {
            for z in 4..8 {
                set(&context, &mut column, x, z, "minecraft:stone");
            }
        }
        let empty = Chunk::empty(1, 0);
        let settings = MeshSettings {
            merge_distant: true,
            ..settings(true, true)
        };
        let mut mesh = mesh(&context, &settings, &column, &empty);
        // Stone turns and mirrors at random, which would keep the faces apart.
        mesh.greedy_merge_solid();
        assert_eq!(mesh.solid.len() / 4, 6);
    }

    /// Simplify Chunks Past leaves a section's shading as it is (a block on a floor shades the
    /// corners around it); only Simplify Lighting Past takes it away.
    #[test]
    #[ignore = "daily"]
    fn a_distant_section_keeps_smooth_lighting() {
        let context = context();
        let mut column = Chunk::empty(0, 0);
        for x in 4..8 {
            for z in 4..8 {
                set(&context, &mut column, x, z, "minecraft:stone");
            }
        }
        let stone = context.assets.registry.default_state("minecraft:stone");
        column.set(5, BASE + 1, 5, stone.unwrap().0);
        let empty = Chunk::empty(1, 0);
        let shades = |distant, flat_light| {
            let settings = MeshSettings {
                merge_distant: true,
                flat_light,
                ..settings(true, distant)
            };
            let mesh = mesh(&context, &settings, &column, &empty);
            (mesh.solid.iter())
                .map(|v| v.color)
                .collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(shades(true, false), shades(false, false));
        assert_ne!(shades(false, true), shades(false, false));
    }

    /// A floor of dark stone under the open sky, and what is meshed when a client mod has the
    /// block at (8, 8) of it drawn as `floor` and the air above it as `above`: the quads and the
    /// sky light of the darkest corner at or above the floor block.
    fn ghosted(context: &WorkerContext, floor: Option<&str>, above: Option<&str>) -> (usize, u16) {
        let state = |name: &str| context.assets.registry.default_state(name).unwrap();
        let mut world = crate::world::World::new(state("minecraft:air"), 0);
        for z in -1..=1 {
            for x in -1..=1 {
                let mut chunk = Chunk::empty(x, z);
                let mut light = Box::new([0xF0; 4096]);
                for i in 0..5 * 256 {
                    chunk.set(
                        i & 15,
                        MIN_Y + (i >> 8),
                        i >> 4 & 15,
                        state("minecraft:stone").0,
                    );
                    light[i as usize] = 0;
                }
                Arc::make_mut(&mut chunk.sections[0]).light = crate::chunk::Light::packed(light);
                chunk.lit = true;
                world.chunks.insert((x, z), Arc::new(chunk));
            }
        }
        for (y, name) in [(BASE, floor), (BASE + 1, above)] {
            if let Some(name) = name {
                let dampening = |state| context.light.dampening(state);
                assert!(world.set_ghost([8, y, 8], state(name), |s| dampening(s.0)));
            }
        }
        let mesh = mesh_section(
            context,
            &settings(true, false),
            &mut None,
            &mut MeshScratch::default(),
            Streaming::region(&world, 0, 0).unwrap().drawn(),
            &[],
            0,
            SectionMesh::default(),
        );
        let quads = (mesh.solid.len() + mesh.translucent.len()) / 4;
        // Not the floor's underside, dark at the bottom of the world.
        let sky = (mesh.solid.iter())
            .filter(|v| v.pos[1] >= 4.0)
            .map(|v| v.light & 0xFF)
            .min();
        (quads, sky.unwrap())
    }

    /// An air ghost takes its block's top face away and shows the five faces around the hole, lit
    /// from above; ghosts of glass and stone in the air are drawn, lit by the air around them.
    #[test]
    #[ignore = "daily"]
    fn ghost_blocks_are_meshed_with_light_in_the_holes_they_open() {
        let context = context();
        let (floor, bright) = ghosted(&context, None, None);
        // The top, and the floor's underside at the bottom of the world.
        assert_eq!(floor, 512);
        let (hole, darkest) = ghosted(&context, Some("minecraft:air"), None);
        assert_eq!(hole, 512 - 1 + 5);
        assert!(darkest > 0, "no face around the hole is black");
        assert!(bright >= darkest);
        let (glass, _) = ghosted(&context, None, Some("minecraft:glass"));
        assert!(glass > 512, "the glass is drawn: {glass}");
        // Stone drawn over the floor hides the face under it and shows its other five.
        let (stone, lit) = ghosted(&context, None, Some("minecraft:stone"));
        assert_eq!(stone, 512 - 1 + 5);
        assert!(lit > 0, "a ghost in the air is lit by the air around it");
    }
}
