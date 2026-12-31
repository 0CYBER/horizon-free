use super::*;

impl BlockEntityRenderer {
    pub fn load(
        root: &ResourceRoot,
        registry: &BlockRegistry,
        defaults: &horizon_world::item_defaults::ItemDefaults,
    ) -> Result<Self> {
        let visibility = load_visibility(root.prepared(), registry)?;
        Self::load_with_visibility(root, registry, visibility, defaults)
    }
    /// [`BlockEntityRenderer::load`] over the face visibility the meshes use
    /// (`MeshTables::visibility`): a clone shares its shapes and their faces.
    pub fn load_with_visibility(
        root: &ResourceRoot,
        registry: &BlockRegistry,
        visibility: FaceVisibility,
        defaults: &horizon_world::item_defaults::ItemDefaults,
    ) -> Result<Self> {
        Self::load_with_visibility_models_and_defaults(root, registry, visibility, None, defaults)
    }

    /// Reuse the startup batch's decoded entity models and shared item defaults.
    pub fn load_with_visibility_models_and_defaults(
        root: &ResourceRoot,
        registry: &BlockRegistry,
        visibility: FaceVisibility,
        models: Option<&Value>,
        defaults: &horizon_world::item_defaults::ItemDefaults,
    ) -> Result<Self> {
        let owned_models = if models.is_none() {
            Some(serde_json::from_slice::<Value>(&std::fs::read(
                root.prepared().join("entity-models.json"),
            )?)?)
        } else {
            None
        };
        let all = models.or(owned_models.as_ref()).expect("entity models");
        let models = MODELS
            .iter()
            .filter_map(|(key, layer)| all.get(*layer).map(|v| (*key, ModelPart::parse(v))))
            .collect();
        let mut renderer = Self::new(models, registry);
        renderer.visibility = Some(Mutex::new(visibility));
        // The packs' custom entity models (`.jem` files), before anything draws.
        renderer.set_shapes(renderer.shapes_for(root.source()));
        // Sherd items: provides_pottery_pattern -> decorated_pot_pattern asset id.
        renderer.pot_patterns =
            pot_patterns::load_pot_patterns(root.source(), defaults.entries())?.into();
        Ok(renderer)
    }
    pub(super) fn new(models: HashMap<&'static str, ModelPart>, registry: &BlockRegistry) -> Self {
        let vanilla = Arc::new(BlockEntityShapes::new(models, HashMap::new()));
        let kinds = (0..registry.len() as u32)
            .map(|id| {
                registry.state(BlockStateId(id)).map_or(Kind::None, |s| {
                    let prop = |k: &str| s.properties.get(k).cloned();
                    match classify_block(&s.name, registry.template(&s.name), &prop) {
                        Kind::EndGateway { .. } => Kind::EndGateway { state: id },
                        kind => kind,
                    }
                })
            })
            .collect();
        Self {
            shapes: RwLock::new(vanilla.clone()),
            vanilla,
            kinds,
            pot_patterns: Default::default(),
            visibility: None,
            sign_texts: Mutex::default(),
            static_geometry: Mutex::default(),
            still: Mutex::default(),
            distant: Mutex::default(),
        }
    }
    /// The models the packs under `root` give, their `.jem` files over vanilla's, for
    /// [`Self::set_shapes`] (a pack reload): vanilla's own, shared, without any.
    pub fn shapes_for(&self, root: &ResourceSource) -> Arc<BlockEntityShapes> {
        match crate::block_entity_cem::reshape(root, &self.vanilla.models) {
            Some((models, textures)) => Arc::new(BlockEntityShapes::new(models, textures)),
            None => self.vanilla.clone(),
        }
    }
    pub fn set_shapes(&self, shapes: Arc<BlockEntityShapes>) {
        let changed = {
            let mut current = self.shapes.write().unwrap_or_else(PoisonError::into_inner);
            if Arc::ptr_eq(&current, &shapes) {
                false
            } else {
                *current = shapes;
                true
            }
        };
        if changed {
            self.invalidate_static_geometry();
        }
    }

