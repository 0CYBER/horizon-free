//! The F3 overlay's text entries (26.3 `DebugEntry*`): what each enabled
//! entry of `debug-profile.json` reports to the `DebugScreenDisplayer`, in
//! `DebugScreenEntryList.rebuildCurrentList`'s order (by identifier). The
//! entries that read the server's level ask the integrated server for their
//! lines (`ServerDebug`); on another server they show what vanilla shows
//! there, nothing or `??`.
use super::{Dim, Game};
use crate::game::dragon::CRYSTAL_IDS;
use horizon_client::{
    debug_entries::{self, ENTRIES},
    debug_layout::{Displayer, Fact, Group},
    debug_overlay as overlay, debug_widgets,
};
use horizon_core::java_number;
use horizon_world::{
    heightmap::{HeightmapState, HeightmapType},
    worldgen::terrain::TerrainBlockStates,
};
use std::collections::HashSet;

/// `DebugEntryLookingAt.RANGE`.
const LOOKING_AT_RANGE: f64 = 20.0;

/// The entries whose lines come from the server thread.
const SERVER_ENTRIES: [&str; 6] = [
    "chunk_generation_stats",
    "chunk_load_status",
    "chunk_source_stats",
    "entity_spawn_counts",
    "heightmap",
    "local_difficulty",
];

/// The heightmaps the server thread reports, in `ServerDebug::heights`' order.
const SERVER_HEIGHTMAPS: [HeightmapType; 4] = [
    HeightmapType::WorldSurface,
    HeightmapType::OceanFloor,
    HeightmapType::MotionBlocking,
    HeightmapType::MotionBlockingNoLeaves,
];

/// What the server thread reports for the window's player
/// (`DebugScreenOverlay.getServerChunk` and its `ServerLevel`).
#[derive(Clone, Debug, Default)]
pub(super) struct ServerDebug {
    /// The request this response answers (its dimension and feet).
    pub at: Option<(Dim, [i32; 3])>,
    /// The server chunk's heightmaps at the feet (`keepAfterWorldgen`).
    pub heights: Option<[i32; 4]>,
    /// `DifficultyInstance.getEffectiveDifficulty` at the feet.
    pub difficulty: Option<f32>,
    pub spawn_counts: Option<(i32, [i32; 8])>,
    /// Loaded chunks and `PersistentEntitySectionManager.gatherStats`.
    pub chunks: Option<(usize, String)>,
    /// `ChunkAccess.isOldNoiseGeneration` of the server chunk at the feet:
    /// it was loaded with `blending_data`.
    pub old_noise: bool,
    /// `ChunkLoadStatusView` of `LOAD_MAP_RADIUS` around the feet, when asked for.
    pub load_map: Vec<Option<horizon_client::level_loading::Status>>,
}

/// `16 + ChunkLevel.RADIUS_AROUND_FULL_CHUNK`, the radius of the chunk load map.
const LOAD_MAP_RADIUS: i32 = 27;

