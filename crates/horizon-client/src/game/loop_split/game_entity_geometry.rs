//! Entity, block-entity, and client particle render geometry assembly.

use super::*;

pub(super) fn block_entity_off_screen(reach: &[u8], state: u32) -> bool {
    reach
        .get(state as usize)
        .is_some_and(|flags| flags & 1 != 0)
}

/// For each block state, whether its block entity draws off screen (1: beacons, end gateways,
/// structure and test instance blocks, `BlockEntityRenderer.shouldRenderOffScreen`) and far
/// (2: end gateways), by its name. Worked out once for these facts and reused while they live.
pub(super) fn block_entity_reach(resources: &Resources) -> Arc<[u8]> {
    resources
        .block_entity_reach
        .get_or_init(|| {
            resources
                .facts()
                .states
                .iter()
                .map(|state| match &*state.name {
                    "minecraft:end_gateway" => 3,
                    "minecraft:beacon"
                    | "minecraft:structure_block"
                    | "minecraft:test_instance_block" => 1,
                    _ => 0,
                })
                .collect()
        })
        .clone()
}

impl Game<'_> {
    /// `mark_motion` ids of entities that aren't mobs or dropped items (boats, minecarts, armor
    /// stands, item frames, paintings, primed TNT, falling blocks, rockets, tridents, thrown
    /// potions, other projectiles, eyes of ender, crystals and dragons): their entity id under this tag.
    pub(crate) const MOTION_OBJECT: u64 = 3 << 32;
    /// An item frame's held item, apart from the frame (one id may mark one run).
    pub(crate) const MOTION_FRAME_ITEM: u64 = 4 << 32;
    /// A block entity, by its position (`motion_block_entity`).
    pub(crate) const MOTION_BLOCK_ENTITY: u64 = 5 << 32;
    /// A block a piston moves, by the cell it moves to (`motion_at`).
    pub(crate) const MOTION_MOVING_BLOCK: u64 = 6 << 32;
    /// The player's own model (third person, and a shader pack's shadow pass).
    pub(crate) const MOTION_OWN_PLAYER: u64 = 7 << 32;
    /// The entity whose geometry starts at vertex `start` (0: none), for frame
    /// generation to follow its own motion. Each run lasts until the next mark.
    pub(crate) fn mark_motion(&self, start: usize, id: u64) {
        self.entity_motion.borrow_mut().push((start as u32, id));
        // Where its GPU-posed vertices start (`entity_skin`): a shader pack's `at_velocity`
        // follows those too.
        let posed = self.skin_frame.borrow().vertices;
        self.entity_motion_posed.borrow_mut().push(posed);
    }
    /// Stream live camera draws without building either GPU cache list.
    pub(super) fn frustum_block_entities<'a>(
        &'a self,
        r: &'a Renderer,
        camera: glam::DVec3,
        view: Option<horizon_client::gfx::JoinedFrusta>,
        reach: &'a Arc<[u8]>,
    ) -> impl Iterator<Item = &'a ([i32; 3], u32)> {
        r.visible_block_entities_in_frustum(self.settings.chunk_fade, camera, view, Some(reach))
            .filter(move |(block, inside)| {
                self.live_block_entity_render(block.0, block.1)
                    && (*inside
                        || horizon_client::gfx::block_entity_in_view(
                            **block,
                            camera,
                            view.as_ref(),
                            reach,
                        ))
                    && self.block_entity_section_reached(reach, block)
            })
            .map(|(block, _)| block)
    }
    /// Sections the cave-culling graph cannot reach from the camera draw no terrain, so a
    /// block entity in them is not seen either (unless it draws off screen or culling is off).
    pub(super) fn block_entity_section_reached(
        &self,
        reach: &[u8],
        block: &([i32; 3], u32),
    ) -> bool {
        block_entity_off_screen(reach, block.1)
            || self.occlusion.bypasses(self.entity_culling_mode())
            || !self.terrain_sections_occlude(entity_culling::block_entity_cull_bounds(block.0))
    }
    /// `LevelRenderer`: entities, then block entities and destruction overlays.
    pub(super) fn entity_geometry(
        &mut self,
        camera: glam::DVec3,
        alpha: f64,
        billboard_frustum: Option<horizon_client::gfx::JoinedFrusta>,
        mut out: Vec<Vertex>,
        additive: &mut Vec<Vertex>,
    ) -> (
        Vec<Vertex>,
        Arc<[StaticSectionSnapshot]>,
        Vec<[i32; 3]>,
        StaticCacheFrameStats,
        StillSkullFrame,
    ) {
        // Its steps as spans (HORIZON_SPIKES): each lap names the step that just ended.
        let mut laps = horizon_client::spans::laps();
        let mut static_block_entities = std::sync::Arc::from([]);
        let mut visible_static_block_entity_sections = Vec::new();
        let mut static_block_entity_stats = StaticCacheFrameStats::default();
        let mut still_skulls = StillSkullFrame::default();
        self.clear_entity_marks();
        self.maps.slots.next_frame();
        // LevelExtractor.extract: the transient blocks queued since the last frame.
        self.drain_transient_block_queue();
        self.world.block_entities.settle_brushables();
        self.prepare_entity_culling(camera);
        self.prepare_occlusion_culling(camera);
        self.prepare_trims();
        self.begin_skinning();
        self.mark_entity(out.len(), "minecraft:entity_flame");
        // One scan for both passes that draw them (block entities below and the
        // overlay near the end of this function).
        let cracks = self.cracks(camera);
        let fire_yaw = self.fire_yaw();
        // Packs may move vertices or draw from another camera. The guarded
        // billboard frustum covers TAA's jitter without changing model culling.
        let fire_view = billboard_frustum
            .as_ref()
            .filter(|_| self.pack_ids.is_none() && self.native_shaders.picked.is_empty());
        let fire_visible = |position, width, height| {
            fire_view.is_none_or(|view| {
                horizon_client::fire_render::in_view(view, camera, position, width, height)
            })
        };
        laps.lap("eg_prep");
        let item_flames = self.dropped_item_flames(camera, alpha, fire_view, &mut out);
        laps.lap("eg_fire_items");
        for stand in &self.armor_stands {
            if stand.fire_ticks > 0 && !stand.marker {
                let scale = if stand.small { 0.5 } else { 1.0 } * stand.scale;
                let at = stand.render_position(alpha);
                if !fire_visible([at.x, at.y, at.z], 0.5 * scale, 1.975 * scale) {
                    continue;
                }
                if self.entity_flames_hidden(stand.id, "minecraft:armor_stand") {
                    continue;
                }
                horizon_client::fire_render::flames(
                    [at.x, at.y, at.z],
                    0.5 * scale,
                    1.975 * scale,
                    camera,
                    fire_yaw,
                    &self.gui.atlas.sprites,
                    self.world.light(
                        at.x.floor() as i32,
                        at.y.floor() as i32,
                        at.z.floor() as i32,
                    ),
                    &mut out,
                );
            }
        }
        laps.lap("eg_fire_stands");
        self.joined_geometry(camera, alpha, fire_view, &mut out, additive);
        let extras = horizon_client::spans::guard("eg_mob_extras");
        self.hide_canceled_flames(item_flames, &mut out);
        self.mark_entity(out.len(), "minecraft:entity_flame");
        self.mob_flame_geometry(camera, alpha, fire_yaw, fire_view, &mut out);
        self.mark_entity(out.len(), "minecraft:leash_knot");
        self.leash_geometry(camera, alpha, &mut out);
        drop(extras);
        self.mark_entity(out.len(), "minecraft:player");
        // What crates draw around players: first person, see-through (game/player_hooks.rs).
        horizon_client::spans::time("eg_player_hooks", || {
            self.players_after_geometry(camera, alpha, &mut out);
        });
        self.block_item_display_geometry(camera, alpha, &mut out);
        self.bolt_render_hooks(camera, alpha as f32, &mut out);
        laps.lap("eg_entities");
        let mut see_through = std::mem::take(&mut self.see_through_vertices);
        see_through.clear();
        self.name_tag_geometry(camera, alpha, &mut out, &mut see_through);
        self.test_instance_marker_geometry(camera, &mut out, &mut see_through);
        self.debug_renderer_geometry(camera, &mut out);
        self.text_display_geometry(camera, alpha, &mut out, &mut see_through);
        self.see_through_vertices = see_through;
        laps.lap("eg_name_tags");
        // Entity shadows (EntityRenderer.extractShadow); a native pack's sun shadows replace them.
        self.mark_translucent_entity(out.len(), "minecraft:entity_shadow");
        let pack_shadows = self.renderer.as_ref().is_some_and(|r| {
            r.pack_entity_shadows() || (self.overworld_skybox() && r.native_entity_shadow())
        });
        let shadows = self.settings.entity_shadows && self.pack.polytone_colors.entity_shadows();
        let shadow_sprite = (shadows && !pack_shadows)
            .then(|| self.gui.atlas.sprites.get("misc/shadow").copied())
            .flatten();
        if let Some(sprite) = shadow_sprite {
            let ambient = self.dimension_type().ambient_light;
            let darken = self.sky_darken();
            let casters = self.entity_shadow_casters(alpha);
            // Packs may move vertices or draw from another view.
            let shadow_view = self
                .view_frustum
                .as_ref()
                .filter(|_| self.pack_ids.is_none() && self.native_shaders.picked.is_empty());
            for caster in casters {
                if let Some(view) = shadow_view
                    && !horizon_client::shadows::in_view(view, camera, &caster)
                {
                    continue;
                }
                horizon_client::shadows::shadow(
                    &self.world,
                    self.res.facts(),
                    &|state| {
                        self.res
                            .collision()
                            .cached_shapes()
                            .cached_shape(state)
                            .ok()
                            .flatten()
                            .and_then(|shape| shape.bounds())
                    },
                    sprite,
                    camera,
                    &caster,
                    ambient,
                    darken,
                    &mut out,
                );
            }
        }
        laps.lap("eg_shadows");
        // Block entities (BlockEntityRenderers): chests, shulker boxes, banners, skulls...
        // `VaultRenderer`.
        self.mark_entity(out.len(), "");
        self.vault_geometry(camera, alpha, &mut out);
        // `CampfireRenderer`.
        self.mark_entity(out.len(), "");
        self.campfire_geometry(camera, &mut out);
        self.brushable_geometry(camera, &mut out);
        self.shelf_geometry(camera, &mut out);
        self.spawner_geometry(camera, alpha, &mut out);
        if let Some(r) = &self.renderer {
            // Block entities outside the view frustum are skipped (with a
            // block of margin for models larger than their block).
            let view = self.view_frustum;
            // Beams and structure outlines reach far outside their block
            // (BlockEntityRenderer.shouldRenderOffScreen): never culled.
            // Both flags are one byte per state, worked out once (`block_entity_reach`): a frame
            // asks them of every block entity within 256 blocks.
            let reach = block_entity_reach(&self.res);
            let has_pack = self.pack_ids.is_some();
            let camera_blocks = || self.frustum_block_entities(r, camera, view, &reach);
            // Only materialize `camera_list` / `shadow_only` when a shader pack needs
            // shadow-pass span hiding (#8464).
            let (camera_list, shadow_only, shadow_only_at) = if has_pack
                && self.occlusion.shadow_casters.0
            {
                let camera_list: Vec<_> = camera_blocks().collect();
                // A shader pack's shadow pass draws the block entities of every section it draws,
                // in the view or not (`Renderer::shadow_pass_block_entities`, #8464): those the
                // view leaves out go in hidden from the camera.
                let listed: HashSet<[i32; 3]> = camera_list.iter().map(|b| b.0).collect();
                let shadow_only: Vec<&([i32; 3], u32)> = r
                    .shadow_pass_block_entities(camera)
                    .filter(|(pos, state)| {
                        !listed.contains(pos) && self.live_block_entity_render(*pos, *state)
                    })
                    .collect();
                let shadow_only_at: HashSet<[i32; 3]> = shadow_only.iter().map(|b| b.0).collect();
                (camera_list, shadow_only, Some(shadow_only_at))
            } else {
                (Vec::new(), Vec::new(), None)
            };
            let dynamic_visible = |pos: [i32; 3], state: u32, lo: glam::DVec3, hi: glam::DVec3| {
                if block_entity_off_screen(&reach, state)
                    || shadow_only_at
                        .as_ref()
                        .is_some_and(|set| set.contains(&pos))
                {
                    return true;
                }
                if let Some(view) = view
                    && !view.intersects(
                        (lo - camera - glam::DVec3::splat(0.5)).as_vec3(),
                        (hi - camera + glam::DVec3::splat(0.5)).as_vec3(),
                    )
                {
                    return false;
                }
                let name = &*self.res.facts().get(BlockStateId(state)).name;
                if self.entity_culling_mode() == EntityCullingMode::Off
                    || self.occlusion.shadow_casters.0
                    || name == "minecraft:end_portal"
                    || name == "minecraft:end_gateway"
                    || hi.y - lo.y > 2.0
                {
                    return true;
                }
                // Culler::aabb_bounds adds 0.05 on each side. Keep its final
                // query just inside the conservative rendered-model envelope.
                let bounds = Aabb::new(
                    Vec3::new(lo.x + 0.06, lo.y + 0.06, lo.z + 0.06),
                    Vec3::new(hi.x - 0.06, hi.y - 0.06, hi.z - 0.06),
                );
                !self.block_entity_occluded(bounds)
            };
            let anim = |p: [i32; 3], kind| self.block_anim_for(p, kind, alpha as f32);
            let draws = self.world_block_draws(camera, alpha as f32, &cracks);
            let scene = BlockEntityScene {
                camera,
                spyglass_outline: self.camera_type.is_first_person() && self.scoping(),
                orientation: self.camera_orientation(),
                anim: &anim,
                texts: None,
                partial: alpha as f32,
                game_time: self.world.game_time,
                max_y: self.world.shape.max_y() - 1,
                world: &self.world,
                sprites: &self.gui.atlas.sprites,
                emissive: &self.gui.atlas.emissive,
                translucent_sprites: &self.gui.atlas.translucent,
                atlas_revision: self.gui.atlas.revision,
                nether: self.nether_lighting(),
                lid: &|p: [i32; 3]| self.chest_lid(p, alpha as f32),
                sign: &|p| self.drawn_sign(p),
                sign_revision: Some(self.world.block_entities.sign_revision()),
                banner: &|p, visit| self.visit_banner_layers_at(p, visit),
                skull: &|p| self.skull_skin_at(p),
                glyph: &|c| self.gui.atlas.glyph_cell(c),
                glyphs: (
                    self.gui.atlas.font.epoch(),
                    horizon_client::lang::generation(),
                ),
                font: Some(&self.gui.atlas.font),
                dynamic_visible: Some(&dynamic_visible),
                submission: draws
                    .as_ref()
                    .map(|draw| draw as &dyn horizon_client::block_entity_render::Submission),
                simple_from: self.settings.horizon.simple_distant_decorations,
            };
            // Entity occlusion is for ordinary entity meshes. Block entities
            // already have section and per-block frustum culling; routing them
            // through the per-vertex occlusion callback both repeats that work
            // and disables their per-section GPU cache. Shader packs still need
            // per-entity span marks, so they keep the callback path.
            let block_entities = out.len();
            // A Horizon pack naming block entities in `[[entity_materials]]` needs them marked one
            // by one too (`mark_block_entity`), so they skip the GPU cache.
            let marked = self
                .renderer
                .as_ref()
                .is_some_and(|r| r.native_block_entity_materials());
            if has_pack || marked {
                let section_revision = |pos| r.block_entity_section_revision(pos);
                static_block_entity_stats = if let Some(shadow_only_at) = &shadow_only_at {
                    let visible = camera_list.into_iter().chain(shadow_only.iter().copied());
                    self.res.block_entity_render().render_cached_with_callbacks(
                        &scene,
                        visible,
                        r.block_entity_revision(),
                        Some(&section_revision),
                        &mut out,
                        |pos, state, start| {
                            self.mark_block_entity(start, state);
                            self.mark_motion(start, motion_block_entity(pos));
                        },
                        |pos, _, start, out| {
                            if shadow_only_at.contains(&pos) {
                                self.hide_spans_from(start, out.len());
                            }
                        },
                    )
                } else {
                    self.res.block_entity_render().render_cached_with_callbacks(
                        &scene,
                        camera_blocks(),
                        r.block_entity_revision(),
                        Some(&section_revision),
                        &mut out,
                        |pos, state, start| {
                            self.mark_block_entity(start, state);
                            self.mark_motion(start, motion_block_entity(pos));
                        },
                        |_, _, _, _| {},
                    )
                };
            } else if r.instances_still_skulls() {
                // Still skulls and heads are kept and drawn as instances; the rest goes on.
                let renderer = self.res.block_entity_render();
                let section_revision = |pos| r.block_entity_section_revision(pos);
                let occludes = !self.occlusion.bypasses(self.entity_culling_mode());
                let profile = |p: [i32; 3]| self.skull_profile_at(p);
                let skull_world = SkullWorld {
                    data_revision: self.world.block_entities.sign_revision(),
                    live: &|pos, state| self.live_block_entity_render(pos, state),
                    profile: &profile,
                    profiles_every_frame: self.settings.improved_transparency,
                };
                let (visible, candidates, frame) = r.block_entities_around_still_skulls(
                    self.settings.chunk_fade,
                    camera,
                    view,
                    &reach,
                    |pos, state| self.live_block_entity_render(pos, state),
                    |[x, y, z]: [i32; 3]| {
                        let [x, y, z] = [x, y, z].map(f64::from);
                        let low = Vec3::new(x, y, z);
                        let high = Vec3::new(x + 16.0, y + 16.0, z + 16.0);
                        occludes && self.terrain_sections_occlude(Aabb::new(low, high))
                    },
                    |sections| renderer.still_skulls(&scene, &skull_world, sections.into_iter()),
                );
                still_skulls = frame;
                (
                    static_block_entities,
                    visible_static_block_entity_sections,
                    static_block_entity_stats,
                ) = renderer.render_with_gpu_cache_and_banners(
                    &scene,
                    visible
                        .iter()
                        .filter(|block| self.block_entity_section_reached(&reach, block)),
                    candidates.iter(),
                    r.block_entity_revision(),
                    section_revision,
                    &mut out,
                    // Waving flags still need the moving-block eligibility checks.
                    self.instances_blocks()
                        .then_some(horizon_client::gfx::BannerDraws::new(
                            &mut self.block_instances.borrow_mut(),
                            &mut self.prepared_model_draws.borrow_mut(),
                            &|blocks| r.reserve_block_instances(blocks, 1),
                        )),
                );
                static_block_entity_stats.static_entities_drawn += still_skulls
                    .sections
                    .iter()
                    .map(|section| section.instances.len() as u64)
                    .sum::<u64>();
            } else {
                let renderer = self.res.block_entity_render();
                renderer.forget_still_skulls();
                let section_revision = |pos| r.block_entity_section_revision(pos);
                (
                    static_block_entities,
                    visible_static_block_entity_sections,
                    static_block_entity_stats,
                ) = {
                    let (visible, candidates) = r.block_entities_for_gpu_cache(
                        self.settings.chunk_fade,
                        camera,
                        view,
                        &reach,
                        |pos, state| self.live_block_entity_render(pos, state),
                    );
                    renderer.render_with_gpu_cache(
                        &scene,
                        visible
                            .into_iter()
                            .filter(|block| self.block_entity_section_reached(&reach, block)),
                        candidates.into_iter(),
                        r.block_entity_revision(),
                        section_revision,
                        &mut out,
                    )
                };
            }
            // Mod block entities: their mods draw them (`native_block_entity_submit`),
            // culled by the bounds they give. A world without any (`has_mods`) has none
            // to find among its other unrendered block entities (furnaces, hoppers...).
            let mods = self
                .world
                .block_entities
                .has_mods()
                .then(|| {
                    r.visible_block_entities(self.settings.chunk_fade)
                        .filter(|(_, state)| !self.res.block_entity_render().renders(*state))
                })
                .into_iter()
                .flatten();
            let untemplated = self.untemplated_mod_block_entities(camera);
            self.mod_block_entity_geometry(
                mods.chain(untemplated.iter()),
                camera,
                alpha as f32,
                &mut out,
            );
            self.lit_block_entity(block_entities..out.len());
            self.mark_stage(out.len(), "DESTROY");
            for &(pos, stage) in &cracks {
                let state = self.world.block(pos[0], pos[1], pos[2]);
                self.res
                    .block_entity_render()
                    .render_breaking(&scene, pos, state.0, stage, &mut out);
            }
        }
        laps.lap("eg_block_entities");

        self.mark_entity(out.len(), "");
        self.moving_piston_geometry(camera, alpha, &mut out);
        // LevelRenderer.submitTransientBlocks.
        self.transient_block_geometry(camera, &mut out);
        // Beams: `gbuffers_beaconbeam`, not a block entity's program (5.4 has no stage for them).
        self.mark_stage(out.len(), "NONE");
        self.beacon_geometry(camera, alpha, billboard_frustum, &mut out);
        // Breaking progress overlays (destroy_stage_0..9): ours and the other players'.
        self.mark_stage(out.len(), "DESTROY");
        for &(pos, stage) in &cracks {
            let o = (glam::DVec3::new(f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2]))
                - camera)
                .as_vec3();
            let state = self.world.block(pos[0], pos[1], pos[2]);
            if self.res.facts().get(state).render_shape
                == horizon_client::blocks::RenderShape::Model
                && let Ok(models) = self
                    .pack
                    .render
                    .model_catalog
                    .collect(state, BlockPos::new(pos[0], pos[1], pos[2]))
            {
                let offset = self
                    .pack
                    .context
                    .tables
                    .offset(state, pos[0], pos[2])
                    .unwrap_or([0.0; 3]);
                let origin = o + glam::DVec3::from(offset).as_vec3();
                let translucent = models
                    .iter()
                    .any(|(_, model)| model.faces.iter().any(|f| f.translucent));
                for (_, model) in models {
                    horizon_client::breaking::geometry(model, origin, translucent, stage, &mut out);
                }
            }
        }
        laps.lap("eg_cracks");
        self.finish_async_occlusion_culling();
        laps.lap("eg_culling_finish");
        (
            out,
            static_block_entities,
            visible_static_block_entity_sections,
            static_block_entity_stats,
            still_skulls,
        )
    }

    /// Extract every particle group after the frame's entity, screen and hand callbacks.
    /// Item model callbacks can clear during extraction too: roll back only this tail of
    /// geometry (including GPU jobs and outlines), never the frame's ordinary entities.
    pub(super) fn client_particle_geometry(
        &mut self,
        camera: glam::DVec3,
        alpha: f64,
        fov_degrees: f32,
        out: &mut Vec<Vertex>,
    ) {
        // Records no renderer took (`stage_particle_quads`) were an earlier frame's.
        self.particle_quads.clear();
        self.apply_mod_particle_clear();
        if self.client_particle_count() == 0 {
            return;
        }
        let first = out.len();
        let skin = self.skin_frame.borrow().mark();
        let outline_jobs = self.skin_frame.borrow().outline_jobs.len();
        let outline_vertices = self.skin_frame.borrow().outline_vertices;
        let spans = self.entity_spans.borrow().len();
        let motion = self.entity_motion.borrow().len();
        let glowing = self.glowing_vertices.borrow().len();
        self.mark_motion(out.len(), 0);
        // Particles (ParticleEngine.extract): camera-facing quads.
        self.mark_stage(out.len(), "PARTICLES");
        let particles = out.len();
        // Id 0, not that of a mark just before that drew nothing (an empty entity group).
        let particle = horizon_client::gfx::native_entity::EntityKind::Particle;
        self.mark_material(particles, "", particle);
        let world = &self.world;
        let particle_mode = self.settings.horizon.particle_culling;
        // Where the renderer expands them (`Renderer::expands_particles`),
        // the camera-facing quads go to it as records instead of into `out`.
        let mut quads = std::mem::take(&mut self.particle_quads);
        let records = self
            .renderer
            .as_ref()
            .is_some_and(|renderer| renderer.expands_particles())
            .then_some(&mut quads);
        if particle_mode == horizon_client::graphics::ParticleCullingMode::Off {
            // Vanilla's own test, whatever the setting says: no quad for a particle outside the
            // camera's frustum pulled back 3 blocks (`ParticleEngine.extract`, #7255).
            self.particles.render_quads_in_view(
                camera,
                self.particle_rotation(),
                alpha as f32,
                self.view_frustum.as_ref(),
                &|b| world.light(b[0], b[1], b[2]),
                out,
                records,
            );
        } else {
            let frustum = self.view_frustum;
            let pixel_focal_length = self.renderer.as_ref().map_or(0.0, |renderer| {
                let tangent = (f64::from(fov_degrees).to_radians() * 0.5).tan();
                if tangent.is_finite() && tangent > 0.0 {
                    (f64::from(renderer.config.height.max(1)) / (2.0 * tangent)) as f32
                } else {
                    0.0
                }
            });
            {
                let mut particle_culling = self.particle_occlusion_context(camera);
                self.particles.render_quads_culled(
                    camera,
                    self.particle_rotation(),
                    alpha as f32,
                    pixel_focal_length,
                    true,
                    frustum.as_ref(),
                    &mut |min, max| particle_culling.hidden(min, max),
                    &|b| world.light(b[0], b[1], b[2]),
                    out,
                    records,
                );
            }
            self.finish_async_particle_culling();
        }
        // Prepared copies staged from here on draw after the particles.
        quads.draws_before = self.prepared_model_draws.borrow().len() as u32;
        self.particle_quads = quads;
        self.lit_particles(particles..out.len());
        self.mark_entity(out.len(), "minecraft:item");
        self.pickup_item_geometry(camera, alpha, out);
        self.mark_motion(out.len(), 0);
        self.mark_entity(out.len(), "minecraft:arrow");
        self.pickup_arrow_geometry(camera, alpha, out);
        self.mark_entity(out.len(), "minecraft:trident");
        self.pickup_trident_geometry(camera, alpha, out);
        self.mark_entity(out.len(), "minecraft:experience_orb");
        // ItemPickupParticle: the render state extracted at partial tick 1.
        let taken = self.pickups.live.iter().filter_map(|p| match &p.taken {
            // The taken orb is frozen, but its pose history follows the pickup
            // flight so `position_at(partial)` lands on the drawn position.
            pickups::Taken::Orb(o) => Some(orb_draw::OrbFrame {
                orb: o,
                at: pickups::position(p, alpha),
                previous: pickups::position(p, 0.0),
                position: pickups::position(p, alpha),
                partial: 1.0,
            }),
            _ => None,
        });
        self.orb_geometry(camera, taken, None, out);
        self.mark_entity(out.len(), "minecraft:elder_guardian");
        self.elder_apparition_geometry(alpha, out);
        if self.mod_clear_particles.get() {
            self.apply_mod_particle_clear();
            out.truncate(first);
            self.particle_quads.clear();
            {
                let mut frame = self.skin_frame.borrow_mut();
                frame.truncate(skin);
                frame.outline_jobs.truncate(outline_jobs);
                frame.outline_vertices = outline_vertices;
            }
            // An empty run cuts the entity stage's runs back to `first` (`EntityRuns::push`).
            self.lit_particles(first..first);
            self.entity_spans.borrow_mut().truncate(spans);
            self.entity_motion.borrow_mut().truncate(motion);
            self.glowing_vertices.borrow_mut().truncate(glowing);
            return;
        }
        self.mark_motion(out.len(), 0);
        self.mark_stage(out.len(), "NONE");
    }
}