    /// The sherd component names a holder, not an asset. Replacing a pattern
    /// also invalidates the static mesh for pots that are already visible.
    pub fn bind_pot_patterns<'a>(
        &self,
        defaults: &std::collections::BTreeMap<String, serde_json::Value>,
        entries: impl Iterator<Item = (&'a str, &'a serde_json::Value)>,
    ) {
        let assets: HashMap<_, _> = entries
            .filter_map(|(id, v)| Some((id, v["asset_id"].as_str()?)))
            .collect();
        let mut next = HashMap::new();
        for (item, components) in defaults {
            if let Some(id) = components["minecraft:provides_pottery_pattern"].as_str()
                && let Some(asset) = assets.get(id)
            {
                next.insert(
                    item.clone(),
                    pot_patterns::decorated_pot_pattern_sprite(asset),
                );
            }
        }
        let mut patterns = self
            .pot_patterns
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if *patterns != next {
            *patterns = next;
            drop(patterns);
            self.invalidate_static_geometry();
        }
    }

    pub(super) fn invalidate_static_geometry(&self) {
        if let Ok(mut cache) = self.static_geometry.lock() {
            *cache = StaticGeometry::default();
        }
    }
    pub(super) fn shapes(&self) -> Arc<BlockEntityShapes> {
        self.shapes
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
    /// A mod's signs, known by class where vanilla's go by name (`classify`).
    pub fn add_mod_signs(&mut self, facts: &crate::blocks::BlockFacts, registry: &BlockRegistry) {
        for id in 0..self.kinds.len() {
            let state = BlockStateId(id as u32);
            if let (Some(form), Some(s)) = (facts.get(state).sign_form(), registry.state(state)) {
                let prop = |k: &str| s.properties.get(k).cloned();
                self.kinds.set(id, sign(form.hanging, form.wall, &prop));
            }
        }
    }
    pub(super) fn kind(&self, state: u32) -> &Kind {
        self.kinds.get(state as usize).unwrap_or(&Kind::None)
    }
    pub(super) fn dynamic_bounds(
        &self,
        scene: &Scene,
        pos: [i32; 3],
        kind: &Kind,
        chest_openness: Option<(f32, Option<[i32; 3]>)>,
    ) -> (DVec3, DVec3) {
        let [x, y, z] = pos.map(f64::from);
        let mut lo = DVec3::new(x, y, z);
        let mut hi = DVec3::new(x + 1.0, y + 1.0, z + 1.0);
        match kind {
            Kind::Chest { double_with, .. } => {
                if let Some(offset) = double_with {
                    lo.x += f64::from(offset[0].min(0));
                    lo.z += f64::from(offset[2].min(0));
                    hi.x += f64::from(offset[0].max(0));
                    hi.z += f64::from(offset[2].max(0));
                }
                let (open, _) =
                    chest_openness.unwrap_or_else(|| self.drawn_chest_openness(scene, pos, kind));
                if open != 0.0 {
                    // The lid pivots up from the rear edge. Its longest corner
                    // rises by less than one block in the fully open pose.
                    hi.y += 0.8;
                }
            }
            Kind::Shulker { facing, .. } => {
                let offset = step(facing);
                lo.x += f64::from(offset[0].min(0)) * 0.52;
                lo.y += f64::from(offset[1].min(0)) * 0.52;
                lo.z += f64::from(offset[2].min(0)) * 0.52;
                hi.x += f64::from(offset[0].max(0)) * 0.52;
                hi.y += f64::from(offset[1].max(0)) * 0.52;
                hi.z += f64::from(offset[2].max(0)) * 0.52;
            }
            Kind::Banner { wall: false, .. } => {
                hi.y += 1.0;
                lo.x -= 0.05;
                lo.z -= 0.05;
                hi.x += 0.05;
                hi.z += 0.05;
            }
            Kind::Banner { wall: true, .. } => {
                lo.y -= 1.0;
                lo.x -= 0.05;
                lo.z -= 0.05;
                hi.x += 0.05;
                hi.z += 0.05;
            }
            Kind::Sign { hanging: true, .. } => {
                lo.y -= 1.0;
                lo.x -= 0.15;
                lo.z -= 0.15;
                hi.x += 0.15;
                hi.z += 0.15;
            }
            Kind::Sign { hanging: false, .. } => {
                hi.y += 0.3;
                lo.x -= 0.02;
                lo.z -= 0.02;
                hi.x += 0.02;
                hi.z += 0.02;
            }
            Kind::EnchantingTable | Kind::Lectern { .. } => {
                // The book and statue models rise above the block's collision
                // cube; include their full rendered height and rotated corners.
                hi.y += 1.0;
                lo.x -= 0.25;
                lo.z -= 0.25;
                hi.x += 0.25;
                hi.z += 0.25;
            }
            Kind::CopperGolem { .. } => {
                // The statue pose rotates around the root, so some variants
                // extend below the block as well as above it.
                lo.y -= 1.0;
                hi.y += 1.0;
                lo.x -= 0.25;
                lo.z -= 0.25;
                hi.x += 0.25;
                hi.z += 0.25;
            }
            Kind::Conduit => {
                // Its animated cage is centered above the conduit block and
                // the wind model spans multiple cells. The caller bypasses
                // voxel occlusion for envelopes this tall, but retains frustum
                // culling with this conservative volume.
                lo.x -= 1.0;
                lo.y -= 1.0;
                lo.z -= 1.0;
                hi.x += 1.0;
                hi.y += 1.0;
                hi.z += 1.0;
            }
            Kind::Bell => {
                // The bell's pivoted swing moves its corners slightly outside
                // the block even though the model starts centered in it.
                lo.x -= 0.1;
                lo.y -= 0.1;
                lo.z -= 0.1;
                hi.x += 0.1;
                hi.y += 0.1;
                hi.z += 0.1;
            }
            Kind::Skull { .. } => {
                // Wall-mounted and dragon heads can protrude from their block.
                lo.x -= 0.25;
                lo.y -= 0.25;
                lo.z -= 0.25;
                hi.x += 0.25;
                hi.y += 0.25;
                hi.z += 0.25;
            }
            Kind::EndGateway { .. } => {
                let anim = (scene.anim)(pos, AnimKind::Gateway);
                let beam = gateway_beam(anim.gateway, scene.partial, scene.max_y, scene.game_time);
                let height = f64::from(beam.height.max(0));
                lo.y -= height;
                hi.y += height;
            }
            _ => {}
        }
        (lo, hi)
    }

    pub(super) fn is_dynamic_visible(
        &self,
        scene: &Scene,
        shapes: &Arc<BlockEntityShapes>,
        pos: [i32; 3],
        state: u32,
        kind: &Kind,
        chest_openness: Option<(f32, Option<[i32; 3]>)>,
    ) -> bool {
        let Some(visible) = scene.dynamic_visible else {
            return true;
        };
        if matches!(kind, Kind::EndGateway { .. }) {
            return true;
        }
        // A pack model may extend outside the vanilla envelope. Keep that
        // geometry on the uncullable path unless its model bounds are known.
        if !Arc::ptr_eq(shapes, &self.vanilla) {
            return true;
        }
        let (lo, hi) = self.dynamic_bounds(scene, pos, kind, chest_openness);
        visible(pos, state, lo, hi)
    }

    pub(super) fn cached_entry_is_current(
        &self,
        scene: &Scene,
        pos: [i32; 3],
        state: u32,
        kind: &Kind,
        entry: &StaticEntry,
        section_revision: StaticSectionRevision,
        chest_openness: Option<(f32, Option<[i32; 3]>)>,
    ) -> bool {
        if entry.key.state != state
            || entry.key.nether != scene.nether
            || entry.section_revision != section_revision
            || entry.atlas_revision != scene.atlas_revision
            || !static_candidate(kind)
        {
            return false;
        }
        match kind {
            Kind::Chest { .. } => {
                let (open, other) =
                    chest_openness.unwrap_or_else(|| self.drawn_chest_openness(scene, pos, kind));
                if open != 0.0 {
                    return false;
                }
                let mut light = scene.world.light(pos[0], pos[1], pos[2]);
                if let Some(other) = other {
                    let other_light = scene.world.light(other[0], other[1], other[2]);
                    light = (light >> 4).max(other_light >> 4) << 4
                        | (light & 15).max(other_light & 15);
                }
                entry.key.light == light
            }
            Kind::Shulker { .. } => {
                let (progress, old) = (scene.anim)(pos, AnimKind::Shulker).shulker;
                progress == old && progress.to_bits() == entry.key.pose[0]
            }
            Kind::Bell => (scene.anim)(pos, AnimKind::Bell).bell_shake.is_none(),
            Kind::Banner { .. } => entry.key.pose == self.banner_key_pose(scene, pos),
            Kind::CopperGolem { .. } => true,
            Kind::Sign { .. } => entry.sign.as_deref().is_some_and(|source| {
                let near = sign_outline_near(scene, pos, &source.data);
                source.glyphs == scene.glyphs
                    && (source.revision.is_some() && source.revision == scene.sign_revision
                        || (scene.sign)(pos).is_some_and(|data| source.data == *data))
                    && !scene.font.is_some_and(Font::world_text_pages)
                    && entry.key.light == scene.world.light(pos[0], pos[1], pos[2])
                    && entry.key.pose[0] == u32::from(near)
            }),
            // Sherd textures come from block-entity NBT. Re-resolve these few
            // item ids without repeating five atlas lookups on every frame.
            Kind::DecoratedPot { .. } => {
                let anim = (scene.anim)(pos, AnimKind::DecoratedPot);
                !anim
                    .wobble
                    .is_some_and(|(_, progress)| (0.0..=1.0).contains(&progress))
                    && entry.pot_sherds.as_ref() == Some(&anim.sherds)
            }
            _ => false,
        }
    }
    pub fn render<'a>(
        &self,
        scene: &Scene,
        blocks: impl Iterator<Item = &'a ([i32; 3], u32)>,
        out: &mut Vec<Vertex>,
    ) {
        let shapes = self.shapes();
        let _ = self.render_inner(
            &shapes,
            scene,
            blocks,
            out,
            |_, _, _| {},
            |_, _, _, _| {},
            false,
            None,
            false,
            None,
            None,
            0,
            false,
            None,
        );
    }
    /// Draws block entities with the renderer caches.
    /// Dynamic portions continue to use their ordinary animation path.
    pub fn render_cached<'a>(
        &self,
        scene: &Scene,
        blocks: impl Iterator<Item = &'a ([i32; 3], u32)>,
        out: &mut Vec<Vertex>,
    ) {
        let shapes = self.shapes();
        let mut cache_guard = self.static_geometry.lock().ok();
        let _ = self.render_inner(
            &shapes,
            scene,
            blocks,
            out,
            |_, _, _| {},
            |_, _, _, _| {},
            false,
            None,
            false,
            None,
            cache_guard.as_deref_mut(),
            0,
            true,
            None,
        );
    }
    /// Renders cacheable block-entity models into per-section snapshots. The
    /// frustum-visible set controls only which section buffers draw; it does
    /// not change their geometry or force an upload.
    pub fn render_with_gpu_cache<'a>(
        &self,
        scene: &Scene,
        blocks: impl Iterator<Item = &'a ([i32; 3], u32)>,
        cache_candidates: impl Iterator<Item = &'a ([i32; 3], u32)>,
        membership_revision: u64,
        section_revision: impl Fn([i32; 3]) -> Option<StaticSectionRevision>,
        out: &mut Vec<Vertex>,
    ) -> (
        Arc<[StaticSectionSnapshot]>,
        Vec<[i32; 3]>,
        StaticCacheFrameStats,
    ) {
        self.render_with_gpu_cache_and_banners(
            scene,
            blocks,
            cache_candidates,
            membership_revision,
            section_revision,
            out,
            None,
        )
    }

    /// Like [`Self::render_with_gpu_cache`], with waving flags
    /// drawn at their place among the other block and entity draws.
    pub fn render_with_gpu_cache_and_banners<'a>(
        &self,
        scene: &Scene,
        blocks: impl Iterator<Item = &'a ([i32; 3], u32)>,
        cache_candidates: impl Iterator<Item = &'a ([i32; 3], u32)>,
        membership_revision: u64,
        section_revision: impl Fn([i32; 3]) -> Option<StaticSectionRevision>,
        out: &mut Vec<Vertex>,
        banners: Option<BannerDraws<'_>>,
    ) -> (
        Arc<[StaticSectionSnapshot]>,
        Vec<[i32; 3]>,
        StaticCacheFrameStats,
    ) {
        let shapes = self.shapes();
        let mut cache_guard = self.static_geometry.lock().ok();
        let frame_stamp = if let Some(cache) = cache_guard.as_deref_mut() {
            cache.frame_stamp = cache.frame_stamp.wrapping_add(1).max(1);
            cache.frame_stamp
        } else {
            0
        };
        // Warm every static model in the nearby loaded sections. This is
        // deliberately independent of the camera frustum, so a turn only
        // changes the section draw list below.
        let mut scratch = Vec::new();
        let _ = self.render_inner(
            &shapes,
            scene,
            cache_candidates,
            &mut scratch,
            |_, _, _| {},
            |_, _, _, _| {},
            true,
            Some(&section_revision),
            true,
            Some(membership_revision),
            cache_guard.as_deref_mut(),
            frame_stamp,
            true,
            None,
        );
        let visible = self.render_inner(
            &shapes,
            scene,
            blocks,
            out,
            |_, _, _| {},
            |_, _, _, _| {},
            true,
            Some(&section_revision),
            false,
            None,
            cache_guard.as_deref_mut(),
            frame_stamp,
            false,
            banners,
        );
        cache_guard
            .map(|mut cache| {
                let (sections, visible_sections, mut stats) =
                    cache.snapshot(scene.world.layout().min_y(), visible.visible_sections);
                stats.static_entities_drawn = visible_sections
                    .iter()
                    .filter_map(|section| {
                        sections
                            .binary_search_by_key(section, |snapshot| snapshot.section)
                            .ok()
                            .map(|index| u64::from(sections[index].entities))
                    })
                    .sum();
                stats.dynamic_entities_drawn = visible.stats.dynamic_entities_drawn;
                (sections, visible_sections, stats)
            })
            .unwrap_or_default()
    }
    /// Draws block entities in one section-grouped pass while preserving a
    /// callback boundary around each entity for shader-pack spans.
    pub fn render_cached_with_callbacks<'a>(
        &self,
        scene: &Scene,
        blocks: impl Iterator<Item = &'a ([i32; 3], u32)>,
        membership_revision: u64,
        section_revision: Option<&dyn Fn([i32; 3]) -> Option<StaticSectionRevision>>,
        out: &mut Vec<Vertex>,
        before: impl FnMut([i32; 3], u32, usize),
        after: impl FnMut([i32; 3], u32, usize, &mut Vec<Vertex>),
    ) -> StaticCacheFrameStats {
        let shapes = self.shapes();
        let mut cache_guard = self.static_geometry.lock().ok();
        self.render_inner(
            &shapes,
            scene,
            blocks,
            out,
            before,
            after,
            false,
            section_revision,
            false,
            Some(membership_revision),
            cache_guard.as_deref_mut(),
            0,
            true,
            None,
        )
        .stats
    }
    pub(super) fn render_inner<'a>(
        &self,
        shapes: &Arc<BlockEntityShapes>,
        scene: &Scene,
        blocks: impl Iterator<Item = &'a ([i32; 3], u32)>,
        out: &mut Vec<Vertex>,
        mut before: impl FnMut([i32; 3], u32, usize),
        mut after: impl FnMut([i32; 3], u32, usize, &mut Vec<Vertex>),
        gpu_static: bool,
        section_revision: Option<&dyn Fn([i32; 3]) -> Option<StaticSectionRevision>>,
        cache_only: bool,
        membership_revision: Option<u64>,
        mut cache: Option<&mut StaticGeometry>,
        frame_stamp: u64,
        run_housekeeping: bool,
        mut banners: Option<BannerDraws<'_>>,
    ) -> RenderCacheResult {
        let lights = diffuse_lights(scene.nether);
        if run_housekeeping && let Some(cache) = cache.as_deref_mut() {
            cache.sweep(scene.game_time);
            if let (Some(revision), Some(membership_revision)) =
                (section_revision, membership_revision)
                && cache.reconciled_membership_revision != Some(membership_revision)
            {
                cache.reconcile_sections(revision);
                cache.reconciled_membership_revision = Some(membership_revision);
            }
        }
        // Lazily acquire the sign-text cache lock once for the entire pass (zero locks
        // on frames without visible signs; one lock + one sweep across all visible signs).
        let mut sign_texts_guard: Option<std::sync::MutexGuard<'_, SignTexts>> = None;
        // The renderer supplies block entities grouped by section. Keep that
        // section's small local cache list out of the map while walking its
        // blocks, then return it when the input advances to another section.
        let mut active_section = None;
        let mut active_section_revision = None;
        let mut active_section_has_geometry = false;
        let mut active_section_pushed_visible = false;
        let mut active_entries = Vec::new();
        let mut result = RenderCacheResult::default();
        let section_min_y = scene.world.layout().min_y();
        let shapes_ref = shapes.as_ref();
        for block in blocks {
            let (pos, state) = *block;
            let start = out.len();
            before(pos, state, start);
            let mut instanced_flag = false;
            'draw: {
                let kind = self.kind(state);
                if matches!(kind, Kind::None) {
                    break 'draw;
                }
                if cache_only && !static_candidate(kind) {
                    break 'draw;
                }
                let section = if let Some(cache) = cache.as_deref_mut() {
                    let section = static_section(pos, section_min_y);
                    if active_section != Some(section) {
                        if let Some(previous) = active_section {
                            if active_entries.is_empty() {
                                cache.sections.remove(&previous);
                                if cache.section_geometry.remove(&previous).is_some() {
                                    cache.published_dirty = true;
                                }
                            } else {
                                cache
                                    .sections
                                    .insert(previous, std::mem::take(&mut active_entries));
                            }
                        }
                        active_entries = cache.sections.remove(&section).unwrap_or_default();
                        active_section = Some(section);
                        active_section_revision =
                            section_revision.and_then(|revision| revision(section));
                        active_section_has_geometry = cache.section_geometry.contains_key(&section);
                        active_section_pushed_visible = false;
                    }
                    section
                } else {
                    [0; 3]
                };
                let center = DVec3::new(
                    f64::from(pos[0]) + 0.5,
                    f64::from(pos[1]) + 0.5,
                    f64::from(pos[2]) + 0.5,
                );
                // BlockEntityRenderer.getViewDistance: 256 for End gateways.
                let distance = if matches!(kind, Kind::EndGateway { .. }) {
                    256.0
                } else {
                    VIEW_DISTANCE
                };
                let distance_sq = center.distance_squared(scene.camera);
                // Past Simplify Decorations Past a sign has nothing to draw: its board is terrain.
                let decoration = matches!(kind, Kind::Sign { .. } | Kind::Banner { .. });
                let far = decoration
                    // A preview asks with the setting off: leave the world's answers alone.
                    && scene.simple_from != 0
                    && self
                        .distant
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .is_far(pos, distance_sq, scene.simple_from);
                // A far banner is all in its section's buffer, pole, flag and patterns.
                let still = far && matches!(kind, Kind::Banner { .. });
                let out_of_range = distance_sq > distance * distance || (far && !still);
                let submission = scene.submission_for(state);
                if out_of_range || submission.is_some() {
                    // A watched cell must leave its section buffer even on a warmup
                    // or past the draw distance. For ordinary distant decorations,
                    // only sign text and a still banner's flag need removing.
                    if (submission.is_some() || decoration)
                        && let Some(cache) = cache.as_deref_mut()
                        && let Ok(index) = active_entries.binary_search_by_key(
                            &static_local_index(pos, section_min_y),
                            |(index, _)| *index,
                        )
                        && (submission.is_some()
                            || matches!(kind, Kind::Sign { .. })
                            || active_entries[index].1.key.pose[1] != 0)
                    {
                        active_entries.remove(index);
                        cache.len -= 1;
                        cache.mark_section_dirty(section);
                        active_section_has_geometry = true;
                    }
                    if !cache_only
                        && !out_of_range
                        && let Some(submission) = submission
                        && self.is_dynamic_visible(scene, shapes, pos, state, kind, None)
                    {
                        submission.submit(pos, state, out, &|out| {
                            let base = Mat4::from_translation(camera_relative(pos, scene.camera));
                            let packed = scene.world.light(pos[0], pos[1], pos[2]);
                            self.render_one(
                                shapes_ref, scene, pos, kind, base, packed, lights, false, true,
                                out,
                            );
                        });
                    }
                    break 'draw;
                }
                if cache.is_none() {
                    let origin = camera_relative(pos, scene.camera);
                    let packed = scene.world.light(pos[0], pos[1], pos[2]);
                    if matches!(kind, Kind::Sign { .. }) && scene.texts.is_none() {
                        if !self.is_dynamic_visible(scene, shapes, pos, state, kind, None) {
                            break 'draw;
                        }
                        if sign_texts_guard.is_none()
                            && let Ok(mut locked) = self.sign_texts.lock()
                        {
                            locked.sweep(scene.game_time);
                            sign_texts_guard = Some(locked);
                        }
                        if let Some(sign_cache) = sign_texts_guard.as_deref_mut() {
                            self.sign_text(
                                shapes_ref, sign_cache, scene, pos, state, origin, packed, lights,
                                out,
                            );
                        }
                        break 'draw;
                    }
                    if !self.is_dynamic_visible(scene, shapes, pos, state, kind, None) {
                        break 'draw;
                    }
                    let base = Mat4::from_translation(origin);
                    self.render_one(
                        shapes_ref, scene, pos, kind, base, packed, lights, false, true, out,
                    );
                    break 'draw;
                }
                let mut draw_cached_flag =
                    |out: &mut Vec<Vertex>, origin_and_light: Option<(Vec3, u8)>| {
                        if matches!(kind, Kind::Banner { .. })
                            && !still
                            && self.is_dynamic_visible(scene, shapes, pos, state, kind, None)
                        {
                            let (origin, packed) = origin_and_light.unwrap_or_else(|| {
                                let packed = scene.world.light(pos[0], pos[1], pos[2]);
                                (camera_relative(pos, scene.camera), packed)
                            });
                            instanced_flag = self.render_banner(
                                shapes_ref,
                                scene,
                                pos,
                                kind,
                                Mat4::from_translation(origin),
                                packed,
                                lights,
                                false,
                                true,
                                out,
                                banners.as_mut(),
                            );
                        }
                    };
                let local = static_local_index(pos, section_min_y);
                // Fast path for pass 2 of GPU static caching: entries already validated
                // in pass 1 for this exact frame skip chest_openness, anim, and key
                // validation completely (banners still read live light for their flag).
                if gpu_static
                    && !cache_only
                    && frame_stamp != 0
                    && active_section_has_geometry
                    && let Ok(index) = active_entries.binary_search_by_key(&local, |(i, _)| *i)
                    && active_entries[index].1.validated_frame == frame_stamp
                    && active_entries[index].1.key.state == state
                {
                    if !active_section_pushed_visible {
                        result.visible_sections.push(section);
                        active_section_pushed_visible = true;
                    }
                    draw_cached_flag(out, None);
                    break 'draw;
                }
                let current_section_revision = active_section_revision.unwrap_or_default();
                let chest_openness = matches!(kind, Kind::Chest { .. })
                    .then(|| self.drawn_chest_openness(scene, pos, kind));
                if cache_only && section_revision.is_some() && active_section_revision.is_none() {
                    break 'draw;
                }
                if section_revision.is_some()
                    && active_section_has_geometry
                    && let Ok(index) = active_entries.binary_search_by_key(&local, |(i, _)| *i)
                    && self.cached_entry_is_current(
                        scene,
                        pos,
                        state,
                        kind,
                        &active_entries[index].1,
                        current_section_revision,
                        chest_openness,
                    )
                {
                    let entry = &mut active_entries[index].1;
                    entry.used = scene.game_time;
                    entry.validated_frame = frame_stamp;
                    // Its text still matches: don't compare it again until a sign changes.
                    if let Some(source) = &mut entry.sign {
                        source.revision = scene.sign_revision;
                    }
                    if cache_only {
                        break 'draw;
                    }
                    if !active_section_pushed_visible {
                        result.visible_sections.push(section);
                        active_section_pushed_visible = true;
                    }
                    if !gpu_static {
                        result.stats.static_entities_drawn += 1;
                        let origin = camera_relative(pos, scene.camera);
                        append_translated(out, &entry.vertices, origin);
                    }
                    draw_cached_flag(out, None);
                    break 'draw;
                }
                if cache_only && chest_openness.is_some_and(|(open, _)| open != 0.0) {
                    if let Some(cache) = cache.as_deref_mut()
                        && let Ok(index) =
                            active_entries.binary_search_by_key(&local, |(index, _)| *index)
                    {
                        active_entries.remove(index);
                        cache.len -= 1;
                        cache.mark_section_dirty(section);
                        active_section_has_geometry = true;
                    }
                    break 'draw;
                }
                let origin = camera_relative(pos, scene.camera);
                let mut packed = scene.world.light(pos[0], pos[1], pos[2]);
                // A sign's text joins its section's buffer unless it changes every frame or
                // draws from font pages; then it stays with the CPU's text cache.
                let sign = matches!(kind, Kind::Sign { .. }) && scene.texts.is_none();
                let sign_retained = sign
                    && gpu_static
                    && cache.as_deref().is_some_and(|cache| {
                        cache.len < STATIC_GEOMETRY_MAX_ENTRIES
                            || active_entries
                                .binary_search_by_key(&local, |(index, _)| *index)
                                .is_ok()
                    })
                    && !scene.font.is_some_and(Font::world_text_pages)
                    && (scene.sign)(pos).is_some_and(|data| !sign_text_animated(data));
                if sign && !sign_retained {
                    if let Some(cache) = cache.as_deref_mut()
                        && let Ok(index) =
                            active_entries.binary_search_by_key(&local, |(index, _)| *index)
                    {
                        active_entries.remove(index);
                        cache.len -= 1;
                        cache.mark_section_dirty(section);
                        active_section_has_geometry = true;
                    }
                    if cache_only || !self.is_dynamic_visible(scene, shapes, pos, state, kind, None)
                    {
                        break 'draw;
                    }
                    if sign_texts_guard.is_none()
                        && let Ok(mut locked) = self.sign_texts.lock()
                    {
                        locked.sweep(scene.game_time);
                        sign_texts_guard = Some(locked);
                    }
                    if let Some(sign_cache) = sign_texts_guard.as_deref_mut() {
                        self.sign_text(
                            shapes_ref, sign_cache, scene, pos, state, origin, packed, lights, out,
                        );
                    }
                    break 'draw;
                }
                let mut pot_sherds = None;
                if let Some(cache) = cache.as_deref_mut()
                    && let Some(key) = self.static_key(
                        shapes_ref,
                        scene,
                        pos,
                        state,
                        kind,
                        &mut packed,
                        chest_openness,
                        &mut pot_sherds,
                    )
                {
                    let slot = active_entries.binary_search_by_key(&local, |(index, _)| *index);
                    let entry = match slot {
                        Ok(index) => {
                            let snapshot_missing =
                                cache.section_geometry.get(&section).is_none_or(|geometry| {
                                    geometry.vertices.is_empty()
                                        && !active_entries[index].1.vertices.is_empty()
                                });
                            let cached = &mut active_entries[index].1;
                            let text_changed =
                                cached.sign.as_deref().zip((scene.sign)(pos)).is_some_and(
                                    |(source, data)| {
                                        source.glyphs != scene.glyphs || source.data != *data
                                    },
                                );
                            let key_changed = text_changed
                                || cached.key != key
                                || cached.atlas_revision != scene.atlas_revision;
                            if key_changed {
                                self.render_static_vertices(
                                    shapes_ref,
                                    scene,
                                    pos,
                                    kind,
                                    packed,
                                    lights,
                                    &mut cached.vertices,
                                );
                                cached.key = key;
                                cached.atlas_revision = scene.atlas_revision;
                            }
                            if sign && (text_changed || cached.sign.is_none()) {
                                cached.sign = sign_source(scene, pos);
                            } else if let Some(source) = &mut cached.sign {
                                source.revision = scene.sign_revision;
                            }
                            cached.pot_sherds = pot_sherds;
                            if key_changed || snapshot_missing {
                                cache.mark_section_dirty(section);
                                active_section_has_geometry = true;
                            }
                            cached.section_revision = current_section_revision;
                            cached.used = scene.game_time;
                            cached.validated_frame = frame_stamp;
                            cached
                        }
                        Err(_) if cache.len >= STATIC_GEOMETRY_MAX_ENTRIES => {
                            if cache_only {
                                break 'draw;
                            }
                            let base = Mat4::from_translation(origin);
                            self.render_one(
                                shapes_ref, scene, pos, kind, base, packed, lights, false, true,
                                out,
                            );
                            break 'draw;
                        }
                        Err(index) => {
                            let mut vertices = Vec::new();
                            self.render_static_vertices(
                                shapes_ref,
                                scene,
                                pos,
                                kind,
                                packed,
                                lights,
                                &mut vertices,
                            );
                            active_entries.insert(
                                index,
                                (
                                    local,
                                    StaticEntry {
                                        sign: sign.then(|| sign_source(scene, pos)).flatten(),
                                        key,
                                        pot_sherds,
                                        section_revision: current_section_revision,
                                        atlas_revision: scene.atlas_revision,
                                        used: scene.game_time,
                                        validated_frame: frame_stamp,
                                        vertices,
                                    },
                                ),
                            );
                            cache.len += 1;
                            cache.mark_section_dirty(section);
                            active_section_has_geometry = true;
                            &mut active_entries[index].1
                        }
                    };
                    if cache_only {
                        break 'draw;
                    }
                    if gpu_static && !active_section_pushed_visible {
                        result.visible_sections.push(section);
                        active_section_pushed_visible = true;
                    }
                    if !gpu_static {
                        result.stats.static_entities_drawn += 1;
                        append_translated(out, &entry.vertices, origin);
                    }
                    draw_cached_flag(out, Some((origin, packed)));
                    break 'draw;
                }
                if let Some(cache) = cache.as_deref_mut()
                    && let Ok(index) =
                        active_entries.binary_search_by_key(&local, |(index, _)| *index)
                {
                    active_entries.remove(index);
                    cache.len -= 1;
                    cache.mark_section_dirty(section);
                    active_section_has_geometry = true;
                }
                if cache_only {
                    break 'draw;
                }
                if !self.is_dynamic_visible(scene, shapes, pos, state, kind, chest_openness) {
                    break 'draw;
                }
                let base = Mat4::from_translation(origin);
                self.render_one(
                    shapes_ref, scene, pos, kind, base, packed, lights, false, true, out,
                );
            }
            after(pos, state, start, out);
            if (out.len() > start || instanced_flag) && !cache_only {
                result.stats.dynamic_entities_drawn += 1;
            }
        }
        if let (Some(cache), Some(section)) = (cache, active_section) {
            if active_entries.is_empty() {
                cache.sections.remove(&section);
                if cache.section_geometry.remove(&section).is_some() {
                    cache.published_dirty = true;
                }
            } else {
                cache.sections.insert(section, active_entries);
            }
        }
        result
    }
    pub(super) fn render_static_vertices(
        &self,
        shapes: &BlockEntityShapes,
        scene: &Scene,
        pos: [i32; 3],
        kind: &Kind,
        packed: u8,
        lights: (Vec3, Vec3),
        vertices: &mut Vec<Vertex>,
    ) {
        vertices.clear();
        if matches!(kind, Kind::Banner { .. }) && !self.is_still(scene, pos) {
            self.render_banner_pole(
                shapes,
                scene,
                kind,
                Mat4::IDENTITY,
                packed,
                lights,
                vertices,
            );
        } else {
            self.render_one(
                shapes,
                scene,
                pos,
                kind,
                Mat4::IDENTITY,
                packed,
                lights,
                false,
                true,
                vertices,
            );
        }
    }
    pub(super) fn is_still(&self, scene: &Scene, pos: [i32; 3]) -> bool {
        scene.simple_from != 0
            && self
                .distant
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&pos)
    }
    /// What a banner's cached geometry follows beyond its pole: nothing while it waves,
    /// its layers once it is still and the flag is cached too.
    pub(super) fn banner_key_pose(&self, scene: &Scene, pos: [i32; 3]) -> [u32; 2] {
        if !self.is_still(scene, pos) {
            return [0; 2];
        }
        let mut layers = FxHasher::default();
        (scene.banner)(pos, &mut |texture, tint| {
            texture.hash(&mut layers);
            tint.hash(&mut layers);
        });
        // The second word marks a still banner, whose patterns blend.
        [layers.finish() as u32, 1]
    }
    /// The atlas coordinates and non-animated inputs that determine a static model.
    /// `packed` is raised to the brighter half for a closed double chest, just
    /// as `ChestRenderer` does before drawing either half.
    pub(super) fn static_key(
        &self,
        shapes: &BlockEntityShapes,
        scene: &Scene,
        pos: [i32; 3],
        state: u32,
        kind: &Kind,
        packed: &mut u8,
        chest_openness: Option<(f32, Option<[i32; 3]>)>,
        pot_sherds: &mut Option<[Option<String>; 4]>,
    ) -> Option<StaticKey> {
        let mut sprite_rects = [None; 5];
        let mut sprite_count = 0;
        let mut pose = [0; 2];
        let mut has_fractional_alpha = false;
        let mut add_sprite = |texture: &str| {
            sprite_rects[usize::from(sprite_count)] = sprite_rect_key(scene, texture);
            has_fractional_alpha |= scene.translucent_sprites.contains(texture);
            sprite_count += 1;
        };
        match kind {
            Kind::Chest {
                block,
                texture,
                part,
                ..
            } => {
                let (open, other) =
                    chest_openness.unwrap_or_else(|| self.drawn_chest_openness(scene, pos, kind));
                if open != 0.0 {
                    return None;
                }
                if let Some(other) = other {
                    let light = scene.world.light(other[0], other[1], other[2]);
                    *packed = (*packed >> 4).max(light >> 4) << 4 | (*packed & 15).max(light & 15);
                }
                let texture = if matches!(block.as_str(), "chest" | "trapped_chest")
                    && extended_christmas()
                {
                    match part {
                        ChestPart::Single => "entity/chest/christmas",
                        ChestPart::Left => "entity/chest/christmas_left",
                        ChestPart::Right => "entity/chest/christmas_right",
                    }
                } else {
                    *texture
                };
                add_sprite(texture);
            }
            Kind::Shulker { texture, .. } => {
                let (progress, old) = (scene.anim)(pos, AnimKind::Shulker).shulker;
                if progress != old {
                    return None;
                }
                pose[0] = progress.to_bits();
                add_sprite(texture);
            }
            Kind::Bell => {
                if (scene.anim)(pos, AnimKind::Bell).bell_shake.is_some() {
                    return None;
                }
                add_sprite("entity/bell/bell_body");
            }
            Kind::Banner { .. } => {
                // Only the stationary pole is cached; a waving flag keeps its
                // normal frame-by-frame wave and pattern draws.
                pose = self.banner_key_pose(scene, pos);
                add_sprite("entity/banner/banner_base");
            }
            Kind::DecoratedPot { .. } => {
                let anim = (scene.anim)(pos, AnimKind::DecoratedPot);
                if anim
                    .wobble
                    .is_some_and(|(_, progress)| (0.0..=1.0).contains(&progress))
                {
                    return None;
                }
                add_sprite("entity/decorated_pot/decorated_pot_base");
                let patterns = self
                    .pot_patterns
                    .read()
                    .unwrap_or_else(PoisonError::into_inner);
                for item in &anim.sherds {
                    let texture = item
                        .as_ref()
                        .and_then(|item| patterns.get(item))
                        .map(String::as_str)
                        .unwrap_or("entity/decorated_pot/decorated_pot_side");
                    add_sprite(texture);
                }
                *pot_sherds = Some(anim.sherds);
            }
            Kind::CopperGolem { texture, .. } => {
                add_sprite(texture);
            }
            // The text's own inputs are in [`SignSource`]; here, only the outline's distance.
            Kind::Sign { .. } => {
                pose[0] = u32::from(
                    (scene.sign)(pos).is_some_and(|data| sign_outline_near(scene, pos, data)),
                );
            }
            _ => return None,
        }
        // Binary alpha is handled by fs_entity's discard. Fractional alpha
        // needs the ordinary blended entity pipeline, so leave that model
        // dynamic instead of paying for blending on every cached cutout.
        // A `.jem`'s texture is drawn in place of the vanilla one checked above.
        if has_fractional_alpha
            || shapes
                .textures
                .values()
                .any(|t| scene.translucent_sprites.contains(t))
        {
            return None;
        }
        Some(StaticKey {
            state,
            light: *packed,
            nether: scene.nether,
            pose,
            sprite_rects,
            sprite_count,
        })
    }
    /// A sign's text from the cache, laid out again when its data, light,
    /// state, outline, font, language or atlas changed.
    pub(super) fn sign_text(
        &self,
        shapes: &BlockEntityShapes,
        cache: &mut SignTexts,
        scene: &Scene,
        pos: [i32; 3],
        state: u32,
        origin: Vec3,
        packed: u8,
        lights: (Vec3, Vec3),
        out: &mut Vec<Vertex>,
    ) {
        let Some(data) = (scene.sign)(pos) else {
            return;
        };
        let near = sign_outline_near(scene, pos, data);
        let now = scene.game_time;
        let glyphs = scene.glyphs;
        let atlas_revision = scene.atlas_revision;
        let sign_revision = scene.sign_revision;
        let signs = &mut cache.signs;
        let entry = match signs.entry(pos) {
            std::collections::hash_map::Entry::Occupied(mut occupied) => {
                let entry = occupied.get_mut();
                let data_unchanged =
                    entry.sign_revision.is_some() && entry.sign_revision == sign_revision;
                let changed = !data_unchanged && entry.data != *data;
                if (
                    entry.state,
                    entry.packed,
                    entry.near,
                    entry.glyphs,
                    entry.atlas_revision,
                ) != (state, packed, near, glyphs, atlas_revision)
                    || changed
                    || entry.animated
                {
                    entry.vertices.clear();
                    self.render_one(
                        shapes,
                        scene,
                        pos,
                        self.kind(state),
                        Mat4::IDENTITY,
                        packed,
                        lights,
                        false,
                        true,
                        &mut entry.vertices,
                    );
                    entry.state = state;
                    if changed {
                        entry.animated = sign_text_animated(data);
                        entry.data.clone_from(data);
                    }
                    entry.packed = packed;
                    entry.near = near;
                    entry.glyphs = glyphs;
                    entry.atlas_revision = atlas_revision;
                }
                entry.sign_revision = sign_revision;
                occupied.into_mut()
            }
            std::collections::hash_map::Entry::Vacant(vacant) => {
                let mut vertices = Vec::new();
                self.render_one(
                    shapes,
                    scene,
                    pos,
                    self.kind(state),
                    Mat4::IDENTITY,
                    packed,
                    lights,
                    false,
                    true,
                    &mut vertices,
                );
                vacant.insert(SignTextEntry {
                    animated: sign_text_animated(data),
                    state,
                    data: data.clone(),
                    packed,
                    near,
                    glyphs,
                    atlas_revision,
                    sign_revision,
                    used: now,
                    vertices,
                })
            }
        };
        entry.used = now;
        append_translated(out, &entry.vertices, origin);
    }
}