impl Game<'_> {
    /// Every enabled entry's lines, by identifier.
    pub(super) fn debug_entry_lines(&self, d: &mut Displayer, framebuffer: [i32; 2]) {
        let reduced = self.reduced_debug_info();
        let mut paths: Vec<&str> = ENTRIES
            .iter()
            .map(|e| e.path)
            .filter(|path| self.debug_entries.enabled(path, self.debug, reduced))
            .collect();
        paths.sort_unstable();
        let server = self.server_debug(
            paths.iter().any(|p| SERVER_ENTRIES.contains(p)),
            paths.contains(&"chunk_load_status"),
        );
        for path in paths {
            match path {
                "biome" => self.debug_biome_line(d),
                "chunk_render_stats" => self.debug_chunk_render_line(d),
                "chunk_source_stats" => self.debug_chunk_source_lines(d, server.as_ref()),
                "chunk_load_status" => {
                    if let Some(server) = &server
                        && !server.load_map.is_empty()
                    {
                        let map = debug_widgets::load_map(LOAD_MAP_RADIUS, &server.load_map);
                        d.widget(Group::ChunkGeneration, map);
                    }
                }
                "chunk_section_status" => self.debug_section_map(d),
                "lightmap_texture" => {
                    if let Some(r) = &self.renderer {
                        d.widget(Group::Light, debug_widgets::lightmap(&r.lightmap_pixels));
                    }
                }
                "day_count" => {
                    if self.player.is_some() {
                        let day = self.world.day_time.div_euclid(24000);
                        d.fact(Group::Misc, "Day", Fact::default().value(day));
                    }
                }
                "entity_render_stats" => self.debug_entity_render_line(d),
                "entity_spawn_counts" => {
                    if let Some((chunks, counts)) = server.as_ref().and_then(|s| s.spawn_counts) {
                        overlay::spawn_counts(d, chunks, &counts);
                    }
                }
                "fps" => self.debug_fps_line(d),
                "game_version" => d.priority(format!(
                    "Minecraft {v} ({v}/horizon)",
                    v = horizon_client::save::VERSION_NAME
                )),
                "gpu_utilization" => overlay::gpu_utilization(d, self.gpu_utilization.percent()),
                "heightmap" => self.debug_heightmap_lines(d, server.as_ref()),
                "light_levels" => {
                    if let Some(feet) = self.debug_feet() {
                        let light = self.world.light(feet[0], feet[1], feet[2]);
                        overlay::light(d, light >> 4, light & 15);
                    }
                }
                "local_difficulty" => {
                    if let Some(difficulty) = server.as_ref().and_then(|s| s.difficulty) {
                        overlay::local_difficulty(d, difficulty);
                    }
                }
                "looking_at_block_state" | "looking_at_block_tags" => {
                    self.debug_looking_at_block(d, path == "looking_at_block_state");
                }
                "looking_at_entity" | "looking_at_entity_tags" => {
                    if let Some((kind, at)) = self.debug_crosshair_entity() {
                        if path == "looking_at_entity" {
                            let [x, y, z] = at.map(|v| java_number::format_fixed(v, 2));
                            let at = Fact::default()
                                .value(x)
                                .text(", ")
                                .value(y)
                                .text(", ")
                                .value(z);
                            d.fact(Group::LookingAtEntity, "Coordinates", at);
                            d.fact(Group::LookingAtEntity, "Type", Fact::default().value(&kind));
                        } else {
                            d.lines(
                                Group::LookingAtEntity,
                                overlay::tag_lines(&self.res.mob_data().entity_tags, &kind),
                            );
                        }
                    }
                }
                "looking_at_fluid_state" | "looking_at_fluid_tags" => {
                    self.debug_looking_at_fluid(d, path == "looking_at_fluid_state");
                }
                "memory" => self.memory_meter.borrow_mut().report(d),
                "particle_render_stats" => d.fact(
                    Group::PerformanceImpactors,
                    "Particles",
                    Fact::default().value(self.particles.len()),
                ),
                "player_position" => {
                    if let Some((position, yaw, pitch)) = self.debug_camera_entity() {
                        overlay::position(
                            d,
                            position,
                            yaw,
                            pitch,
                            self.dim.id(),
                            self.streaming.forced.len(),
                        );
                    }
                }
                "player_section_position" => {
                    if let Some(feet) = self.debug_feet() {
                        overlay::section_position(d, feet);
                    }
                }
                "player_speed" => {
                    if self.player.is_some() {
                        let speed = match self.spectated_camera_snapshot() {
                            Some(e) => {
                                let moved = |i: usize| (e.position[i] - e.previous[i]).powi(2);
                                (moved(0) + moved(1) + moved(2)).sqrt()
                            }
                            None => self.known_player_movement().length(),
                        };
                        let fact = Fact::default()
                            .value(java_number::format_fixed(speed, 3))
                            .text(" blocks/tick");
                        d.fact(Group::Position, "Speed", fact);
                    }
                }
                "post_effects" => {
                    let effects = self.requested_post_effects();
                    if !effects.is_empty() {
                        let fact = Fact::default().value(effects.join(", "));
                        d.fact(Group::Misc, "Post Effects", fact);
                    }
                }
                "simple_performance_impactors" => self.debug_performance_lines(d),
                "sound_cache" => {
                    let (buffers, bytes) = self.audio.cache_stats();
                    overlay::sound_cache(d, buffers, bytes);
                }
                "sound_mood" => {
                    if self.player.is_some() {
                        overlay::sounds(
                            d,
                            self.audio.engine.used_channels(),
                            [
                                horizon_client::sound_engine::STATIC_CHANNELS,
                                horizon_client::sound_engine::STREAMING_CHANNELS,
                            ],
                            self.ambience.moodiness,
                        );
                    }
                }
                "system_specs" => {
                    self.debug_system_lines(d, framebuffer);
                    // Horizon's own: the shader pack's GPU time per pass (an
                    // empty group would move others).
                    let pass_lines = self.renderer.as_ref().map_or_else(Vec::new, |r| {
                        overlay::shader_pass_lines(&r.shader_pass_times())
                    });
                    if self.debug {
                        d.lines(Group::ShaderPasses, pass_lines);
                    }
                    // Horizon's own passes, in a group of their own.
                    let own_lines = self.renderer.as_ref().map_or_else(Vec::new, |r| {
                        overlay::labelled_pass_lines("Horizon GPU", &r.own_pass_times())
                    });
                    if self.debug {
                        d.lines(Group::HorizonPasses, own_lines);
                    }
                    let detail_lines = self.renderer.as_ref().map_or_else(Vec::new, |r| {
                        let support = r.pass_detail_support().filter(|_| r.pass_detail());
                        support.map_or_else(Vec::new, |support| {
                            overlay::pass_detail_lines(
                                &r.own_pass_parts(),
                                &r.own_pass_counters(),
                                support,
                            )
                        })
                    });
                    if self.debug {
                        d.lines(Group::PassDetail, detail_lines);
                    }
                }
                "tps" => self.debug_tps_line(d),
                // DebugEntryChunkGeneration, where the world is generated
                // here: the window's server thread publishes its generators.
                "chunk_generation_stats" => {
                    if let Some(feet) = self.debug_feet() {
                        let old_noise = server.as_ref().is_some_and(|s| s.old_noise);
                        let terrain = self
                            .integrated
                            .as_ref()
                            .and_then(|server| server.terrain(self.dim.id()));
                        // `DebugEntryChunkGeneration.display`: the feet block
                        // decides whether the line is sampled again; otherwise
                        // the last result is drawn.
                        let dim = self.dim.id();
                        let mut cache = self.debug_density.borrow_mut();
                        // `update`: the generator's debug functions, then the
                        // biome source's climate bands (multi-noise only).
                        let facts = cache.facts(
                            dim,
                            feet,
                            terrain.map(|t| {
                                move || {
                                    let mut facts = t.density_debug_facts(feet);
                                    facts.extend(t.climate_debug_facts(feet));
                                    facts
                                }
                            }),
                        );
                        // Then `Blending: Old` when the server chunk is
                        // `isOldNoiseGeneration`; with no generator, nothing.
                        if let Some(facts) = facts {
                            for (name, value) in facts {
                                d.fact(
                                    Group::ChunkGeneration,
                                    name.as_str(),
                                    Fact::default().value(value),
                                );
                            }
                            if old_noise {
                                d.fact(
                                    Group::ChunkGeneration,
                                    "Blending",
                                    Fact::default().value("Old"),
                                );
                            }
                        }
                    }
                }
                // detailed_memory: the JVM's memory pools, which Horizon
                // has none of. The rest are renderers (debug_renderers.rs).
                _ => {}
            }
        }
        // A native mod's entries come after vanilla's, in registration order.
        for (group, lines) in debug_entries::mod_lines(
            debug_entries::registered(),
            |id| self.debug_entries.enabled(id, self.debug, reduced),
            |id, lines| self.native_debug_entry_lines(id, lines),
        ) {
            d.lines(debug_entries::screen_group(group), lines);
        }
    }

    /// `Minecraft.getCameraEntity`: where the spectated entity, or else the player, stands and
    /// looks (`getYRot`, `getXRot`).
    fn debug_camera_entity(&self) -> Option<([f64; 3], f32, f32)> {
        let p = self.player.as_ref()?;
        Some(match self.spectated_camera_snapshot() {
            // A mob's view turns with its head; `getYRot` is the way it faces.
            Some(e) => (
                e.position,
                self.camera_mob().map_or(e.y_rot, |m| m.yaw),
                e.x_rot,
            ),
            None => {
                let at = [p.position.x, p.position.y, p.position.z];
                (at, self.yaw, self.pitch)
            }
        })
    }

    /// The camera's feet (`Entity.blockPosition`).
    fn debug_feet(&self) -> Option<[i32; 3]> {
        Some(self.debug_camera_entity()?.0.map(|v| v.floor() as i32))
    }

    /// The integrated server's lines when an entry wants them; the request
    /// (the dimension and the feet) goes with it, for the next server tick.
    fn server_debug(&self, wanted: bool, load_map: bool) -> Option<ServerDebug> {
        let server = self.integrated.as_ref()?;
        let at = self
            .debug_feet()
            .filter(|_| wanted)
            .map(|feet| (self.dim, feet));
        server.request_debug(at, load_map);
        at.map(|_| server.debug())
    }

    /// `DebugEntryChunkSectionStatus`, around the camera the world was last drawn from.
    fn debug_section_map(&self, d: &mut Displayer) {
        let Some(renderer) = &self.renderer else {
            return;
        };
        let Some(sections) = renderer.section_columns() else {
            return;
        };
        let mut compiling: horizon_client::fast_hash::FxHashSet<(i32, i32)> = self
            .world
            .dirty_sections
            .columns()
            .map(|(column, _)| column)
            .collect();
        compiling.extend(self.streaming.meshing_columns());
        let (cx, cz) = sections.center;
        let map = debug_widgets::section_map(sections.radius, |dx, dz| {
            let key = (cx + dx, cz + dz);
            let in_view = sections.meshed.get(&key).copied();
            debug_widgets::SectionColumn {
                meshed: in_view.is_some(),
                compiling: compiling.contains(&key),
                loaded: self.world.chunks.contains_key(&key),
                lit: self.streaming.is_lit(key.0, key.1),
                in_view: in_view == Some(true),
            }
        });
        d.widget(Group::ChunkRendering, map);
    }

    /// `DebugEntryBiome`: the client level's biome at the feet, inside the
    /// build height.
    fn debug_biome_line(&self, d: &mut Displayer) {
        let Some([x, y, z]) = self.debug_feet() else {
            return;
        };
        if y < self.world.bottom_y() || y >= self.world.top_y() {
            return;
        }
        if let Some(chunk) = self.world.visible_chunk(x >> 4, z >> 4)
            && let Some(biome) = self.res.biomes().list.get(chunk.biome(x, y, z) as usize)
        {
            d.fact(Group::Position, "Biome", Fact::default().value(&biome.name));
        }
    }

    /// `LevelExtractor.sectionStatistics`: the sections drawn of the view
    /// area's (smart culling is always on), the render distance, and the
    /// meshes queued (Horizon has no buffer pool, so no buffer is ever free).
    fn debug_chunk_render_line(&self, d: &mut Displayer) {
        let Some(r) = self.renderer.as_ref() else {
            return;
        };
        let distance = self.settings.render_distance;
        let side = (distance * 2 + 1) as usize;
        let total = side * side * (self.world.layout().height() / 16) as usize;
        let mut fact = |name: &str, value: Fact| d.fact(Group::ChunkRendering, name, value);
        fact(
            "Chunk Sections",
            Fact::default()
                .value(r.drawn_sections)
                .text(" / ")
                .value(total),
        );
        fact("View Distance", Fact::default().value(distance));
        fact("Queued", Fact::default().value(self.streaming.pending()));
        fact("Avail Buffers", Fact::default().value(0));
    }

    /// `DebugEntryEntityRenderStats`: the mobs drawn last frame of the
    /// level's entities, and the server's simulation distance.
    fn debug_entity_render_line(&self, d: &mut Displayer) {
        if self.player.is_none() {
            return;
        }
        let simulation = self
            .remote
            .as_ref()
            .map_or(self.settings.simulation_distance, |r| r.simulation_distance);
        let entities = Fact::default()
            .value(self.rendered_mobs.get())
            .text(" / ")
            .value(self.debug_entity_count());
        d.fact(Group::Misc, "Entities", entities);
        d.fact(
            Group::Misc,
            "Simulation Distance",
            Fact::default().value(simulation),
        );
    }

    /// `Level.getEntityCount` over the entities Horizon keeps.
    fn debug_entity_count(&self) -> usize {
        self.mobs.iter().filter(|m| !m.removed).count()
            + self.dropped.len()
            + self.orbs.len()
            + self.paintings.len()
            + self.item_frames.len()
            + self.armor_stands.len()
            + self.boats.len()
            + self.carts.len()
            + self.crystals.len()
            + self.creatures.projectiles.len()
    }

    /// The sections holding a mob, an item or an orb
    /// (`EntitySectionStorage.count`).
    fn debug_entity_sections(&self) -> usize {
        let sections: HashSet<[i32; 3]> = self
            .mobs
            .iter()
            .filter(|m| !m.removed)
            .map(|m| [m.position.x, m.position.y, m.position.z])
            .chain(
                self.dropped
                    .iter()
                    .map(|i| [i.position.x, i.position.y, i.position.z]),
            )
            .chain(
                self.orbs
                    .iter()
                    .map(|o| [o.position.x, o.position.y, o.position.z]),
            )
            .map(|p| p.map(|v| (v.floor() as i32) >> 4))
            .collect();
        sections.len()
    }

    /// `DebugEntryChunkSourceStats`: the client's chunk storage and entities
    /// (with the sections holding them and the chunks that tick them), and
    /// the server level's when this game runs it.
    fn debug_chunk_source_lines(&self, d: &mut Displayer, server: Option<&ServerDebug>) {
        if self.player.is_none() {
            return;
        }
        let range = self
            .remote
            .as_ref()
            .map_or(self.settings.render_distance, |r| r.view_distance);
        let side = (2 * (range.max(2) + 3) + 1) as usize;
        let loaded = self.world.chunks.len();
        let chunks = Fact::default()
            .value(loaded)
            .text(" loaded (")
            .value(side * side)
            .text(" max)");
        d.fact(Group::PerformanceImpactors, "Client Chunks", chunks);
        let entities = Fact::default()
            .value(self.debug_entity_count())
            .text(" in ")
            .value(self.debug_entity_sections())
            .text(" sections (")
            .value(loaded)
            .text(" ticking chunks)");
        d.fact(Group::PerformanceImpactors, "Client Entities", entities);
        if let Some((chunks, stats)) = server.and_then(|s| s.chunks.as_ref()) {
            d.fact(
                Group::PerformanceImpactors,
                "Server Chunks",
                Fact::default().value(chunks).value(" loaded"),
            );
            d.fact(
                Group::PerformanceImpactors,
                "Server Entities",
                Fact::default().value(stats),
            );
        }
    }

    /// `DebugEntryHeightmap`: the client chunk's heightmaps at the feet,
    /// and the server chunk's.
    fn debug_heightmap_lines(&self, d: &mut Displayer, server: Option<&ServerDebug>) {
        let Some([x, _, z]) = self.debug_feet() else {
            return;
        };
        if !self.world.loaded(x, z) {
            return;
        }
        // The server computes four types; a `_WG` map holds what its final map does.
        let server_height = |heights: [i32; 4], kind: HeightmapType| {
            let kind = match kind {
                HeightmapType::WorldSurfaceWg => HeightmapType::WorldSurface,
                HeightmapType::OceanFloorWg => HeightmapType::OceanFloor,
                other => other,
            };
            let i = SERVER_HEIGHTMAPS
                .iter()
                .position(|k| *k == kind)
                .unwrap_or(0);
            heights[i] - 1
        };
        let heights = server.and_then(|s| s.heights);
        let server_height = heights.map(|h| move |kind| server_height(h, kind));
        overlay::heightmaps(
            d,
            |kind| self.column_height(kind, x, z) - 1,
            server_height.as_ref().map(|f| f as &dyn Fn(_) -> i32),
        );
    }

    /// `Heightmap.getFirstAvailable`: one above the highest block the
    /// heightmap counts. The chunk keeps WORLD_SURFACE; every other type is
    /// at or under it, scanned down from there.
    pub(super) fn column_height(&self, kind: HeightmapType, x: i32, z: i32) -> i32 {
        let properties = &self.pack.assets.properties;
        let surface = self
            .world
            .world_surface(x, z, |s| properties.heightmap_state(s).is_air());
        if kind == HeightmapType::WorldSurface {
            return surface;
        }
        (self.world.bottom_y()..surface)
            .rev()
            .find(|&y| kind.is_opaque(properties.heightmap_state(self.world.block(x, y, z))))
            .map_or(self.world.bottom_y(), |y| y + 1)
    }

    /// `Entity.pick(20, 0, false)` from the camera: the block outline hit.
    fn debug_block_hit(&self) -> Option<[i32; 3]> {
        let (origin, dir) = self.view_aim()?;
        Some(self.clip_ray(origin, dir, LOOKING_AT_RANGE)?.pos)
    }

    /// `DebugEntryLookingAt.BlockStateInfo` or `BlockTagInfo`.
    fn debug_looking_at_block(&self, d: &mut Displayer, state: bool) {
        let Some(pos) = self.debug_block_hit() else {
            return;
        };
        let id = self.world.block(pos[0], pos[1], pos[2]);
        let Some(s) = self.pack.assets.registry.state(id) else {
            return;
        };
        if state {
            overlay::state(
                d,
                Group::LookingAtBlock,
                pos,
                &s.name,
                s.properties.iter().map(|(k, v)| (k.as_str(), v.as_str())),
            );
        } else {
            let tags = overlay::tag_lines(&self.items().block_tags, &s.name);
            d.lines(Group::LookingAtBlock, tags);
        }
    }

    /// `Entity.pick(20, 0, true)` (`ClipContext.Fluid.ANY`): the first fluid
    /// along the view, under its surface, before the block outline hit.
    fn debug_fluid_hit(&self) -> Option<[i32; 3]> {
        let (origin, dir) = self.view_aim()?;
        let block = self.clip_ray(origin, dir, LOOKING_AT_RANGE);
        let reach = block.map_or(LOOKING_AT_RANGE, |h| {
            (0..3)
                .map(|i| (h.point[i] - origin[i]).powi(2))
                .sum::<f64>()
                .sqrt()
        });
        let mut t = 0.0;
        while t <= reach {
            let p: [f64; 3] = std::array::from_fn(|i| origin[i] + dir[i] * t);
            let b = p.map(|v| v.floor() as i32);
            if let Some((height, _)) = self.fluid_height_of(b[0], b[1], b[2], None)
                && p[1] - f64::from(b[1]) <= f64::from(height)
            {
                return Some(b);
            }
            t += 0.05;
        }
        block.map(|h| h.pos)
    }

    /// `FluidState`'s registered name and properties at `pos`: vanilla water
    /// and lava share one holder with `source` and `level`; modded fluids keep
    /// their kind name and `falling`.
    pub(super) fn fluid_state(&self, pos: [i32; 3]) -> (String, Vec<(&'static str, String)>) {
        use horizon_client::blocks::Fluid;
        let f = self
            .res
            .facts()
            .get(self.world.block(pos[0], pos[1], pos[2]));
        let kind = match f.fluid {
            Fluid::None => return ("minecraft:empty".into(), Vec::new()),
            Fluid::Water => "water",
            Fluid::Lava => "lava",
            Fluid::Modded => {
                let state = self.world.block(pos[0], pos[1], pos[2]);
                let name = self.res.behaviours().fluid(state).kind().name();
                return (
                    name.to_owned(),
                    vec![("falling", f.fluid_falling.to_string())],
                );
            }
        };
        vanilla_fluid_state(kind, f.fluid_level, f.fluid_falling)
    }

    /// `DebugEntryLookingAt.FluidStateInfo` or `FluidTagInfo`.
    fn debug_looking_at_fluid(&self, d: &mut Displayer, state: bool) {
        let Some(pos) = self.debug_fluid_hit() else {
            return;
        };
        let (name, properties) = self.fluid_state(pos);
        if state {
            overlay::state(
                d,
                Group::LookingAtFluid,
                pos,
                &name,
                properties.iter().map(|(k, v)| (*k, v.as_str())),
            );
        } else {
            let tags = overlay::tag_lines(&self.items().fluid_tags, &name);
            d.lines(Group::LookingAtFluid, tags);
        }
    }

    /// `Minecraft.crosshairPickEntity`'s type and position: the nearest entity
    /// under the crosshair before any block.
    fn debug_crosshair_entity(&self) -> Option<(String, [f64; 3])> {
        let mut best: Option<(f64, String, [f64; 3])> = None;
        let mut offer = |hit: Option<(f64, String, [f64; 3])>| {
            if let Some(hit) = hit
                && self.before_block(hit.0)
                && best.as_ref().is_none_or(|b| hit.0 < b.0)
            {
                best = Some(hit);
            }
        };
        offer(self.mob_hit().map(|(i, d, _)| {
            let m = &self.mobs[i];
            let at = [m.position.x, m.position.y, m.position.z];
            (d, m.kind.id.to_string(), at)
        }));
        offer(self.boat_hit().map(|(i, d)| {
            let b = &self.boats[i];
            let at = [b.position.x, b.position.y, b.position.z];
            (d, b.entity_type(), at)
        }));
        offer(self.cart_hit().map(|(i, d)| {
            let c = &self.carts[i];
            let at = [c.position.x, c.position.y, c.position.z];
            (d, c.kind.id().to_owned(), at)
        }));
        offer(self.armor_stand_hit().map(|(i, d, _)| {
            let a = &self.armor_stands[i];
            let at = [a.position.x, a.position.y, a.position.z];
            (d, "minecraft:armor_stand".to_owned(), at)
        }));
        // A hanging entity stands at its box's centre.
        let centre =
            |(lo, hi): ([f64; 3], [f64; 3])| std::array::from_fn(|i| (lo[i] + hi[i]) / 2.0);
        offer(self.frame_hit().map(|(i, d)| {
            let f = &self.item_frames[i];
            (d, f.kind().to_owned(), centre(f.bounds()))
        }));
        offer(self.painting_hit().map(|(i, d)| {
            let at = centre(self.paintings[i].bounds());
            (d, "minecraft:painting".to_owned(), at)
        }));
        // The dragon's parts and the end crystals share one picker.
        offer(self.dragon_hit().and_then(|(id, d)| {
            let (kind, p) = match id.checked_sub(CRYSTAL_IDS) {
                Some(i) => (
                    "minecraft:end_crystal",
                    self.crystals.get(i as usize)?.position,
                ),
                None => {
                    let (dragon, part) = self.hit_dragon_part(id)?;
                    let part = dragon.part_geometry(part);
                    ("minecraft:ender_dragon", part.0)
                }
            };
            Some((d, kind.to_owned(), [p.x, p.y, p.z]))
        }));
        // The other pickable entities: primed TNT, falling blocks, interactions, fireballs...
        if let Some(remote) = &self.remote
            && let Some(pick) = self.crosshair_entity(false)
            && best.as_ref().is_none_or(|b| pick.distance < b.0)
            && let Some(entity) = remote.entities.get(&pick.id)
            && let Some((eye, dir)) = self.aim()
        {
            let at = |i: usize| eye[i] + dir[i] * pick.distance - pick.location[i];
            return Some((entity.kind.clone(), std::array::from_fn(at)));
        }
        best.map(|b| (b.1, b.2))
    }

    /// The server thread's half of the debug entries, in the level of
    /// `dim` while it is in place: the server chunk's heightmaps, the local
    /// difficulty, the last spawn state and the chunk source's counts.
    pub(super) fn server_debug_lines(&self, feet: [i32; 3], load_map: bool) -> ServerDebug {
        let [x, y, z] = feet;
        let key = (x >> 4, z >> 4);
        let loaded = self.world.chunks.contains_key(&key);
        let inside = y >= self.world.bottom_y() && y < self.world.top_y();
        let heights = loaded.then(|| SERVER_HEIGHTMAPS.map(|kind| self.column_height(kind, x, z)));
        let difficulty = (loaded && inside).then(|| {
            let at = [f64::from(x), f64::from(y), f64::from(z)];
            self.local_difficulty(at).effective
        });
        let spawn_counts = self.spawn_counts.get(&self.dim).copied();
        // ServerLevel.gatherChunkSourceStats: the chunk map's size, then
        // PersistentEntitySectionManager's known and visible entities, its
        // sections, the chunks it loaded and sees, and its two queues
        // (Horizon loads a chunk's entities with it: both stay empty).
        let (entities, loaded) = (self.debug_entity_count(), self.world.chunks.len());
        let sections = self.debug_entity_sections();
        let chunks = Some((
            loaded,
            format!("{entities},{entities},{sections},{loaded},{loaded},0,0"),
        ));
        let old_noise = self.world.chunks.get(&key).is_some_and(|chunk| {
            chunk
                .saved
                .as_ref()
                .is_some_and(|saved| saved.root.contains_key(&"blending_data".into()))
        });
        let radius = if load_map { LOAD_MAP_RADIUS } else { -1 };
        let load_map = (-radius..=radius)
            .flat_map(|dx| (-radius..=radius).map(move |dz| (key.0 + dx, key.1 + dz)))
            .map(|(x, z)| self.streaming.latest_status(&self.world, x, z))
            .collect();
        ServerDebug {
            at: Some((self.dim, feet)),
            load_map,
            heights,
            difficulty,
            spawn_counts,
            chunks,
            old_noise,
        }
    }
}

fn vanilla_fluid_state(
    kind: &str,
    level: u8,
    falling: bool,
) -> (String, Vec<(&'static str, String)>) {
    let source = level == 8 && !falling;
    (
        format!("minecraft:{kind}"),
        vec![("source", source.to_string()), ("level", level.to_string())],
    )
}

#[cfg(test)]
mod tests {
    use super::vanilla_fluid_state;

    #[test]
    fn vanilla_fluid_state_uses_source_and_level_properties() {
        let props = |source: &str, level: &str| {
            vec![("source", source.to_owned()), ("level", level.to_owned())]
        };
        assert_eq!(
            vanilla_fluid_state("water", 8, false),
            ("minecraft:water".to_owned(), props("true", "8"))
        );
        assert_eq!(
            vanilla_fluid_state("water", 5, false),
            ("minecraft:water".to_owned(), props("false", "5"))
        );
        assert_eq!(
            vanilla_fluid_state("lava", 8, true),
            ("minecraft:lava".to_owned(), props("false", "8"))
        );
    }
}
